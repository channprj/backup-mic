//! Running whisper.cpp in a process of its own: this app's executable, started with [`FLAG`].
//!
//! whisper.cpp starts its own compute threads, which do not take over a lowered priority from
//! the thread that calls it; a process does lower all of them, and its GPU work too. A process
//! also returns every byte when it ends, and a whisper.cpp abort cannot take a running backup
//! down with it.
//!
//! Requests go in on stdin and events come out on stdout, one JSON object per line.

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

use backup_core::{error::CoreError, transcription::WhisperOptions};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;

use super::engine::{EngineError, PcmWav, Transcript, TranscriptionEngine, WhisperEngine};
use crate::platform::macos::{
    audio::decode_for_transcription,
    priority::{Priority, command_at},
};

/// The first argument that makes this executable the helper instead of the app.
pub const FLAG: &str = "--transcription-helper";
/// How often a running transcription checks for cancellation.
const CANCEL_POLL: Duration = Duration::from_millis(100);

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Request {
    wav: PathBuf,
    model: PathBuf,
    options: WhisperOptions,
    prompt: Option<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Progress { percent: i32 },
    Finished { transcript: Transcript },
    Failed { error: EngineError },
}

/// Answers requests until stdin closes, keeping the last model loaded between them.
pub fn serve() -> ! {
    // whisper.cpp logs every model load; stdout and stderr are not for that.
    whisper_rs::install_logging_hooks();
    let (requests, received) = channel();
    // stdin is watched apart from the work, so the helper also ends with the app in the middle
    // of a recording.
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            let _ = requests.send(line);
        }
        exit_now();
    });
    let mut engine = WhisperEngine::default();
    while let Ok(line) = received.recv() {
        // The app takes a helper that ends as a failed recording.
        let Ok(request) = serde_json::from_str::<Request>(&line) else {
            break;
        };
        emit(&match answer(&mut engine, &request) {
            Ok(transcript) => Event::Finished { transcript },
            Err(error) => Event::Failed { error },
        });
    }
    exit_now()
}

fn answer(engine: &mut WhisperEngine, request: &Request) -> Result<Transcript, EngineError> {
    let mut wav = PcmWav::open(&request.wav).map_err(|_| EngineError::DecodeFailed)?;
    // Tells the app that the file is open and may lose its name, before the model takes its time.
    emit(&Event::Progress { percent: 0 });
    engine.transcribe(
        &mut wav,
        &request.model,
        &request.options,
        request.prompt.as_deref(),
        |percent| emit(&Event::Progress { percent }),
    )
}

/// A failed write means the app is gone, which closing stdin already handles.
fn emit(event: &Event) {
    if let Ok(line) = serde_json::to_string(event) {
        let _ = writeln!(std::io::stdout(), "{line}");
    }
}

/// Ends the process without running exit handlers: ggml's would free the GPU device under a
/// running transcription and abort.
fn exit_now() -> ! {
    // SAFETY: `_exit` only ends the process.
    unsafe { libc::_exit(0) }
}

/// The app's side: decodes a recording, hands it to the helper, and waits for the text.
pub struct HelperEngine {
    executable: PathBuf,
    running: Option<Running>,
}

struct Running {
    child: Child,
    requests: ChildStdin,
    events: Receiver<Event>,
}

impl Running {
    fn start(executable: &Path) -> Option<Self> {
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
            .or_else(|| Running::start(&self.executable))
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
        model_path: &Path,
        options: &WhisperOptions,
        prompt: Option<&str>,
        cancel: &AtomicBool,
        progress: Box<dyn FnMut(i32) + Send>,
    ) -> Result<(Transcript, u64), EngineError> {
        // Decoded on this side, so a killed helper leaves no file behind.
        let directory = tempfile::tempdir().map_err(|_| EngineError::DecodeFailed)?;
        let wav = directory.path().join("transcription.wav");
        decode_for_transcription(audio_path, &wav, &|| cancel.load(Ordering::SeqCst)).map_err(
            |error| match error {
                CoreError::Cancelled => EngineError::Cancelled,
                _ => EngineError::DecodeFailed,
            },
        )?;
        let duration_ms = PcmWav::open(&wav)
            .map_err(|_| EngineError::DecodeFailed)?
            .duration_ms();
        let request = Request {
            wav,
            model: model_path.to_owned(),
            options: options.clone(),
            prompt: prompt.map(str::to_owned),
        };
        let transcript = self.run(&request, directory, cancel, progress)?;
        Ok((transcript, duration_ms))
    }

    fn unload(&mut self) {
        self.running = None;
    }
}

#[cfg(test)]
mod tests {
    use super::super::engine::Segment;
    use super::*;

    #[test]
    fn requests_and_events_survive_the_pipe_as_single_lines() {
        let request = Request {
            wav: PathBuf::from("/tmp/녹음 1.wav"),
            model: PathBuf::from("/models/ggml-medium.bin"),
            options: WhisperOptions {
                temperature_increment: 0.2,
                ..WhisperOptions::default()
            },
            prompt: Some("백업 마이크\n\"DJI\"".to_owned()),
        };
        let line = serde_json::to_string(&request).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);

        for event in [
            Event::Progress { percent: 42 },
            Event::Finished {
                transcript: Transcript {
                    language: Some("ko".to_owned()),
                    segments: vec![Segment {
                        start_ms: 300_010,
                        end_ms: 301_000,
                        text: "첫 줄\n둘째 줄".to_owned(),
                    }],
                },
            },
            Event::Failed {
                error: EngineError::ModelUnavailable,
            },
        ] {
            let line = serde_json::to_string(&event).unwrap();
            assert!(!line.contains('\n'));
            assert_eq!(serde_json::from_str::<Event>(&line).unwrap(), event);
        }
    }
}
