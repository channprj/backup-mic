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
    engine::{EngineError, LocalModel, Transcript, TranscriptionEngine as _},
    helper::{COHERE_HELPER, FLAG, HelperEngine},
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

    /// Transcribes one second of silence, which fails for want of a model.
    fn failure(&self, engine: &mut HelperEngine, model: &LocalModel) -> EngineError {
        engine
            .transcribe(
                &self.audio,
                Some(model),
                &WhisperOptions::default(),
                &DictionaryContext::default(),
                &AtomicBool::new(false),
                Box::new(|_| {}),
            )
            .unwrap_err()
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

/// One second of silence.
fn write_silence(path: &Path, rate: u32) {
    write_wav(path, rate, &vec![0; rate as usize * 2]);
}

/// Mono 16-bit samples.
fn write_wav(path: &Path, rate: u32, samples: &[u8]) {
    let data_size = u32::try_from(samples.len()).unwrap();
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_size).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 2).to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_size.to_le_bytes());
    wav.extend_from_slice(samples);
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

fn path_from(variable: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(variable).unwrap_or_else(|| panic!("set {variable}")))
}

fn request(wav: &Path, model: &Path) -> String {
    serde_json::json!({
        "wav": wav,
        "model": { "whisper": model },
        "options": WhisperOptions::default(),
        "prompt": null,
        "terms": [],
    })
    .to_string()
}

#[test]
fn a_missing_model_is_reported_and_unloading_ends_the_process() {
    let fixture = Fixture::new();
    let mut engine = HelperEngine::new(fixture.executable.clone());
    let missing = LocalModel::Whisper(fixture.directory.path().join("missing.bin"));
    for _ in 0..2 {
        assert_eq!(
            fixture.failure(&mut engine, &missing),
            EngineError::ModelUnavailable
        );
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
    let mut dies_at_once = HelperEngine::new(PathBuf::from("/usr/bin/true"));
    let whisper = LocalModel::Whisper("/models/any.bin".into());
    assert_eq!(
        fixture.failure(&mut dies_at_once, &whisper),
        EngineError::TranscriptionFailed
    );

    // The other helper is looked for beside the app, and its death does not harm this one.
    let mut engine = HelperEngine::new(fixture.executable.clone());
    let cohere = LocalModel::Cohere("/models/any.gguf".into());
    let not_there = fixture.failure(&mut engine, &cohere);
    assert_eq!(not_there, EngineError::TranscriptionFailed);
    symlink(
        "/usr/bin/true",
        fixture.directory.path().join(COHERE_HELPER),
    )
    .unwrap();
    assert_eq!(
        fixture.failure(&mut engine, &cohere),
        EngineError::TranscriptionFailed
    );
    assert_eq!(
        fixture.failure(&mut engine, &whisper),
        EngineError::ModelUnavailable
    );
}

#[test]
fn a_bundled_model_without_its_files_is_reported() {
    let fixture = Fixture::new();
    let mut engine = HelperEngine::new(fixture.executable.clone());
    let empty = LocalModel::TinyAsr(fixture.directory.path().to_owned());
    assert_eq!(
        fixture.failure(&mut engine, &empty),
        EngineError::BundledModelUnavailable
    );
}

#[test]
fn another_model_gets_another_process() {
    let fixture = Fixture::new();
    let mut engine = HelperEngine::new(fixture.executable.clone());
    let mut process_after = |model: LocalModel| {
        fixture.failure(&mut engine, &model);
        let found = Command::new("/usr/bin/pgrep")
            .arg("-f")
            .arg(&fixture.executable)
            .output()
            .unwrap();
        String::from_utf8(found.stdout).unwrap()
    };
    let first = process_after(LocalModel::Whisper("/models/one.bin".into()));
    let again = process_after(LocalModel::Whisper("/models/one.bin".into()));
    let other = process_after(LocalModel::Whisper("/models/two.bin".into()));

    assert_eq!(first.lines().count(), 1, "{first}");
    assert_eq!(
        first, again,
        "the loaded model is kept for the next recording"
    );
    assert_eq!(other.lines().count(), 1, "the first model's memory is back");
    assert_ne!(first, other);
}

#[test]
fn cancelling_returns_promptly_and_leaves_no_process() {
    let fixture = Fixture::new();
    let pipe = fixture.endless_model();
    let model = LocalModel::Whisper(pipe.clone());
    let mut engine = HelperEngine::new(fixture.executable.clone());
    let cancel = AtomicBool::new(false);

    let (result, waited) = std::thread::scope(|scope| {
        let canceller = scope.spawn(|| {
            let loading = wait_until_loading(&pipe);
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
    let model = LocalModel::Whisper(path_from("BACKUP_MIC_WHISPER_MODEL"));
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

/// Writes a sentence spoken by a macOS voice to a WAV. Nothing is played.
fn speak(directory: &Path, voice: &str, sentence: &str) -> PathBuf {
    let speech = directory.join(format!("{voice}.aiff"));
    let wav = speech.with_extension("wav");
    let said = Command::new("/usr/bin/say")
        .args(["-v", voice, "-o"])
        .arg(&speech)
        .arg(sentence)
        .status();
    assert!(said.unwrap().success(), "is the voice {voice} installed?");
    let converted = Command::new("/usr/bin/afconvert")
        .arg(&speech)
        .arg("-o")
        .arg(&wav)
        .args(["-f", "WAVE", "-d", "LEI16@48000"])
        .status();
    assert!(converted.unwrap().success());
    wav
}

/// `BACKUP_MIC_TINY_ASR=/path/to/tinyasr cargo test -p backup-mic --test transcription_helper --
/// --ignored --nocapture language`, with the folder the app bundles.
#[test]
#[ignore = "needs BACKUP_MIC_TINY_ASR and macOS voices"]
fn the_bundled_model_detects_the_language_of_synthesized_speech() {
    let fixture = Fixture::new();
    let model = LocalModel::TinyAsr(path_from("BACKUP_MIC_TINY_ASR"));
    let mut engine = HelperEngine::new(fixture.executable.clone());
    for (language, first, voice, sentence) in [
        (
            "ko",
            "오늘",
            "Yuna",
            "오늘 회의에서 새로운 녹음기 백업 방법을 이야기했습니다.",
        ),
        (
            "en",
            "talked",
            "Samantha",
            "We talked about a new way to back up the recorder today.",
        ),
        (
            "ja",
            "今日",
            "Kyoko",
            "今日は会議を始めます。来週の予定について話しましょう。よろしくお願いします。",
        ),
        (
            "zh",
            "今天",
            "Tingting",
            "今天的会议上，我们讨论了录音机的新备份方法。",
        ),
        (
            "ru",
            "Сегодня",
            "Milena",
            "Сегодня на встрече мы говорили о новом способе копирования записей.",
        ),
    ] {
        let wav = speak(fixture.directory.path(), voice, sentence);
        let (transcript, _) = engine
            .transcribe(
                &wav,
                Some(&model),
                &WhisperOptions {
                    language: "auto".to_owned(),
                    ..WhisperOptions::default()
                },
                &DictionaryContext::default(),
                &AtomicBool::new(false),
                Box::new(|_| {}),
            )
            .unwrap();
        println!("{language}: {:?}", text(&transcript));
        assert_eq!(transcript.language.as_deref(), Some(language));
        let heard = text(&transcript);
        assert!(heard.contains(first), "the start is missing: {heard}");
    }
}

/// Run like the test above.
#[test]
#[ignore = "needs BACKUP_MIC_TINY_ASR and macOS voices"]
fn speech_is_kept_when_the_recording_starts_in_another_language() {
    let fixture = Fixture::new();
    let folder = fixture.directory.path();
    let model = LocalModel::TinyAsr(path_from("BACKUP_MIC_TINY_ASR"));
    let mut engine = HelperEngine::new(fixture.executable.clone());
    let speech = |voice, sentence| {
        let wav = fs::read(speak(folder, voice, sentence)).unwrap();
        let data = wav.windows(4).position(|name| name == b"data").unwrap();
        wav[data + 8..].to_vec()
    };
    let english = speech(
        "Samantha",
        "Hello everyone, and thank you for coming today. We are going to talk about the recorder, \
         and about how it is backed up. After that there will be time for questions, so please \
         write them down while you listen.",
    );
    let korean = speech(
        "Yuna",
        "오늘 회의에서 새로운 녹음기 백업 방법을 이야기했습니다.",
    );
    for (english_seconds, korean_seconds, language) in
        [(20, 60, Some("ko")), (60, 180, None), (180, 40, None)]
    {
        let mut recording = Vec::new();
        for (speech, seconds) in [(&english, english_seconds), (&korean, korean_seconds)] {
            let end = recording.len() + seconds * 48_000 * 2;
            while recording.len() < end {
                recording.extend_from_slice(speech);
            }
            recording.truncate(end);
        }
        let wav = folder.join("two languages.wav");
        write_wav(&wav, 48_000, &recording);
        let (transcript, _) = engine
            .transcribe(
                &wav,
                Some(&model),
                &WhisperOptions {
                    language: "auto".to_owned(),
                    ..WhisperOptions::default()
                },
                &DictionaryContext::default(),
                &AtomicBool::new(false),
                Box::new(|_| {}),
            )
            .unwrap();
        let sentences = text(&transcript).matches("오늘").count();
        println!(
            "{english_seconds} + {korean_seconds}: {:?}, {sentences} sentences",
            transcript.language
        );
        assert_eq!(transcript.language.as_deref(), language);
        assert!(sentences > korean_seconds / 6, "{}", text(&transcript));
    }
}

fn text(transcript: &Transcript) -> String {
    let lines = transcript.segments.iter();
    let lines: Vec<_> = lines.map(|segment| segment.text.trim()).collect();
    lines.join("\n")
}

/// Transcribes a recording with the model of `BACKUP_MIC_TINY_ASR` (a folder) or
/// `BACKUP_MIC_COHERE_MODEL` (a file) through the real helper, writes the text to
/// `BACKUP_MIC_TEXT`, and prints what it took:
/// `cargo build --release -p cohere-helper && BACKUP_MIC_WAV=… BACKUP_MIC_LANGUAGE=ko
/// BACKUP_MIC_COHERE_MODEL=… BACKUP_MIC_TEXT=… cargo test --release -p backup-mic --test
/// transcription_helper -- --ignored --exact --nocapture measures_a_model_on_a_recording`.
#[test]
#[ignore = "needs a model and a recording, given in environment variables"]
fn measures_a_model_on_a_recording() {
    let fixture = Fixture::new();
    symlink(
        Path::new(env!("CARGO_BIN_EXE_backup-mic")).with_file_name(COHERE_HELPER),
        fixture.directory.path().join(COHERE_HELPER),
    )
    .unwrap();
    let model = match std::env::var_os("BACKUP_MIC_TINY_ASR") {
        Some(folder) => LocalModel::TinyAsr(folder.into()),
        None => LocalModel::Cohere(path_from("BACKUP_MIC_COHERE_MODEL")),
    };
    let mut engine = HelperEngine::new(fixture.executable.clone());
    let started = Instant::now();
    let (transcript, duration_ms) = engine
        .transcribe(
            &path_from("BACKUP_MIC_WAV"),
            Some(&model),
            &WhisperOptions {
                language: std::env::var("BACKUP_MIC_LANGUAGE").unwrap_or_else(|_| "auto".into()),
                ..WhisperOptions::default()
            },
            &DictionaryContext::default(),
            &AtomicBool::new(false),
            Box::new(|_| {}),
        )
        .unwrap();
    let elapsed = started.elapsed();
    // Only a process that has ended is counted.
    engine.unload();
    // SAFETY: rusage is plain data, and the pointer is valid for the call.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        assert_eq!(libc::getrusage(libc::RUSAGE_CHILDREN, &raw mut usage), 0);
        usage
    };
    println!(
        "{} s of audio in {:.1} s, CPU {}+{} s, peak memory {} MB, language {:?}, {} lines",
        duration_ms / 1_000,
        elapsed.as_secs_f64(),
        usage.ru_utime.tv_sec,
        usage.ru_stime.tv_sec,
        usage.ru_maxrss / 1_000_000,
        transcript.language,
        transcript.segments.len(),
    );
    fs::write(path_from("BACKUP_MIC_TEXT"), text(&transcript)).unwrap();
    assert!(
        transcript
            .segments
            .is_sorted_by_key(|segment| segment.start_ms)
    );
}
