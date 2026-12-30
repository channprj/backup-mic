//! The executable as the app uses it: requests on stdin, events on stdout.

use std::{
    fs,
    io::{BufRead as _, BufReader, Write as _},
    process::{Command, Stdio},
};

use backup_core::transcription::WhisperOptions;
use speech_helper::{
    EngineError,
    protocol::{Event, LocalModel, Request},
};

#[test]
fn a_model_that_cannot_be_read_is_reported_and_closing_stdin_ends_it() {
    let directory = tempfile::tempdir().unwrap();
    let wav = directory.path().join("empty.wav");
    let mut bytes = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
    bytes.extend(16_000_u32.to_le_bytes());
    bytes.extend(32_000_u32.to_le_bytes());
    bytes.extend(b"\x02\0\x10\0data\0\0\0\0");
    fs::write(&wav, bytes).unwrap();
    let broken = directory.path().join("broken.gguf");
    fs::write(&broken, b"GGUF but nothing more").unwrap();

    let mut helper = Command::new(env!("CARGO_BIN_EXE_cohere-helper"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = helper.stdin.take().unwrap();
    let mut events = BufReader::new(helper.stdout.take().unwrap())
        .lines()
        .map(|line| serde_json::from_str::<Event>(&line.unwrap()).unwrap());
    for model in [
        LocalModel::Cohere(directory.path().join("missing.gguf")),
        LocalModel::Cohere(broken),
        LocalModel::Whisper("/models/ggml-medium.bin".into()),
    ] {
        let request = Request {
            wav: wav.clone(),
            model,
            options: WhisperOptions::default(),
            prompt: None,
            terms: Vec::new(),
        };
        writeln!(stdin, "{}", serde_json::to_string(&request).unwrap()).unwrap();
        assert_eq!(events.next(), Some(Event::Progress { percent: 0 }));
        assert_eq!(
            events.next(),
            Some(Event::Failed {
                error: EngineError::ModelUnavailable
            })
        );
    }
    drop(stdin);
    assert!(helper.wait().unwrap().success());
    assert_eq!(events.next(), None);
}
