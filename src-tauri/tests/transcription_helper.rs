//! Transcription through the real executable started as the helper process.

use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead as _, BufReader, Write as _},
    os::unix::fs::{OpenOptionsExt as _, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use backup_core::{
    dictionary::{DictionaryContext, DictionaryEntry},
    transcription::WhisperOptions,
};
use backup_mic_lib::transcription::{
    engine::{EngineError, TranscriptionEngine as _},
    helper::{FLAG, HelperEngine},
};
use tempfile::TempDir;

/// Well above what any of these take, and well below a hang.
const PATIENCE: Duration = Duration::from_secs(20);

struct Fixture {
    directory: TempDir,
    /// The app's executable under a name only this test uses, so its processes can be told
    /// apart from another test's.
    executable: PathBuf,
    audio: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("backup-mic");
        symlink(env!("CARGO_BIN_EXE_backup-mic"), &executable).unwrap();
        let audio = directory.path().join("second.wav");
        write_silence(&audio, 48_000);
        Self {
            directory,
            executable,
            audio,
        }
    }

    /// A model that never finishes loading: reading a pipe nobody writes to blocks, which
    /// keeps the helper in the middle of a recording without a real model.
    fn endless_model(&self) -> PathBuf {
        let model = self.directory.path().join("endless.bin");
        let made = Command::new("/usr/bin/mkfifo").arg(&model).status();
        assert!(made.unwrap().success());
        model
    }

    fn helper_is_running(&self) -> bool {
        Command::new("/usr/bin/pgrep")
            .arg("-f")
            .arg(&self.executable)
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    fn start_raw(&self) -> Child {
        Command::new(&self.executable)
            .arg(FLAG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    }
}

/// One second of mono 16-bit silence.
fn write_silence(path: &Path, rate: u32) {
    let data_size = rate * 2;
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_size).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&data_size.to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_size.to_le_bytes());
    wav.resize(wav.len() + data_size as usize, 0);
    fs::write(path, wav).unwrap();
}

/// Waits until the helper is loading an [`Fixture::endless_model`]. It keeps loading for as long
/// as the returned writer is open.
fn wait_until_loading(model: &Path) -> File {
    let mut writer = None;
    wait_until("the helper opens the model", || {
        // Without blocking, this fails until somebody reads the pipe.
        writer = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(model)
            .ok();
        writer.is_some()
    });
    writer.unwrap()
}

fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(started.elapsed() < PATIENCE, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn request(wav: &Path, model: &Path) -> String {
    serde_json::json!({
        "wav": wav,
        "model": model,
        "options": WhisperOptions::default(),
        "prompt": null,
    })
    .to_string()
}

#[test]
fn a_missing_model_is_reported_and_unloading_ends_the_process() {
    let fixture = Fixture::new();
    let mut engine = HelperEngine::new(fixture.executable.clone());
    for _ in 0..2 {
        let result = engine.transcribe(
            &fixture.audio,
            Some(&fixture.directory.path().join("missing.bin")),
            &WhisperOptions::default(),
            &DictionaryContext::default(),
            &AtomicBool::new(false),
            Box::new(|_| {}),
        );
        assert_eq!(result.unwrap_err(), EngineError::ModelUnavailable);
        assert!(
            fixture.helper_is_running(),
            "it stays for the next recording"
        );
    }

    engine.unload();
    assert!(!fixture.helper_is_running());
}

#[test]
fn a_helper_that_dies_fails_the_recording_instead_of_hanging() {
    let fixture = Fixture::new();
    let mut engine = HelperEngine::new(PathBuf::from("/usr/bin/true"));
    let result = engine.transcribe(
        &fixture.audio,
        Some(Path::new("/models/any.bin")),
        &WhisperOptions::default(),
        &DictionaryContext::default(),
        &AtomicBool::new(false),
        Box::new(|_| {}),
    );
    assert_eq!(result.unwrap_err(), EngineError::TranscriptionFailed);
}

#[test]
fn cancelling_returns_promptly_and_leaves_no_process() {
    let fixture = Fixture::new();
    let model = fixture.endless_model();
    let mut engine = HelperEngine::new(fixture.executable.clone());
    let cancel = AtomicBool::new(false);

    let (result, waited) = std::thread::scope(|scope| {
        let canceller = scope.spawn(|| {
            let loading = wait_until_loading(&model);
            assert!(fixture.helper_is_running());
            cancel.store(true, Ordering::SeqCst);
            (Instant::now(), loading)
        });
        let result = engine.transcribe(
            &fixture.audio,
            Some(&model),
            &WhisperOptions::default(),
            &DictionaryContext::default(),
            &cancel,
            Box::new(|_| {}),
        );
        let (cancelled_at, _loading) = canceller.join().unwrap();
        (result, cancelled_at.elapsed())
    });

    assert_eq!(result.unwrap_err(), EngineError::Cancelled);
    assert!(waited < Duration::from_secs(2), "{waited:?}");
    assert!(!fixture.helper_is_running());
}

#[test]
fn closing_stdin_ends_the_helper_idle_or_in_the_middle_of_a_recording() {
    let fixture = Fixture::new();

    let mut idle = fixture.start_raw();
    drop(idle.stdin.take());
    wait_until("the idle helper ends", || {
        idle.try_wait().unwrap().is_some()
    });

    let decoded = fixture.directory.path().join("decoded.wav");
    write_silence(&decoded, 16_000);
    let mut busy = fixture.start_raw();
    let mut stdin = busy.stdin.take().unwrap();
    // The first request is answered, so the helper is known to be up before the second.
    let missing = fixture.directory.path().join("missing.bin");
    writeln!(stdin, "{}", request(&decoded, &missing)).unwrap();
    let mut events = BufReader::new(busy.stdout.take().unwrap()).lines();
    let mut next_event = || events.next().unwrap().unwrap();
    let opened = next_event();
    assert!(
        opened.contains("progress"),
        "the app may delete the decoded file before the model loads: {opened}"
    );
    let answer = next_event();
    assert!(answer.contains("model_unavailable"), "{answer}");
    let endless = fixture.endless_model();
    writeln!(stdin, "{}", request(&decoded, &endless)).unwrap();
    let _loading = wait_until_loading(&endless);
    assert!(busy.try_wait().unwrap().is_none(), "it is still working");
    drop(stdin);
    wait_until("the busy helper ends", || {
        busy.try_wait().unwrap().is_some()
    });
}

/// Speaks a sentence with `say`, makes it a 48 kHz stereo WAV like a two-transmitter
/// recording, and runs the real decoder and whisper.cpp over it. Needs a downloaded model:
/// `BACKUP_MIC_WHISPER_MODEL=/path/ggml-tiny.bin cargo test -p backup-mic --test
/// transcription_helper -- --ignored`.
#[test]
#[ignore = "needs BACKUP_MIC_WHISPER_MODEL and macOS speech synthesis"]
fn transcribes_synthesized_stereo_speech_and_honours_cancellation() {
    let fixture = Fixture::new();
    let model =
        PathBuf::from(std::env::var_os("BACKUP_MIC_WHISPER_MODEL").expect("set the model path"));
    let speech = fixture.directory.path().join("speech.aiff");
    let stereo = fixture.directory.path().join("stereo.wav");
    assert!(
        Command::new("/usr/bin/say")
            .arg("-o")
            .arg(&speech)
            .arg("The backup finished and every recording was verified.")
            .status()
            .unwrap()
            .success()
    );
    assert!(
        Command::new("/usr/bin/afconvert")
            .arg(&speech)
            .args(["-o"])
            .arg(&stereo)
            .args(["-f", "WAVE", "-d", "LEI24@48000", "--channels", "2"])
            .status()
            .unwrap()
            .success()
    );
    let options = WhisperOptions {
        language: "en".to_owned(),
        ..WhisperOptions::default()
    };
    let mut engine = HelperEngine::new(fixture.executable.clone());
    let progress = Arc::new(Mutex::new(0));
    let reported = progress.clone();

    let (transcript, duration_ms) = engine
        .transcribe(
            &stereo,
            Some(&model),
            &options,
            &DictionaryContext::compile(
                true,
                &[DictionaryEntry {
                    id: "dictionary-1".to_owned(),
                    term: "Backup Mic".to_owned(),
                    aliases: Vec::new(),
                    enabled: true,
                }],
            ),
            &AtomicBool::new(false),
            Box::new(move |percent| *reported.lock().unwrap() = percent),
        )
        .unwrap();

    assert!(
        duration_ms > 1_000,
        "a sentence lasts more than a second: {duration_ms}"
    );
    let text = transcript
        .segments
        .iter()
        .map(|segment| segment.text.to_lowercase())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(text.contains("backup"), "{text}");
    assert!(text.contains("verified"), "{text}");
    assert_eq!(transcript.language.as_deref(), Some("en"));
    assert!(transcript.segments[0].end_ms > transcript.segments[0].start_ms);
    assert!(
        *progress.lock().unwrap() > 0,
        "whisper.cpp reports progress"
    );

    let cancelled = engine.transcribe(
        &stereo,
        Some(&model),
        &options,
        &DictionaryContext::default(),
        &AtomicBool::new(true),
        Box::new(|_| {}),
    );
    assert_eq!(cancelled.unwrap_err(), EngineError::Cancelled);
}
