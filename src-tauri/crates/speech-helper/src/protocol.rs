//! The lines a helper process exchanges with the app: requests go in on stdin and events come
//! out on stdout, one JSON object per line.

use std::{io::Write as _, path::PathBuf, sync::mpsc::channel};

use backup_core::transcription::WhisperOptions;
use serde::{Deserialize, Serialize};

use crate::{EngineError, Transcript, wav::PcmWav};

/// A model that runs on this Mac, and where it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalModel {
    Whisper(PathBuf),
    /// The folder with the files of every language.
    TinyAsr(PathBuf),
    Cohere(PathBuf),
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub wav: PathBuf,
    pub model: LocalModel,
    pub options: WhisperOptions,
    /// The dictionary as a text for whisper.cpp, and as the terms themselves.
    pub prompt: Option<String>,
    pub terms: Vec<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Progress { percent: i32 },
    Finished { transcript: Transcript },
    Failed { error: EngineError },
}

/// Answers requests until stdin closes. `transcribe` may keep its model loaded between them.
pub fn serve(
    mut transcribe: impl FnMut(&mut PcmWav, &Request) -> Result<Transcript, EngineError>,
) -> ! {
    let (requests, received) = channel();
    // stdin is watched apart from the work, so the helper also ends with the app in the middle
    // of a recording.
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            let _ = requests.send(line);
        }
        exit_now();
    });
    while let Ok(line) = received.recv() {
        // The app takes a helper that ends as a failed recording.
        let Ok(request) = serde_json::from_str::<Request>(&line) else {
            break;
        };
        let answer = PcmWav::open(&request.wav)
            .map_err(|_| EngineError::DecodeFailed)
            .and_then(|mut wav| {
                // Tells the app that the file is open and may lose its name, before the model
                // takes its time.
                progress(0);
                transcribe(&mut wav, &request)
            });
        emit(&match answer {
            Ok(transcript) => Event::Finished { transcript },
            Err(error) => Event::Failed { error },
        });
    }
    exit_now()
}

/// Tells the app how much of the recording is done.
pub fn progress(percent: i32) {
    emit(&Event::Progress { percent });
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Segment;

    #[test]
    fn requests_and_events_survive_the_pipe_as_single_lines() {
        for model in [
            LocalModel::Whisper("/models/ggml-medium.bin".into()),
            LocalModel::TinyAsr("/Applications/Backup Mic.app/tinyasr".into()),
            LocalModel::Cohere("/models/cohere.gguf".into()),
        ] {
            let request = Request {
                wav: PathBuf::from("/tmp/녹음 1.wav"),
                model,
                options: WhisperOptions {
                    temperature_increment: 0.2,
                    ..WhisperOptions::default()
                },
                prompt: Some("백업 마이크\n\"DJI\"".to_owned()),
                terms: vec!["백업 마이크\n\"DJI\"".to_owned()],
            };
            let line = serde_json::to_string(&request).unwrap();
            assert!(!line.contains('\n'));
            assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), request);
        }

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
