//! Reading a decoded recording a piece at a time.

use std::{
    fs::File,
    io::{self, BufReader, Read as _, Seek as _, SeekFrom},
    path::Path,
};

use backup_core::error::CoreError;

use crate::{SAMPLE_RATE, samples_to_ms};

/// An open 16 kHz mono 16-bit PCM WAV, read one chunk at a time.
pub struct PcmWav {
    file: File,
    data_start: u64,
    samples: usize,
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

    pub const fn samples(&self) -> usize {
        self.samples
    }

    /// The `[-1, 1)` samples from `start`, fewer than `count` at the end of the recording.
    pub fn read(&mut self, start: usize, count: usize) -> io::Result<Vec<f32>> {
        let count = count.min(self.samples.saturating_sub(start));
        self.file
            .seek(SeekFrom::Start(self.data_start + start as u64 * 2))?;
        let mut reader = BufReader::new(&self.file);
        let mut samples = Vec::with_capacity(count);
        let mut bytes = [0_u8; 2];
        for _ in 0..count {
            reader.read_exact(&mut bytes)?;
            samples.push(f32::from(i16::from_le_bytes(bytes)) / 32_768.0);
        }
        Ok(samples)
    }

    /// The samples from `start` to a pause, so no word is split between two pieces.
    pub fn piece_at(&mut self, start: usize, pieces: &Pieces) -> io::Result<Vec<f32>> {
        let remaining = self.samples.saturating_sub(start);
        if remaining <= pieces.longest {
            return self.read(start, remaining);
        }
        // Leaves enough behind for the piece after this one: a model guesses badly without
        // context.
        let count = pieces.length.min(remaining - pieces.search);
        let mut samples = self.read(start, count)?;
        samples.truncate(quietest_cut(&samples, pieces.search, pieces.pause));
        Ok(samples)
    }
}

/// How a long recording is taken apart, in samples.
#[derive(Debug, Clone, Copy)]
pub struct Pieces {
    /// How much audio is in memory at once, however long the recording is.
    pub length: usize,
    /// The end of a piece that is searched for a pause to cut at.
    pub search: usize,
    /// The length of pause looked for: longer than the gaps inside a word.
    pub pause: usize,
    /// What the end of a recording may have at most to be one piece.
    pub longest: usize,
}

impl Pieces {
    pub const MINUTES: Self = Self {
        length: 5 * 60 * SAMPLE_RATE,
        search: 15 * SAMPLE_RATE,
        pause: SAMPLE_RATE / 5,
        longest: (5 * 60 + 15) * SAMPLE_RATE,
    };
}

/// The middle of the quietest `pause` within the last `search` samples.
pub fn quietest_cut(samples: &[f32], search: usize, pause: usize) -> usize {
    let range_start = samples.len().saturating_sub(search);
    let energy = |window: &[f32]| window.iter().map(|sample| sample * sample).sum::<f32>();
    samples[range_start..]
        .windows(pause)
        .step_by(pause / 2)
        .map(energy)
        .enumerate()
        .min_by(|left, right| left.1.total_cmp(&right.1))
        .map_or(samples.len(), |(index, _)| {
            range_start + index * (pause / 2) + pause / 2
        })
}

fn is_pcm16_mono_16k(format: &[u8]) -> bool {
    if format.len() < 16 {
        return false;
    }
    let tag = u16::from_le_bytes([format[0], format[1]]);
    let channels = u16::from_le_bytes([format[2], format[3]]);
    let rate = u32::from_le_bytes([format[4], format[5], format[6], format[7]]);
    let bits = u16::from_le_bytes([format[14], format[15]]);
    matches!(tag, 1 | 0xFFFE) && channels == 1 && rate as usize == SAMPLE_RATE && bits == 16
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;
    use crate::overall_percent;

    const LONG: Pieces = Pieces::MINUTES;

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
            wav.piece_at(0, &LONG).unwrap(),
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
            read.extend(wav.piece_at(read.len(), &LONG).unwrap());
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
        let pause = LONG.length - 7 * SAMPLE_RATE..LONG.length - 6 * SAMPLE_RATE;
        let starts = chunk_starts(&recording(2 * LONG.length, pause.clone()));
        assert_eq!(starts.len(), 2);
        assert!(pause.contains(&starts[1]), "{starts:?}");
    }

    #[test]
    fn short_recordings_and_short_leftovers_are_not_split() {
        assert_eq!(chunk_starts(&recording(SAMPLE_RATE, 0..0)), [0]);
        assert_eq!(chunk_starts(&recording(LONG.length, 0..0)), [0]);
        assert_eq!(
            chunk_starts(&recording(LONG.length + LONG.search, 0..0)),
            [0]
        );
        assert_eq!(
            chunk_starts(&recording(LONG.length + LONG.search + 1, 0..0)).len(),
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
        assert_eq!(wav.piece_at(0, &LONG).unwrap().len(), SAMPLE_RATE - 1);
    }

    #[test]
    fn progress_and_offsets_count_over_the_whole_recording() {
        assert_eq!(overall_percent(0, 50, 200, 0), 0);
        assert_eq!(overall_percent(0, 50, 200, 100), 25);
        assert_eq!(overall_percent(150, 50, 200, 50), 87);
        assert_eq!(overall_percent(150, 50, 200, 100), 100);
        assert_eq!(samples_to_ms(LONG.length), 300_000);
        assert_eq!(open(&recording(SAMPLE_RATE / 2, 0..0)).duration_ms(), 500);
    }
}
