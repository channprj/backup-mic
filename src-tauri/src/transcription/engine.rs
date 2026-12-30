//! What every transcription engine shares, and the one that runs whisper.cpp.
//!
//! The queue only sees [`TranscriptionEngine`], so it can be tested without Apple's audio tools
//! or a multi-gigabyte model. No engine holds more than a few minutes of a recording at a time.

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

use backup_core::{
    dictionary::DictionaryContext,
    error::CoreError,
    transcription::{AUTO_LANGUAGE, SamplingStrategy, WhisperOptions},
};
pub use speech_helper::{EngineError, Segment, Transcript, protocol::LocalModel, wav::PcmWav};
use speech_helper::{MAX_REST, SAMPLE_RATE, overall_percent, samples_to_ms, wav::Pieces};
use tempfile::TempDir;
use whisper_rs::{FullParams, WhisperContext, WhisperContextParameters};

use crate::platform::macos::audio::{TRANSCRIPTION_SAMPLE_RATE_HZ, decode_for_transcription};

const _: () = assert!(TRANSCRIPTION_SAMPLE_RATE_HZ as usize == SAMPLE_RATE);

/// The least sound taken for a word. The end of the word before it can be left over, and is less.
const WORD_SAMPLES: usize = SAMPLE_RATE / 5;

/// Turns one recording into text.
pub trait TranscriptionEngine: Send {
    /// Returns the transcript and the recording's exact decoded length in milliseconds.
    ///
    /// `model` is the one to load, for an engine that loads one. `progress` receives the
    /// percentage done, and setting `cancel` stops the run.
    fn transcribe(
        &mut self,
        audio_path: &Path,
        model: Option<&LocalModel>,
        options: &WhisperOptions,
        dictionary: &DictionaryContext,
        cancel: &AtomicBool,
        progress: Box<dyn FnMut(i32) + Send>,
    ) -> Result<(Transcript, u64), EngineError>;

    /// Gives a loaded model's memory back.
    fn unload(&mut self);
}

/// Decodes a recording into a folder of its own, which goes when it is dropped.
pub(super) fn decode(
    audio_path: &Path,
    cancel: &AtomicBool,
) -> Result<(TempDir, PathBuf, PcmWav), EngineError> {
    let directory = tempfile::tempdir().map_err(|_| EngineError::DecodeFailed)?;
    let path = directory.path().join("transcription.wav");
    decode_for_transcription(audio_path, &path, &|| cancel.load(Ordering::SeqCst)).map_err(
        |error| match error {
            CoreError::Cancelled => EngineError::Cancelled,
            _ => EngineError::DecodeFailed,
        },
    )?;
    let wav = PcmWav::open(&path).map_err(|_| EngineError::DecodeFailed)?;
    Ok((directory, path, wav))
}

/// whisper.cpp through `whisper-rs`, keeping the last model loaded between recordings.
#[derive(Default)]
pub struct WhisperEngine {
    loaded: Option<LoadedModel>,
}

struct LoadedModel {
    path: PathBuf,
    use_gpu: bool,
    flash_attention: bool,
    context: WhisperContext,
}

impl WhisperEngine {
    fn context_for(
        &mut self,
        model_path: &Path,
        options: &WhisperOptions,
    ) -> Result<&WhisperContext, EngineError> {
        let reusable = self.loaded.as_ref().is_some_and(|loaded| {
            loaded.path == model_path
                && loaded.use_gpu == options.use_gpu
                && loaded.flash_attention == options.flash_attention
        });
        if !reusable {
            self.loaded = None;
            let mut parameters = WhisperContextParameters::default();
            parameters
                .use_gpu(options.use_gpu)
                .flash_attn(options.flash_attention);
            let context = WhisperContext::new_with_params(model_path, parameters)
                .map_err(|_| EngineError::ModelUnavailable)?;
            self.loaded = Some(LoadedModel {
                path: model_path.to_owned(),
                use_gpu: options.use_gpu,
                flash_attention: options.flash_attention,
                context,
            });
        }
        self.loaded
            .as_ref()
            .map(|loaded| &loaded.context)
            .ok_or(EngineError::ModelUnavailable)
    }

    /// Transcribes `wav` chunk by chunk, reporting the percentage of the whole recording.
    pub fn transcribe(
        &mut self,
        wav: &mut PcmWav,
        model_path: &Path,
        options: &WhisperOptions,
        prompt: Option<&str>,
        progress: impl Fn(i32) + Copy + 'static,
    ) -> Result<Transcript, EngineError> {
        // One state for every chunk: it carries the text each window is conditioned on.
        let mut state = self
            .context_for(model_path, options)?
            .create_state()
            .map_err(|_| EngineError::ModelUnavailable)?;
        let mut language = options.language.as_str();
        let mut segments = Vec::new();
        let mut start = 0;
        loop {
            let samples = wav
                .piece_at(start, &Pieces::MINUTES)
                .map_err(|_| EngineError::DecodeFailed)?;
            let (length, total) = (samples.len(), wav.samples());
            let mut parameters = full_parameters(options, language, prompt);
            let mut window_started: Option<Instant> = None;
            let on_window: Box<dyn FnMut(i32)> = Box::new(move |percent| {
                progress(overall_percent(start, length, total, percent));
                // whisper.cpp calls this before every 30-second window, and a window keeps the
                // GPU busy from end to end. Resting as long as the last one took leaves the GPU
                // free about half of the time, so other apps can draw their frames.
                if let Some(started) = window_started {
                    std::thread::sleep(started.elapsed().min(MAX_REST));
                }
                window_started = Some(Instant::now());
            });
            parameters
                .set_progress_callback_safe::<Option<Box<dyn FnMut(i32)>>, Box<dyn FnMut(i32)>>(
                    Some(on_window),
                );
            state
                .full(parameters, &samples)
                .map_err(|_| EngineError::TranscriptionFailed)?;
            // Detected once, so a quiet stretch later on cannot switch the language midway.
            if language == AUTO_LANGUAGE {
                language = whisper_rs::get_lang_str(state.full_lang_id_from_state())
                    .unwrap_or(AUTO_LANGUAGE);
            }
            let offset_ms = samples_to_ms(start);
            let last = start + length >= total;
            segments.extend(
                state
                    .as_iter()
                    .map(|segment| Segment {
                        start_ms: centiseconds_to_ms(segment.start_timestamp()),
                        end_ms: centiseconds_to_ms(segment.end_timestamp()),
                        text: segment
                            .to_str_lossy()
                            .map(|text| text.trim().to_owned())
                            .unwrap_or_default(),
                    })
                    .filter(|segment| !segment.text.is_empty())
                    .filter_map(|segment| match last {
                        true => Some(segment),
                        false => heard_in(segment, &samples),
                    })
                    .map(|segment| Segment {
                        start_ms: segment.start_ms + offset_ms,
                        end_ms: segment.end_ms + offset_ms,
                        ..segment
                    }),
            );
            if last {
                break;
            }
            start += length;
        }
        Ok(Transcript {
            language: (language != AUTO_LANGUAGE).then(|| language.to_owned()),
            segments,
        })
    }
}

fn full_parameters<'a>(
    options: &WhisperOptions,
    language: &'a str,
    prompt: Option<&str>,
) -> FullParams<'a, 'static> {
    let mut parameters = FullParams::new(match options.sampling {
        SamplingStrategy::Greedy => whisper_rs::SamplingStrategy::Greedy {
            best_of: i32::from(options.best_of),
        },
        SamplingStrategy::BeamSearch => whisper_rs::SamplingStrategy::BeamSearch {
            beam_size: i32::from(options.beam_size),
            patience: -1.0,
        },
    });
    parameters.set_language(Some(language));
    // Translation is a separate step with a target the user picks; whisper.cpp's own mode only
    // produces English.
    parameters.set_translate(false);
    parameters.set_n_threads(thread_count(options.threads));
    parameters.set_temperature(options.temperature);
    parameters.set_temperature_inc(options.temperature_increment);
    parameters.set_no_speech_thold(options.no_speech_threshold);
    parameters.set_entropy_thold(options.entropy_threshold);
    parameters.set_logprob_thold(options.logprob_threshold);
    parameters.set_max_len(i32::from(options.max_segment_length));
    parameters.set_split_on_word(options.split_on_word);
    parameters.set_suppress_blank(options.suppress_blank);
    parameters.set_suppress_nst(options.suppress_non_speech);
    parameters.set_no_context(!options.condition_on_previous_text);
    // The dictionary refuses control characters, so the prompt can never hold the NUL byte
    // `set_initial_prompt` panics on.
    if let Some(prompt) = prompt.filter(|prompt| !prompt.contains('\0')) {
        parameters.set_initial_prompt(prompt);
    }
    parameters.set_print_special(false);
    parameters.set_print_progress(false);
    parameters.set_print_realtime(false);
    parameters.set_print_timestamps(false);
    parameters
}

/// Ends a sentence with the chunk it was heard in, and drops one that whisper.cpp made up.
///
/// It pads the rest of a chunk to 30 seconds and may put a sentence there. Real words can carry a
/// time far past the end too, so what decides is whether the chunk has enough sound for a word.
fn heard_in(segment: Segment, chunk: &[f32]) -> Option<Segment> {
    let end_ms = samples_to_ms(chunk.len());
    let mostly_in_padding = segment.start_ms + segment.end_ms > 2 * end_ms;
    if mostly_in_padding {
        let start = usize::try_from(segment.start_ms).ok()? * SAMPLE_RATE / 1_000;
        // 20 dB under the average is a pause and not a voice.
        let quiet = mean_power(chunk) / 100.0;
        let sounding = chunk
            .get(start..)?
            .chunks(SAMPLE_RATE / 100)
            .filter(|moment| mean_power(moment) > quiet)
            .map(<[f32]>::len)
            .sum::<usize>();
        if sounding < WORD_SAMPLES {
            return None;
        }
    }
    Some(Segment {
        end_ms: segment.end_ms.min(end_ms),
        ..segment
    })
}

fn mean_power(samples: &[f32]) -> f64 {
    let power = |sample: &f32| f64::from(*sample).powi(2);
    samples.iter().map(power).sum::<f64>() / samples.len().max(1) as f64
}

fn centiseconds_to_ms(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0).saturating_mul(10)
}

/// whisper.cpp's own default: four threads, or fewer on a smaller machine.
fn thread_count(configured: u8) -> i32 {
    if configured > 0 {
        return i32::from(configured);
    }
    std::thread::available_parallelism()
        .map_or(4, |threads| threads.get().min(4))
        .try_into()
        .unwrap_or(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_sentence_without_any_sound_behind_it_is_dropped() {
        let segment = |start_ms, end_ms| Segment {
            start_ms,
            end_ms,
            text: "감사합니다.".to_owned(),
        };
        // Ten seconds that end in a pause with some room noise, as every cut chunk does.
        let mut chunk = vec![0.1; 10 * SAMPLE_RATE];
        chunk[19 * SAMPLE_RATE / 2..].fill(0.002);
        let heard = |start_ms, end_ms| heard_in(segment(start_ms, end_ms), &chunk);

        assert_eq!(heard(9_600, 11_600), None, "made up for the padding");
        assert_eq!(
            heard(9_370, 11_370),
            None,
            "only the end of a word before it"
        );
        assert_eq!(
            heard(9_250, 11_250),
            Some(segment(9_250, 10_000)),
            "a short word"
        );
        assert_eq!(heard(10_000, 12_000), None, "past the end");
        assert_eq!(
            heard(7_000, 37_000),
            Some(segment(7_000, 10_000)),
            "without a closing time whisper.cpp ends real words 30 seconds later"
        );
        assert_eq!(
            heard(9_600, 9_900),
            Some(segment(9_600, 9_900)),
            "quiet words inside the chunk are not judged"
        );
    }

    #[test]
    fn segment_times_convert_from_centiseconds() {
        assert_eq!(centiseconds_to_ms(123), 1_230);
        assert_eq!(centiseconds_to_ms(-1), 0);
    }

    #[test]
    fn automatic_threads_follow_whisper_cpp_and_never_exceed_four() {
        assert_eq!(thread_count(6), 6);
        assert!((1..=4).contains(&thread_count(0)));
    }
}
