//! What every transcription engine shares, and the one that runs whisper.cpp.
//!
//! The queue only sees [`TranscriptionEngine`], so it can be tested without Apple's audio tools
//! or a multi-gigabyte model. Both engines take a recording a few minutes at a time.

use std::{
    fs::File,
    io::{self, BufReader, Read, Seek as _, SeekFrom},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use backup_core::{
    dictionary::DictionaryContext,
    error::CoreError,
    transcription::{AUTO_LANGUAGE, SamplingStrategy, WhisperOptions},
};
use serde::{Deserialize, Serialize};
use tempfile::TempDir;
use whisper_rs::{FullParams, WhisperContext, WhisperContextParameters};

use crate::platform::macos::audio::{TRANSCRIPTION_SAMPLE_RATE_HZ, decode_for_transcription};

const SAMPLE_RATE: usize = TRANSCRIPTION_SAMPLE_RATE_HZ as usize;
/// How much audio is in memory at once, however long the recording is.
const CHUNK_SAMPLES: usize = 5 * 60 * SAMPLE_RATE;
/// The end of a chunk that is searched for a pause to cut at.
const CUT_RANGE_SAMPLES: usize = 15 * SAMPLE_RATE;
/// The length of pause looked for: longer than the gaps inside a word.
const PAUSE_SAMPLES: usize = SAMPLE_RATE / 5;
/// The least sound taken for a word. The end of the word before it can be left over, and is less.
const WORD_SAMPLES: usize = SAMPLE_RATE / 5;
/// The longest rest between two windows, so a slow Mac still makes progress.
const MAX_REST: Duration = Duration::from_secs(5);

/// One timed stretch of speech.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transcript {
    /// The language transcribed in, detected or as configured. The server does not say which one
    /// it detected.
    pub language: Option<String>,
    pub segments: Vec<Segment>,
}

/// Why one recording could not be transcribed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineError {
    Cancelled,
    ModelUnavailable,
    DecodeFailed,
    TranscriptionFailed,
    /// The server refused the API key, which no recording can help.
    KeyRejected,
    /// The server could not be reached or kept failing. The recording may be fine.
    ServerUnavailable,
    /// The server takes nothing for this long, whichever recording it is.
    ServerLimitReached(Duration),
    OutputFailed,
    /// Ollama could not be reached; the transcript itself was still written.
    TranslationUnavailable,
    /// Ollama answered without one translation per segment; the transcript was still written.
    TranslationFailed,
}

impl EngineError {
    pub const fn message_code(self) -> &'static str {
        match self {
            Self::Cancelled => "transcription_cancelled",
            Self::ModelUnavailable => "whisper_model_unavailable",
            Self::DecodeFailed => "transcription_decode_failed",
            Self::TranscriptionFailed => "transcription_failed",
            Self::KeyRejected => "server_key_rejected",
            Self::ServerUnavailable => "transcription_server_unavailable",
            Self::ServerLimitReached(_) => "transcription_server_limit_reached",
            Self::OutputFailed => "transcription_output_failed",
            Self::TranslationUnavailable => "translation_unavailable",
            Self::TranslationFailed => "translation_failed",
        }
    }
}

/// Turns one recording into text.
pub trait TranscriptionEngine: Send {
    /// Returns the transcript and the recording's exact decoded length in milliseconds.
    ///
    /// `model_path` is the model's file, for an engine that loads one. `progress` receives the
    /// percentage done, and setting `cancel` stops the run.
    fn transcribe(
        &mut self,
        audio_path: &Path,
        model_path: Option<&Path>,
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

/// An open 16 kHz mono 16-bit PCM WAV, read one chunk at a time.
pub struct PcmWav {
    file: File,
    data_start: u64,
    pub(super) samples: usize,
}

impl PcmWav {
    /// Walks the chunk list rather than assuming a 44-byte header, because `afconvert` inserts a
    /// `FLLR` padding chunk before the data.
    pub fn open(path: &Path) -> Result<Self, CoreError> {
        let file = File::open(path).map_err(CoreError::CopyFailed)?;
        let length = file.metadata().map_err(CoreError::CopyFailed)?.len();
        let mut reader = BufReader::new(file);
        let mut header = [0_u8; 12];
        reader
            .read_exact(&mut header)
            .map_err(|_| CoreError::ArtifactInvalid)?;
        if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
            return Err(CoreError::ArtifactInvalid);
        }
        let mut format_checked = false;
        loop {
            let mut chunk = [0_u8; 8];
            reader
                .read_exact(&mut chunk)
                .map_err(|_| CoreError::ArtifactInvalid)?;
            let size = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            match &chunk[0..4] {
                b"fmt " => {
                    let mut format = vec![0_u8; size as usize];
                    reader
                        .read_exact(&mut format)
                        .map_err(|_| CoreError::ArtifactInvalid)?;
                    format_checked = is_pcm16_mono_16k(&format);
                    if !format_checked {
                        return Err(CoreError::ArtifactInvalid);
                    }
                }
                b"data" if format_checked => {
                    let data_start = reader
                        .stream_position()
                        .map_err(|_| CoreError::ArtifactInvalid)?;
                    // A file cut short holds less than its header says; what is there still counts.
                    let bytes = u64::from(size).min(length.saturating_sub(data_start));
                    return Ok(Self {
                        file: reader.into_inner(),
                        data_start,
                        samples: usize::try_from(bytes / 2)
                            .map_err(|_| CoreError::ArtifactInvalid)?,
                    });
                }
                _ => {
                    let padded = i64::from(size) + i64::from(size % 2);
                    reader
                        .seek(SeekFrom::Current(padded))
                        .map_err(|_| CoreError::ArtifactInvalid)?;
                }
            }
        }
    }

    pub const fn duration_ms(&self) -> u64 {
        samples_to_ms(self.samples)
    }

    /// The `[-1, 1)` samples from `start` to a pause about [`CHUNK_SAMPLES`] later, so no word
    /// is split between two chunks. What would be left over as a short last chunk is included
    /// instead: a model guesses badly without context.
    pub(super) fn chunk_at(&mut self, start: usize) -> io::Result<Vec<f32>> {
        let remaining = self.samples.saturating_sub(start);
        let last = remaining <= CHUNK_SAMPLES + CUT_RANGE_SAMPLES;
        let count = if last { remaining } else { CHUNK_SAMPLES };
        self.file
            .seek(SeekFrom::Start(self.data_start + start as u64 * 2))?;
        let mut reader = BufReader::new(&self.file);
        let mut samples = Vec::with_capacity(count);
        let mut bytes = [0_u8; 2];
        for _ in 0..count {
            reader.read_exact(&mut bytes)?;
            samples.push(f32::from(i16::from_le_bytes(bytes)) / 32_768.0);
        }
        if !last {
            samples.truncate(quietest_cut(&samples));
        }
        Ok(samples)
    }
}

/// The middle of the quietest pause within the last [`CUT_RANGE_SAMPLES`].
fn quietest_cut(samples: &[f32]) -> usize {
    let range_start = samples.len().saturating_sub(CUT_RANGE_SAMPLES);
    let energy = |window: &[f32]| window.iter().map(|sample| sample * sample).sum::<f32>();
    samples[range_start..]
        .windows(PAUSE_SAMPLES)
        .step_by(PAUSE_SAMPLES / 2)
        .map(energy)
        .enumerate()
        .min_by(|left, right| left.1.total_cmp(&right.1))
        .map_or(samples.len(), |(index, _)| {
            range_start + index * (PAUSE_SAMPLES / 2) + PAUSE_SAMPLES / 2
        })
}

pub(super) const fn samples_to_ms(samples: usize) -> u64 {
    samples as u64 * 1_000 / SAMPLE_RATE as u64
}

fn is_pcm16_mono_16k(format: &[u8]) -> bool {
    if format.len() < 16 {
        return false;
    }
    let tag = u16::from_le_bytes([format[0], format[1]]);
    let channels = u16::from_le_bytes([format[2], format[3]]);
    let rate = u32::from_le_bytes([format[4], format[5], format[6], format[7]]);
    let bits = u16::from_le_bytes([format[14], format[15]]);
    matches!(tag, 1 | 0xFFFE) && channels == 1 && rate == TRANSCRIPTION_SAMPLE_RATE_HZ && bits == 16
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
            let samples = wav.chunk_at(start).map_err(|_| EngineError::DecodeFailed)?;
            let (length, total) = (samples.len(), wav.samples);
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

/// How much of `total` is done when `percent` of the `length` samples from `start` are.
pub(super) fn overall_percent(start: usize, length: usize, total: usize, percent: i32) -> i32 {
    let within = length * usize::try_from(percent.clamp(0, 100)).unwrap_or(0) / 100;
    i32::try_from((start + within) * 100 / total.max(1)).unwrap_or(100)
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
    use std::io::Write as _;

    use super::*;

    fn wav(chunks: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
        let mut body = b"WAVE".to_vec();
        for (id, data) in chunks {
            body.extend_from_slice(*id);
            body.extend_from_slice(&(data.len() as u32).to_le_bytes());
            body.extend_from_slice(data);
            if data.len() % 2 == 1 {
                body.push(0);
            }
        }
        let mut file = b"RIFF".to_vec();
        file.extend_from_slice(&(body.len() as u32).to_le_bytes());
        file.extend_from_slice(&body);
        file
    }

    fn format(channels: u16, rate: u32, bits: u16) -> Vec<u8> {
        let mut format = Vec::new();
        format.extend_from_slice(&1_u16.to_le_bytes());
        format.extend_from_slice(&channels.to_le_bytes());
        format.extend_from_slice(&rate.to_le_bytes());
        format.extend_from_slice(&(rate * 2).to_le_bytes());
        format.extend_from_slice(&2_u16.to_le_bytes());
        format.extend_from_slice(&bits.to_le_bytes());
        format
    }

    fn write(bytes: &[u8]) -> tempfile::NamedTempFile {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(bytes).unwrap();
        file
    }

    #[test]
    fn reads_samples_after_an_odd_sized_padding_chunk() {
        let samples = [0_i16, 16_384, -32_768, 32_767]
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect::<Vec<_>>();
        let file = write(&wav(&[
            (b"fmt ", format(1, 16_000, 16)),
            (b"FLLR", vec![0; 3]),
            (b"data", samples),
        ]));

        let mut wav = PcmWav::open(file.path()).unwrap();
        assert_eq!(
            wav.chunk_at(0).unwrap(),
            [0.0, 0.5, -1.0, 32_767.0 / 32_768.0]
        );
    }

    #[test]
    fn refuses_audio_that_is_not_16k_mono_16_bit() {
        for refused in [
            format(2, 16_000, 16),
            format(1, 48_000, 16),
            format(1, 16_000, 24),
        ] {
            let file = write(&wav(&[(b"fmt ", refused), (b"data", vec![0; 4])]));
            assert!(PcmWav::open(file.path()).is_err());
        }
        let file = write(&wav(&[(b"data", vec![0; 4])]));
        assert!(
            PcmWav::open(file.path()).is_err(),
            "data before any format chunk cannot be interpreted"
        );
        assert!(PcmWav::open(write(b"not a wav file").path()).is_err());
    }

    /// A tone whose samples never repeat within a chunk's reach, silent in `pause`.
    fn recording(samples: usize, pause: std::ops::Range<usize>) -> Vec<i16> {
        (0..samples)
            .map(|index| match pause.contains(&index) {
                true => 0,
                false => 1_000 + (index % 29_989) as i16,
            })
            .collect()
    }

    fn open(samples: &[i16]) -> PcmWav {
        let data = samples.iter().flat_map(|sample| sample.to_le_bytes());
        let file = write(&wav(&[
            (b"fmt ", format(1, 16_000, 16)),
            (b"data", data.collect()),
        ]));
        PcmWav::open(file.path()).unwrap()
    }

    /// Reads chunk after chunk and returns where each one starts.
    fn chunk_starts(samples: &[i16]) -> Vec<usize> {
        let mut wav = open(samples);
        let mut read = Vec::new();
        let mut starts = Vec::new();
        while read.len() < wav.samples {
            starts.push(read.len());
            read.extend(wav.chunk_at(read.len()).unwrap());
        }
        assert_eq!(read.len(), samples.len());
        assert!(
            read.iter()
                .zip(samples)
                .all(|(read, sample)| *read == f32::from(*sample) / 32_768.0),
            "the chunks joined together are the recording, with nothing lost or repeated"
        );
        starts
    }

    #[test]
    fn a_long_recording_is_cut_inside_the_pause_near_the_end_of_each_chunk() {
        let pause = CHUNK_SAMPLES - 7 * SAMPLE_RATE..CHUNK_SAMPLES - 6 * SAMPLE_RATE;
        let starts = chunk_starts(&recording(2 * CHUNK_SAMPLES, pause.clone()));
        assert_eq!(starts.len(), 2);
        assert!(pause.contains(&starts[1]), "{starts:?}");
    }

    #[test]
    fn short_recordings_and_short_leftovers_are_not_split() {
        assert_eq!(chunk_starts(&recording(SAMPLE_RATE, 0..0)), [0]);
        assert_eq!(chunk_starts(&recording(CHUNK_SAMPLES, 0..0)), [0]);
        assert_eq!(
            chunk_starts(&recording(CHUNK_SAMPLES + CUT_RANGE_SAMPLES, 0..0)),
            [0]
        );
        assert_eq!(
            chunk_starts(&recording(CHUNK_SAMPLES + CUT_RANGE_SAMPLES + 1, 0..0)).len(),
            2
        );
    }

    #[test]
    fn a_recording_cut_short_keeps_the_length_it_really_has() {
        let mut bytes = wav(&[
            (b"fmt ", format(1, 16_000, 16)),
            (b"data", vec![0; 4 * SAMPLE_RATE]),
        ]);
        bytes.truncate(bytes.len() - 2 * SAMPLE_RATE - 1);
        let mut wav = PcmWav::open(write(&bytes).path()).unwrap();
        assert_eq!(wav.samples, SAMPLE_RATE - 1);
        assert_eq!(wav.chunk_at(0).unwrap().len(), SAMPLE_RATE - 1);
    }

    #[test]
    fn progress_and_offsets_count_over_the_whole_recording() {
        assert_eq!(overall_percent(0, 50, 200, 0), 0);
        assert_eq!(overall_percent(0, 50, 200, 100), 25);
        assert_eq!(overall_percent(150, 50, 200, 50), 87);
        assert_eq!(overall_percent(150, 50, 200, 100), 100);
        assert_eq!(samples_to_ms(CHUNK_SAMPLES), 300_000);
        assert_eq!(open(&recording(SAMPLE_RATE / 2, 0..0)).duration_ms(), 500);
    }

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
