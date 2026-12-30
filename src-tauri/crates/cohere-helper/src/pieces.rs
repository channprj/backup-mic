//! Taking a recording to a model that hears at most 35 seconds at once.

use std::time::Instant;

use speech_helper::{
    EngineError, MAX_REST, SAMPLE_RATE, Segment,
    lines::Heard,
    overall_percent, samples_to_ms,
    wav::{PcmWav, Pieces, quietest_cut},
};

const PIECES: Pieces = Pieces {
    length: 35 * SAMPLE_RATE,
    search: 5 * SAMPLE_RATE,
    pause: SAMPLE_RATE / 10,
    longest: 35 * SAMPLE_RATE,
};
/// A shorter piece is not split again.
const SPLITTABLE: usize = 8 * SAMPLE_RATE;
/// Less than this is not enough for the model to work on.
const SHORTEST: usize = SAMPLE_RATE / 10;
/// How often the same words have to follow each other, and how many characters they have to fill,
/// before that is the model going round in circles and not somebody saying "yes, yes, yes".
const LOOP_COPIES: usize = 4;
const LOOP_CHARS: usize = 30;

/// What the model made of one piece.
pub enum Decoded {
    Whole(Heard),
    /// It never came to an end, which is what it does when it repeats itself.
    CutShort,
}

/// Runs `decode` over the whole recording and returns its lines. `progress` receives the
/// percentage done.
pub fn transcribe_pieces(
    wav: &mut PcmWav,
    progress: impl Fn(i32),
    mut decode: impl FnMut(&[f32]) -> Result<Decoded, EngineError>,
) -> Result<Vec<Segment>, EngineError> {
    let total = wav.samples();
    let mut lines = Vec::new();
    let mut start = 0;
    while start + SHORTEST <= total {
        let samples = wav
            .piece_at(start, &PIECES)
            .map_err(|_| EngineError::DecodeFailed)?;
        let started = Instant::now();
        hear(&samples, start, &mut decode, &mut lines)?;
        progress(overall_percent(start, samples.len(), total, 100));
        start += samples.len();
        if start < total {
            // A piece keeps the GPU busy from end to end. Resting as long as it took leaves the
            // GPU free about half of the time, so other apps can draw their frames.
            std::thread::sleep(started.elapsed().min(MAX_REST));
        }
    }
    Ok(lines)
}

/// Adds the lines of one piece. A piece the model gets stuck in is taken in two halves, because
/// it starts afresh in each.
fn hear(
    samples: &[f32],
    start: usize,
    decode: &mut impl FnMut(&[f32]) -> Result<Decoded, EngineError>,
    lines: &mut Vec<Segment>,
) -> Result<(), EngineError> {
    let decoded = decode(samples)?;
    let splittable = samples.len() >= SPLITTABLE;
    match decoded {
        Decoded::Whole(heard) if !(splittable && repeats_itself(&heard)) => {
            lines.extend(heard.lines(samples_to_ms(start)));
        }
        _ if splittable => {
            let middle = samples.len() / 2;
            let search = samples.len() / 4;
            let cut = quietest_cut(&samples[..middle + search / 2], search, PIECES.pause);
            hear(&samples[..cut], start, decode, lines)?;
            hear(&samples[cut..], start + cut, decode, lines)?;
        }
        // Nobody says enough in a few seconds to keep the model from ending, so there is nothing
        // in it worth writing down.
        _ => {}
    }
    Ok(())
}

/// Whether the same words follow each other again and again somewhere in the text.
fn repeats_itself(heard: &Heard) -> bool {
    let text = heard
        .segments
        .iter()
        .flat_map(|segment| segment.text.chars())
        .filter(|character| character.is_alphanumeric())
        .collect::<Vec<_>>();
    (1..=text.len() / LOOP_COPIES).any(|block| {
        let needed = (LOOP_COPIES * block).max(LOOP_CHARS) - block;
        let mut same = 0;
        text.iter().zip(&text[block..]).any(|(left, right)| {
            same = if left == right { same + 1 } else { 0 };
            same >= needed
        })
    })
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, fs, ops::Range};

    use speech_helper::lines::HeardSegment;

    use super::*;

    fn heard(text: &str) -> Heard {
        Heard {
            segments: vec![HeardSegment {
                start: 0.0,
                end: 1.0,
                text: text.to_owned(),
            }],
            words: Vec::new(),
        }
    }

    /// A tone of `seconds`, silent in the given ranges of seconds.
    fn wav(seconds: f64, pauses: &[Range<f64>]) -> PcmWav {
        let count = (seconds * SAMPLE_RATE as f64) as u32;
        let data = (0..count).flat_map(|index| {
            let at = f64::from(index) / SAMPLE_RATE as f64;
            let sample = match pauses.iter().any(|pause| pause.contains(&at)) {
                true => 0,
                false => 8_000_i16,
            };
            sample.to_le_bytes()
        });
        let mut bytes = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        bytes.extend(16_000_u32.to_le_bytes());
        bytes.extend(32_000_u32.to_le_bytes());
        bytes.extend([2, 0, 16, 0]);
        bytes.extend(b"data");
        bytes.extend((count * 2).to_le_bytes());
        bytes.extend(data);
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(file.path(), bytes).unwrap();
        PcmWav::open(file.path()).unwrap()
    }

    /// The seconds each piece lasts, in the order the model gets them.
    fn lengths(wav: &mut PcmWav) -> Vec<f64> {
        let lengths = RefCell::new(Vec::new());
        transcribe_pieces(
            wav,
            |_| {},
            |samples| {
                let seconds = samples.len() as f64 / SAMPLE_RATE as f64;
                lengths.borrow_mut().push(seconds);
                Ok(Decoded::Whole(Heard::default()))
            },
        )
        .unwrap();
        lengths.into_inner()
    }

    #[test]
    fn pieces_are_at_most_35_seconds_and_end_in_the_last_pause() {
        assert_eq!(lengths(&mut wav(35.0, &[])), [35.0]);
        assert_eq!(lengths(&mut wav(0.05, &[])), [0.0; 0], "too short to hear");

        let cut = lengths(&mut wav(60.0, &[20.0..20.5, 32.0..32.5]));
        assert_eq!(cut.len(), 2);
        assert!((32.0..32.5).contains(&cut[0]), "{cut:?}");
        assert_eq!(cut.iter().sum::<f64>(), 60.0);

        let cut = lengths(&mut wav(35.5, &[]));
        assert_eq!(cut.len(), 2);
        assert!(cut[1] >= 5.0, "a leftover too short to understand: {cut:?}");
    }

    #[test]
    fn a_piece_the_model_gets_stuck_in_is_heard_in_halves_at_its_pause() {
        let stuck = |answer: fn() -> Decoded| {
            let percents = RefCell::new(Vec::new());
            let lines = transcribe_pieces(
                &mut wav(20.0, &[9.0..9.5]),
                |percent| percents.borrow_mut().push(percent),
                |samples| {
                    Ok(match samples.len() > 12 * SAMPLE_RATE {
                        true => answer(),
                        false => Decoded::Whole(heard("한 번만 말한 문장입니다.")),
                    })
                },
            )
            .unwrap();
            assert_eq!(*percents.borrow(), [100]);
            lines
        };
        for answer in [(|| Decoded::CutShort) as fn() -> Decoded, || {
            Decoded::Whole(heard(&"시청해 주셔서 감사합니다. ".repeat(12)))
        }] {
            let lines = stuck(answer);
            assert_eq!(lines.len(), 2);
            assert_eq!(lines[0].start_ms, 0);
            assert!((9_000..9_500).contains(&lines[1].start_ms), "{lines:?}");
        }
    }

    #[test]
    fn a_stretch_that_never_gets_better_ends_and_costs_only_itself() {
        let calls = RefCell::new(0);
        let lines = transcribe_pieces(
            &mut wav(40.0, &[]),
            |_| {},
            |samples| {
                *calls.borrow_mut() += 1;
                let from_the_second_piece = samples.len() <= 6 * SAMPLE_RATE;
                Ok(match from_the_second_piece {
                    true => Decoded::Whole(heard("끝.")),
                    false => Decoded::CutShort,
                })
            },
        )
        .unwrap();
        assert!(lines.iter().all(|line| line.text == "끝."));
        assert!(!lines.is_empty());
        assert!(calls.into_inner() < 20);

        let nothing = transcribe_pieces(&mut wav(4.0, &[]), |_| {}, |_| Ok(Decoded::CutShort));
        assert_eq!(nothing, Ok(Vec::new()));
        let failed = transcribe_pieces(
            &mut wav(4.0, &[]),
            |_| {},
            |_| Err(EngineError::TranscriptionFailed),
        );
        assert_eq!(failed, Err(EngineError::TranscriptionFailed));
    }

    #[test]
    fn only_a_long_run_of_the_same_words_counts_as_a_loop() {
        for stuck in [
            "네 ".repeat(40),
            format!("회의를 시작합니다. {}", "감사합니다. ".repeat(8)),
            format!("{}그리고 다음은", "그래서 그렇게 해서 ".repeat(6)),
            "ご視聴ありがとうございました。".repeat(4),
        ] {
            assert!(repeats_itself(&heard(&stuck)), "{stuck}");
        }
        for spoken in [
            "",
            "네 네 네 네 네, 알겠습니다.",
            "하나 둘 셋 넷 하나 둘 셋 넷 하나 둘 셋 넷",
            "The backup finished and the backup was verified and the backup was moved.",
        ] {
            assert!(!repeats_itself(&heard(spoken)), "{spoken}");
        }
    }
}
