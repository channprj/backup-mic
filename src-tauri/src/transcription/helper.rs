//! Running a model in a process of its own: this app's executable, started with [`FLAG`], or
//! [`COHERE_HELPER`] next to it.
//!
//! A model runtime starts its own compute threads, which do not take over a lowered priority from
//! the thread that calls it; a process does lower all of them, and its GPU work too. A process
//! also returns every byte when it ends, and one that crashes cannot take a running backup down
//! with it.

use std::{
    io::{BufRead as _, BufReader, Write as _},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, channel},
    },
    time::Duration,
};

use backup_core::{dictionary::DictionaryContext, transcription::WhisperOptions};
use speech_helper::protocol::{self, Event, Request, progress};
use tempfile::TempDir;

use super::{
    engine::{EngineError, LocalModel, Transcript, TranscriptionEngine, WhisperEngine, decode},
    tiny_asr::TinyAsrEngine,
};
use crate::platform::macos::priority::{Priority, command_at};

/// The first argument that makes this executable the helper instead of the app.
pub const FLAG: &str = "--transcription-helper";
/// The executable for the model whose runtime cannot be linked into this one.
pub const COHERE_HELPER: &str = "cohere-helper";
/// How often a running transcription checks for cancellation.
const CANCEL_POLL: Duration = Duration::from_millis(100);

/// Answers requests until stdin closes, keeping the last model loaded between them. The app
/// starts another process for another model, so only one of the two is ever loaded.
pub fn serve() -> ! {
    // whisper.cpp logs every model load; stdout and stderr are not for that.
    whisper_rs::install_logging_hooks();
    let mut whisper = WhisperEngine::default();
    let mut tiny_asr = TinyAsrEngine::default();
    protocol::serve(|wav, request| match &request.model {
        LocalModel::Whisper(model) => whisper.transcribe(
            wav,
            model,
            &request.options,
            request.prompt.as_deref(),
            progress,
        ),
        LocalModel::TinyAsr(folder) => tiny_asr.transcribe(
            wav,
            folder,
            &request.options.language,
            &request.terms,
            progress,
        ),
        LocalModel::Cohere(_) => Err(EngineError::ModelUnavailable),
    })
}

/// The app's side: decodes a recording, hands it to the helper, and waits for the text.
pub struct HelperEngine {
    executable: PathBuf,
    running: Option<Running>,
}

struct Running {
    /// The only model this process is asked for.
    model: LocalModel,
    child: Child,
    requests: ChildStdin,
    events: Receiver<Event>,
}

impl Running {
    fn start(app: &Path, model: &LocalModel) -> Option<Self> {
        let executable = match model {
            LocalModel::Cohere(_) => app.with_file_name(COHERE_HELPER),
            LocalModel::Whisper(_) | LocalModel::TinyAsr(_) => app.to_owned(),
        };
        let mut child = command_at(Priority::Background, executable.to_str()?)
            .arg(FLAG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let requests = child.stdin.take()?;
        let output = child.stdout.take()?;
        let (sender, events) = channel();
        // Ends with the helper. An unreadable line ends it too, which counts as a dead helper.
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let Ok(event) = serde_json::from_str(&line) else {
                    break;
                };
                if sender.send(event).is_err() {
                    break;
                }
            }
        });
        Some(Self {
            model: model.clone(),
            child,
            requests,
            events,
        })
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl HelperEngine {
    /// `executable` is this app's own binary.
    pub const fn new(executable: PathBuf) -> Self {
        Self {
            executable,
            running: None,
        }
    }

    fn run(
        &mut self,
        request: &Request,
        wav_directory: TempDir,
        cancel: &AtomicBool,
        mut progress: Box<dyn FnMut(i32) + Send>,
    ) -> Result<Transcript, EngineError> {
        let line = serde_json::to_string(request).map_err(|_| EngineError::TranscriptionFailed)?;
        // Held here until it has answered, so every early return drops it, which kills it.
        let mut running = self
            .running
            .take()
            .filter(|running| running.model == request.model)
            .or_else(|| Running::start(&self.executable, &request.model))
            .ok_or(EngineError::TranscriptionFailed)?;
        writeln!(running.requests, "{line}").map_err(|_| EngineError::TranscriptionFailed)?;
        let mut wav_directory = Some(wav_directory);
        let answer = loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(EngineError::Cancelled);
            }
            let event = match running.events.recv_timeout(CANCEL_POLL) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(EngineError::TranscriptionFailed);
                }
            };
            // The helper opens the WAV before its first event, and an open file outlives its
            // name. Removing it now leaves nothing behind when the app quits midway.
            wav_directory.take();
            match event {
                Event::Progress { percent } => progress(percent),
                Event::Finished { transcript } => break Ok(transcript),
                Event::Failed { error } => break Err(error),
            }
        };
        self.running = Some(running);
        answer
    }
}

impl TranscriptionEngine for HelperEngine {
    fn transcribe(
        &mut self,
        audio_path: &Path,
        model: Option<&LocalModel>,
        options: &WhisperOptions,
        dictionary: &DictionaryContext,
        cancel: &AtomicBool,
        progress: Box<dyn FnMut(i32) + Send>,
    ) -> Result<(Transcript, u64), EngineError> {
        let model = model.ok_or(EngineError::ModelUnavailable)?.clone();
        // Decoded on this side, so a killed helper leaves no file behind.
        let (directory, wav, decoded) = decode(audio_path, cancel)?;
        let duration_ms = decoded.duration_ms();
        let request = Request {
            wav,
            model,
            options: options.clone(),
            prompt: dictionary.prompt().map(str::to_owned),
            terms: dictionary.terms().to_vec(),
        };
        let transcript = self.run(&request, directory, cancel, progress)?;
        Ok((transcript, duration_ms))
    }

    fn unload(&mut self) {
        self.running = None;
    }
}
