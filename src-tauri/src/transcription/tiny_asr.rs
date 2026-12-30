//! TinyASR, the model that comes with the app. It runs on the CPU, and hears one language at a
//! time.

use std::{collections::BTreeMap, ops::Range, path::Path};

use speech_helper::{
    EngineError, SAMPLE_RATE, Segment, Transcript,
    lines::{Heard, HeardSegment, HeardWord},
    overall_percent, samples_to_ms,
    wav::{PcmWav, quietest_cut},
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
/// The language is told in at most this many places of a recording, so a greeting in another
/// language does not choose it for the hour that follows.
const PLACES: usize = 8;
/// How much is searched for speech at a time in one of them, and how much speech settles it. The
/// detector listens to no more than 30 seconds of speech.
const LISTEN_SAMPLES: usize = 15 * SAMPLE_RATE;
const ENOUGH_SPEECH: usize = 10 * SAMPLE_RATE;
/// With less speech than this a stretch is taken to be in the recording's own language.
const ANOTHER_LANGUAGE: usize = 3 * SAMPLE_RATE;

/// Silence put before what the model listens to: it misses a sentence that starts right away.
const LEAD: usize = SAMPLE_RATE * 6 / 10;
/// The model can pass over whole sentences that follow a short pause, so a stretch this long
/// without words is listened to again.
const MISSED: usize = 2 * SAMPLE_RATE;
/// A stretch starts and ends at the quietest point this close to the words around it, because
/// the model takes the last sound of a word for a short phrase of its own.
const EDGE: usize = SAMPLE_RATE;
/// What is still shorter than this is such a sound.
const SHORTEST_FIND_MS: u64 = 1_000;
/// The wide search sometimes finds nothing in fast speech, where taking the likeliest word each
/// time does.
const SECOND_BEAM: usize = 1;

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
        let terms = terms.iter().map(String::as_str).collect::<Vec<_>>();
        let whole = 0..wav.samples();
        let detector = match pack_for(language) {
            Some(_) => None,
            None => Some(Detector::load(folder)?),
        };
        let language = match &detector {
            None => language.to_owned(),
            Some(detector) => match detector.most_spoken(wav, &whole)? {
                Some((language, _)) => language,
                // Nobody speaks.
                None => return Ok(Transcript::default()),
            },
        };
        let first =
            self.listener(folder, &language, &terms)?
                .listen(wav, whole, DEFAULT_BEAM, progress)?;
        let mut is_mixed = false;
        let segments = listen_again(wav, first, |wav, stretch| {
            let spoken = match &detector {
                None => language.clone(),
                Some(detector) => match detector.most_spoken(wav, &stretch)? {
                    None => return Ok(Vec::new()),
                    Some((spoken, speech)) if speech >= ANOTHER_LANGUAGE => spoken,
                    Some(_) => language.clone(),
                },
            };
            let lines = self.listener(folder, &spoken, &terms)?.listen(
                wav,
                stretch,
                SECOND_BEAM,
                |_| {},
            )?;
            is_mixed |= spoken != language && !lines.is_empty();
            Ok(lines)
        })?;
        Ok(Transcript {
            // A transcript in several languages must not pass for one that needs no translation.
            language: (!segments.is_empty() && !is_mixed).then_some(language),
            segments,
        })
    }

    fn listener<'a>(
        &'a mut self,
        folder: &Path,
        language: &'a str,
        terms: &'a [&'a str],
    ) -> Result<Listener<'a>, EngineError> {
        let pack = pack_for(language).ok_or(EngineError::BundledModelUnavailable)?;
        Ok(Listener {
            models: self.models_for(folder, pack)?,
            language,
            terms,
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

struct Listener<'a> {
    models: &'a Models,
    language: &'a str,
    terms: &'a [&'a str],
}

impl Listener<'_> {
    /// The lines heard in `stretch`, timed from the start of the recording.
    fn listen(
        &self,
        wav: &mut PcmWav,
        stretch: Range<usize>,
        beam: usize,
        progress: impl Fn(i32),
    ) -> Result<Vec<Segment>, EngineError> {
        let mut transcription = Transcription::new(self.models, self.language, beam)
            .map_err(|_| EngineError::BundledModelUnavailable)?;
        transcription.set_context_phrases(self.terms, DEFAULT_CONTEXT_SCORE);
        transcription.push(&[0.0; LEAD]);
        let mut lines = Vec::new();
        let mut start = stretch.start;
        while start < stretch.end {
            let samples = read(wav, start, READ_SAMPLES.min(stretch.end - start))?;
            transcription.push(&samples);
            for words in transcription.by_ref() {
                lines.extend(heard(&words).lines(samples_to_ms(stretch.start)));
            }
            progress(overall_percent(start, samples.len(), wav.samples(), 100));
            start += samples.len();
        }
        transcription.finish();
        for words in transcription {
            lines.extend(heard(&words).lines(samples_to_ms(stretch.start)));
        }
        for line in &mut lines {
            line.start_ms = line.start_ms.saturating_sub(samples_to_ms(LEAD));
            line.end_ms = line.end_ms.saturating_sub(samples_to_ms(LEAD));
        }
        Ok(lines)
    }
}

/// `lines` with what `listen` hears in the stretches that have none.
fn listen_again(
    wav: &mut PcmWav,
    mut lines: Vec<Segment>,
    mut listen: impl FnMut(&mut PcmWav, Range<usize>) -> Result<Vec<Segment>, EngineError>,
) -> Result<Vec<Segment>, EngineError> {
    let mut missed = without_words(&lines, &(0..wav.samples()));
    while let Some(stretch) = missed.pop() {
        let inside = away_from_words(wav, &stretch)?;
        let mut found = listen(wav, inside)?;
        found.retain(|line| line.end_ms.saturating_sub(line.start_ms) >= SHORTEST_FIND_MS);
        if !found.is_empty() {
            let left = without_words(&found, &stretch);
            // Times the model got wrong must not bring the same stretch back for ever.
            missed.extend(left.into_iter().filter(|left| left.len() < stretch.len()));
            lines.extend(found);
        }
    }
    lines.sort_by_key(|line| line.start_ms);
    Ok(lines)
}

/// The parts of `stretch` that are long enough to hold a sentence and have no line in them.
fn without_words(lines: &[Segment], stretch: &Range<usize>) -> Vec<Range<usize>> {
    let sample = |ms: u64| ms as usize * (SAMPLE_RATE / 1_000);
    let mut from = stretch.start;
    let mut empty = Vec::new();
    for (start, end) in lines
        .iter()
        .map(|line| (sample(line.start_ms), sample(line.end_ms)))
        .chain([(stretch.end, stretch.end)])
    {
        let start = start.min(stretch.end);
        if start.saturating_sub(from) >= MISSED {
            empty.push(from..start);
        }
        from = from.max(end);
    }
    empty
}

/// `stretch` without the last sounds of the words before and after it. The recording's own start
/// and end have no words beyond them.
fn away_from_words(wav: &mut PcmWav, stretch: &Range<usize>) -> Result<Range<usize>, EngineError> {
    let recording_end = wav.samples();
    let mut quietest = |from: usize, count: usize| {
        read(wav, from, count).map(|samples| from + quietest_cut(&samples, count, SAMPLE_RATE / 5))
    };
    let start = match stretch.start {
        0 => 0,
        start => quietest(start, EDGE)?,
    };
    let end = match stretch.end {
        end if end == recording_end => end,
        end => quietest(end - EDGE / 2, EDGE / 2)?,
    };
    Ok(start..end)
}

fn read(wav: &mut PcmWav, start: usize, count: usize) -> Result<Vec<f32>, EngineError> {
    wav.read(start, count)
        .map_err(|_| EngineError::DecodeFailed)
}

/// Tells which of the model's languages is spoken.
struct Detector {
    model: lid::Model,
    languages: Vec<&'static str>,
}

impl Detector {
    fn load(folder: &Path) -> Result<Self, EngineError> {
        let unavailable = |_| EngineError::BundledModelUnavailable;
        let mut model =
            lid::Model::from_file(folder.join(LANGUAGE_DETECTOR)).map_err(unavailable)?;
        let vad =
            std::fs::read(folder.join(VAD)).map_err(|_| EngineError::BundledModelUnavailable)?;
        model.set_vad(&vad).map_err(unavailable)?;
        model.set_threads(THREADS);
        Ok(Self {
            model,
            languages: PACKS.map(|(_, languages)| languages).concat(),
        })
    }

    /// The language of most of the speech in `stretch` and how much speech told it, or `None` when
    /// nobody speaks.
    fn most_spoken(
        &self,
        wav: &mut PcmWav,
        stretch: &Range<usize>,
    ) -> Result<Option<(String, usize)>, EngineError> {
        let places = (stretch.len() / LISTEN_SAMPLES).clamp(1, PLACES);
        let mut told = BTreeMap::<_, usize>::new();
        for place in 0..places {
            let mut start = stretch.start + stretch.len() * place / places;
            let end = stretch.start + stretch.len() * (place + 1) / places;
            let mut speech = Vec::new();
            while speech.len() < ENOUGH_SPEECH && start < end {
                let samples = read(wav, start, LISTEN_SAMPLES.min(end - start))?;
                speech.extend(self.model.speech(&samples).unwrap_or_default());
                start += samples.len();
            }
            if let Some((language, _)) = self.model.detect(&speech, &self.languages) {
                *told.entry(language).or_default() += speech.len();
            }
        }
        Ok(told.into_iter().max_by_key(|(_, speech)| *speech))
    }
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

    /// A recording that is loud except in `quiet`.
    fn recording(seconds: usize, quiet: &[Range<usize>]) -> PcmWav {
        let samples = (0..seconds * SAMPLE_RATE).map(|index| {
            let loud = !quiet.iter().any(|quiet| quiet.contains(&index));
            i16::from(loud) * 9_000
        });
        let data = samples.flat_map(i16::to_le_bytes).collect::<Vec<_>>();
        let mut bytes = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        bytes.extend((SAMPLE_RATE as u32).to_le_bytes());
        bytes.extend((2 * SAMPLE_RATE as u32).to_le_bytes());
        bytes.extend(b"\x02\0\x10\0data");
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(data);
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(file.path(), bytes).unwrap();
        PcmWav::open(file.path()).unwrap()
    }

    fn line(start_ms: u64, end_ms: u64, text: &str) -> Segment {
        Segment {
            start_ms,
            end_ms,
            text: text.to_owned(),
        }
    }

    #[test]
    fn a_stretch_without_words_is_listened_to_again_until_nothing_more_is_found() {
        let half = SAMPLE_RATE / 2;
        // The pauses after the first line and before the last one.
        let mut wav = recording(
            30,
            &[
                21 * half..22 * half,
                24 * SAMPLE_RATE + half..25 * SAMPLE_RATE,
            ],
        );
        let first = vec![line(4_000, 10_000, "one"), line(25_000, 29_000, "four")];
        let mut asked = Vec::new();
        let lines = listen_again(&mut wav, first, |_, stretch| {
            asked.push(stretch.clone());
            Ok(match asked.len() {
                1 => vec![
                    line(10_600, 10_900, "the end of one"),
                    line(18_000, 24_000, "three"),
                ],
                2 => vec![line(11_000, 16_500, "two")],
                _ => Vec::new(),
            })
        })
        .unwrap();

        let texts = lines.iter().map(|line| line.text.as_str());
        assert_eq!(
            texts.collect::<Vec<_>>(),
            ["one", "two", "three", "four"],
            "in the order they were said, without the end of a word"
        );
        assert_eq!(asked.len(), 3, "{asked:?}");
        assert!((21 * half..22 * half).contains(&asked[0].start));
        assert!((49 * half..50 * half).contains(&asked[0].end));
        assert_eq!(asked[2].start, 0, "nothing comes before the recording");
    }

    #[test]
    fn times_the_model_got_wrong_do_not_keep_it_listening() {
        let mut wav = recording(5, &[]);
        let mut asked = 0;
        for wrong in [line(9_000, 12_000, "late"), line(0, 1_000, "early")] {
            listen_again(&mut wav, Vec::new(), |_, _| {
                asked += 1;
                assert!(asked < 20);
                Ok(vec![wrong.clone()])
            })
            .unwrap();
        }
    }
}
