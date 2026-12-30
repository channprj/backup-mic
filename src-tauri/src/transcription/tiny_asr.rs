//! TinyASR, the model that comes with the app. It runs on the CPU, and hears one language at a
//! time.

use std::path::Path;

use speech_helper::{
    EngineError, SAMPLE_RATE, Transcript,
    lines::{Heard, HeardSegment, HeardWord},
    overall_percent,
    wav::PcmWav,
};
use tinyasr::{DEFAULT_BEAM, DEFAULT_CONTEXT_SCORE, Models, Transcription, Word, lid};

use super::models::regular_file_len;

/// The model file for each set of languages.
const PACKS: [(&str, &[&str]); 4] = [
    ("ko.tzf", &["ko"]),
    ("en-ru-uk.tzf", &["en", "ru", "uk"]),
    ("ja.tzf", &["ja"]),
    ("zh.tzf", &["zh"]),
];
/// Tells speech from silence.
const VAD: &str = "silero_vad.onnx";
/// Tells the languages apart.
const LANGUAGE_DETECTOR: &str = "tinylid.bin";

/// More threads finish sooner, but this work is not in a hurry.
const THREADS: usize = 2;
/// How much of the recording is read at a time.
const READ_SAMPLES: usize = 10 * SAMPLE_RATE;
/// How much is searched for speech at a time to tell the language, and how much speech settles
/// it. A cough at the start must not choose the language of an hour.
const LISTEN_SAMPLES: usize = 60 * SAMPLE_RATE;
const ENOUGH_SPEECH: usize = 10 * SAMPLE_RATE;

/// Whether every file of the model is in `folder`.
pub fn is_installed(folder: &Path) -> bool {
    PACKS
        .iter()
        .map(|(pack, _)| *pack)
        .chain([VAD, LANGUAGE_DETECTOR])
        .all(|name| regular_file_len(&folder.join(name)).is_some_and(|length| length > 0))
}

fn pack_for(language: &str) -> Option<&'static str> {
    PACKS
        .iter()
        .find(|(_, languages)| languages.contains(&language))
        .map(|(pack, _)| *pack)
}

/// Keeps the last language's model loaded between recordings.
#[derive(Default)]
pub struct TinyAsrEngine {
    loaded: Option<(&'static str, Models)>,
}

impl TinyAsrEngine {
    /// Transcribes in `language`, or in the one detected when the model does not have it. `terms`
    /// are words to expect.
    pub fn transcribe(
        &mut self,
        wav: &mut PcmWav,
        folder: &Path,
        language: &str,
        terms: &[String],
        progress: impl Fn(i32),
    ) -> Result<Transcript, EngineError> {
        let language = match pack_for(language) {
            Some(_) => Some(language.to_owned()),
            None => detect_language(wav, folder)?,
        };
        let Some((language, pack)) =
            language.and_then(|language| pack_for(&language).map(|pack| (language, pack)))
        else {
            // Nobody speaks.
            return Ok(Transcript {
                language: None,
                segments: Vec::new(),
            });
        };
        let models = self.models_for(folder, pack)?;
        let mut transcription = Transcription::new(models, &language, DEFAULT_BEAM)
            .map_err(|_| EngineError::BundledModelUnavailable)?;
        let terms = terms.iter().map(String::as_str).collect::<Vec<_>>();
        transcription.set_context_phrases(&terms, DEFAULT_CONTEXT_SCORE);

        let mut segments = Vec::new();
        let mut start = 0;
        while start < wav.samples() {
            let samples = wav
                .read(start, READ_SAMPLES)
                .map_err(|_| EngineError::DecodeFailed)?;
            transcription.push(&samples);
            for words in transcription.by_ref() {
                segments.extend(heard(&words).lines(0));
            }
            progress(overall_percent(start, samples.len(), wav.samples(), 100));
            start += samples.len();
        }
        transcription.finish();
        for words in transcription {
            segments.extend(heard(&words).lines(0));
        }
        Ok(Transcript {
            language: Some(language),
            segments,
        })
    }

    fn models_for(&mut self, folder: &Path, pack: &'static str) -> Result<&Models, EngineError> {
        if self.loaded.as_ref().is_none_or(|(name, _)| *name != pack) {
            self.loaded = None;
            let mut models = Models::load_file(folder.join(pack), folder.join(VAD))
                .map_err(|_| EngineError::BundledModelUnavailable)?;
            models.set_threads(THREADS);
            self.loaded = Some((pack, models));
        }
        self.loaded
            .as_ref()
            .map(|(_, models)| models)
            .ok_or(EngineError::BundledModelUnavailable)
    }
}

/// Which of the model's languages is spoken, or `None` when nobody speaks.
fn detect_language(wav: &mut PcmWav, folder: &Path) -> Result<Option<String>, EngineError> {
    let unavailable = |_| EngineError::BundledModelUnavailable;
    let mut detector =
        lid::Model::from_file(folder.join(LANGUAGE_DETECTOR)).map_err(unavailable)?;
    let vad = std::fs::read(folder.join(VAD)).map_err(|_| EngineError::BundledModelUnavailable)?;
    detector.set_vad(&vad).map_err(unavailable)?;
    detector.set_threads(THREADS);
    let mut speech = Vec::new();
    let mut start = 0;
    while speech.len() < ENOUGH_SPEECH && start < wav.samples() {
        let samples = wav
            .read(start, LISTEN_SAMPLES)
            .map_err(|_| EngineError::DecodeFailed)?;
        speech.extend(detector.speech(&samples).unwrap_or_default());
        start += samples.len();
    }
    let languages = PACKS.map(|(_, languages)| languages).concat();
    Ok(detector
        .detect(&speech, &languages)
        .map(|(language, _)| language))
}

/// The words of one piece, which ends where a sentence does.
fn heard(words: &[Word]) -> Heard {
    let mut text = String::new();
    for word in words {
        if !word.join && !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
    Heard {
        segments: words
            .first()
            .zip(words.last())
            .map(|(first, last)| HeardSegment {
                start: first.start.into(),
                end: last.end.into(),
                text,
            })
            .into_iter()
            .collect(),
        words: words
            .iter()
            .map(|word| HeardWord {
                word: word.text.clone(),
                start: word.start.into(),
                end: word.end.into(),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use backup_core::transcription::TINY_ASR_LANGUAGES;

    use super::*;

    #[test]
    fn every_language_the_window_offers_has_a_pack_and_others_are_detected() {
        for (language, pack) in [
            ("ko", "ko.tzf"),
            ("en", "en-ru-uk.tzf"),
            ("ru", "en-ru-uk.tzf"),
            ("uk", "en-ru-uk.tzf"),
            ("ja", "ja.tzf"),
            ("zh", "zh.tzf"),
        ] {
            assert_eq!(pack_for(language), Some(pack));
        }
        for detected in ["auto", "de", "yue", ""] {
            assert_eq!(pack_for(detected), None);
        }
        let mut languages = PACKS.map(|(_, languages)| languages).concat();
        languages.sort_unstable();
        assert_eq!(languages, TINY_ASR_LANGUAGES);
    }

    #[test]
    fn one_missing_or_empty_file_means_the_model_is_not_there() {
        let folder = tempfile::tempdir().unwrap();
        assert!(!is_installed(folder.path()));
        for name in [
            "ko.tzf",
            "en-ru-uk.tzf",
            "ja.tzf",
            "zh.tzf",
            "silero_vad.onnx",
            "tinylid.bin",
        ] {
            fs::write(folder.path().join(name), b"").unwrap();
            assert!(!is_installed(folder.path()), "{name} is empty");
            fs::write(folder.path().join(name), b"model").unwrap();
        }
        assert!(is_installed(folder.path()));
    }

    #[test]
    fn words_join_into_lines_that_end_where_a_sentence_does() {
        let word = |text: &str, start: f32, join: bool| Word {
            text: text.to_owned(),
            start,
            end: start + 0.25,
            join,
        };
        let korean = [
            word("안녕하세요.", 1.0, false),
            word("시작하겠습니다.", 2.0, false),
        ];
        let lines = heard(&korean).lines(0);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1].text, "시작하겠습니다.");
        assert_eq!((lines[1].start_ms, lines[1].end_ms), (2_000, 2_250));

        // Chinese comes a character at a time, without spaces.
        let chinese = [
            word("你", 0.0, false),
            word("好。", 0.25, true),
            word("请", 1.0, true),
            word("看", 1.25, true),
        ];
        let lines = heard(&chinese).lines(0);
        let texts = lines.iter().map(|line| line.text.as_str());
        assert_eq!(texts.collect::<Vec<_>>(), ["你好。", "请看"]);
        assert!(heard(&[]).lines(0).is_empty());
    }
}
