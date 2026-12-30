//! Cohere Transcribe 2 in a process of its own, started by the app for each run of its queue.
//!
//! Its runtime brings its own ggml, which cannot be linked into the app next to whisper.cpp's.
//! Requests and answers are those of [`speech_helper::protocol`].

mod pieces;

use std::path::{Path, PathBuf};

use backup_core::transcription::{SERVER_LANGUAGES, WhisperOptions};
use speech_helper::{
    EngineError, Transcript,
    lines::{Heard, HeardSegment, HeardWord},
    protocol::{LocalModel, progress, serve},
    wav::PcmWav,
};
use transcribe_cpp::{
    Backend, Error, Model, ModelOptions, RunOptions, Session, TimestampKind, TranscriptStyle,
    disable_logging,
};

use pieces::{Decoded, transcribe_pieces};

fn main() {
    disable_logging();
    let mut engine = Engine::default();
    serve(|wav, request| match &request.model {
        LocalModel::Cohere(model) => engine.transcribe(wav, model, &request.options),
        _ => Err(EngineError::ModelUnavailable),
    });
}

/// Keeps the last model loaded between recordings.
#[derive(Default)]
struct Engine {
    loaded: Option<Loaded>,
}

struct Loaded {
    path: PathBuf,
    use_gpu: bool,
    session: Session,
}

impl Engine {
    fn transcribe(
        &mut self,
        wav: &mut PcmWav,
        model: &Path,
        options: &WhisperOptions,
    ) -> Result<Transcript, EngineError> {
        let session = self.session_for(model, options.use_gpu)?;
        let language = SERVER_LANGUAGES
            .contains(&options.language.as_str())
            .then(|| options.language.clone());
        let run = RunOptions {
            language: language.clone(),
            timestamps: TimestampKind::Word,
            transcript_style: TranscriptStyle::Clean,
            ..RunOptions::default()
        };
        let segments =
            transcribe_pieces(wav, progress, |samples| match session.run(samples, &run) {
                Ok(transcript) => Ok(Decoded::Whole(heard(&transcript))),
                Err(Error::OutputTruncated { .. } | Error::OutputRepetition { .. }) => {
                    Ok(Decoded::CutShort)
                }
                Err(_) => Err(EngineError::TranscriptionFailed),
            })?;
        Ok(Transcript { language, segments })
    }

    fn session_for(&mut self, path: &Path, use_gpu: bool) -> Result<&mut Session, EngineError> {
        let reusable = self
            .loaded
            .as_ref()
            .is_some_and(|loaded| loaded.path == path && loaded.use_gpu == use_gpu);
        if !reusable {
            self.loaded = None;
            let backend = match use_gpu {
                true => Backend::Auto,
                false => Backend::CpuAccel,
            };
            let model = Model::load_with(
                path,
                &ModelOptions {
                    backend,
                    ..ModelOptions::default()
                },
            )
            .map_err(|_| EngineError::ModelUnavailable)?;
            let session = model.session().map_err(|_| EngineError::ModelUnavailable)?;
            self.loaded = Some(Loaded {
                path: path.to_owned(),
                use_gpu,
                session,
            });
        }
        self.loaded
            .as_mut()
            .map(|loaded| &mut loaded.session)
            .ok_or(EngineError::ModelUnavailable)
    }
}

fn heard(transcript: &transcribe_cpp::Transcript) -> Heard {
    let seconds = |ms: i64| ms as f64 / 1_000.0;
    Heard {
        segments: transcript
            .segments
            .iter()
            .map(|segment| HeardSegment {
                start: seconds(segment.t0_ms),
                end: seconds(segment.t1_ms),
                text: segment.text.clone(),
            })
            .collect(),
        words: transcript
            .words
            .iter()
            .map(|word| HeardWord {
                word: word.text.clone(),
                start: seconds(word.t0_ms),
                end: seconds(word.t1_ms),
            })
            .collect(),
    }
}
