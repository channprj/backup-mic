//! Making transcript lines from the words a model heard.

use serde::Deserialize;

use crate::Segment;

/// The pause that ends a line after a full stop. There is none after "Dr.", so a name is not cut.
const SENTENCE_PAUSE_MS: u64 = 100;
/// The pause that ends a line wherever it falls.
const LONG_PAUSE_MS: u64 = 2_000;

/// What a model heard in one piece of a recording, in seconds from its start.
#[derive(Debug, Default, Deserialize)]
pub struct Heard {
    pub segments: Vec<HeardSegment>,
    #[serde(default)]
    pub words: Vec<HeardWord>,
}

#[derive(Debug, Deserialize)]
pub struct HeardSegment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Debug, Deserialize)]
pub struct HeardWord {
    pub word: String,
    pub start: f64,
    pub end: f64,
}

impl Heard {
    /// What was heard as lines of about a sentence. A segment can run up to 35 seconds, too long
    /// for a subtitle or a time stamp.
    pub fn lines(&self, offset_ms: u64) -> Vec<Segment> {
        let mut words = self.words.as_slice();
        let mut lines = Vec::new();
        for segment in &self.segments {
            let (spoken, rest) =
                words.split_at(words.partition_point(|word| word.start < segment.end));
            words = rest;
            lines.extend(sentences(segment, spoken).unwrap_or_else(|| {
                vec![Segment {
                    start_ms: milliseconds(segment.start),
                    end_ms: milliseconds(segment.end),
                    text: segment.text.clone(),
                }]
            }));
        }
        lines
            .into_iter()
            .map(|line| Segment {
                start_ms: line.start_ms.saturating_add(offset_ms),
                end_ms: line.end_ms.saturating_add(offset_ms),
                text: line.text.trim().to_owned(),
            })
            .filter(|line| !line.text.is_empty())
            .collect()
    }
}

/// Cuts a segment's text at its pauses, or `None` when the words do not follow the text.
///
/// The text is cut rather than the words joined, because Japanese and Chinese words come without
/// their punctuation and are not spaced.
fn sentences(segment: &HeardSegment, words: &[HeardWord]) -> Option<Vec<Segment>> {
    let text = segment.text.as_str();
    let mut lines = Vec::new();
    let mut line_start = 0;
    let mut started = words.first()?.start;
    let mut cursor = 0;
    for (index, word) in words.iter().enumerate() {
        let found = cursor + text[cursor..].find(&word.word)?;
        if text[cursor..found].contains(char::is_alphanumeric) {
            return None;
        }
        cursor = found + word.word.len();
        let next = words.get(index + 1);
        // What follows a word up to the space belongs to it, and what comes after to the next.
        let line_end = match next {
            Some(next) => {
                let gap = &text[cursor..cursor + text[cursor..].find(&next.word)?];
                cursor
                    + gap
                        .find(char::is_whitespace)
                        .unwrap_or_else(|| gap.trim_end_matches(OPENING).len())
            }
            None => text.len(),
        };
        let pause = next.map_or(u64::MAX, |next| {
            milliseconds(next.start).saturating_sub(milliseconds(word.end))
        });
        if pause >= LONG_PAUSE_MS
            || (pause >= SENTENCE_PAUSE_MS && ends_sentence(&text[line_start..line_end]))
        {
            lines.push(Segment {
                start_ms: milliseconds(started),
                end_ms: milliseconds(word.end),
                text: text[line_start..line_end].to_owned(),
            });
            line_start = line_end;
            started = next.map_or(started, |next| next.start);
        }
    }
    Some(lines)
}

/// Marks that open a quotation or an aside, so they stay with the words after them.
const OPENING: [char; 6] = ['「', '『', '“', '‘', '(', '（'];
const CLOSING: [char; 8] = ['」', '』', '”', '’', ')', '）', '"', '\''];

fn ends_sentence(text: &str) -> bool {
    text.trim_end()
        .trim_end_matches(CLOSING)
        .ends_with(['.', '?', '!', '…', '。', '？', '！'])
}

/// Saturates, so a time the model got wrong cannot fail a recording.
fn milliseconds(seconds: f64) -> u64 {
    (seconds * 1_000.0).round() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One segment of `text` whose words are given as "word start end".
    fn segment(text: &str, words: &[&str]) -> Heard {
        let words = words
            .iter()
            .map(|word| {
                let mut parts = word.rsplitn(3, ' ');
                let end = parts.next().unwrap().parse().unwrap();
                let start = parts.next().unwrap().parse().unwrap();
                HeardWord {
                    word: parts.next().unwrap().to_owned(),
                    start,
                    end,
                }
            })
            .collect::<Vec<_>>();
        Heard {
            segments: vec![HeardSegment {
                start: 0.0,
                end: 30.0,
                text: text.to_owned(),
            }],
            words,
        }
    }

    fn texts(heard: &Heard) -> Vec<String> {
        heard.lines(0).into_iter().map(|line| line.text).collect()
    }

    #[test]
    fn lines_end_where_a_sentence_does() {
        let english = segment(
            "Hello everyone. The app costs $3.5. Dr. Kim said \"we agree.\" Any questions?",
            &[
                "Hello 0 0.36",
                "everyone. 0.39 1.0",
                "The 1.22 1.3",
                "app 1.3 1.5",
                "costs 1.5 1.8",
                "$3.5. 1.8 2.6",
                "Dr. 3.0 3.3",
                "Kim 3.3 3.5",
                "said 3.5 3.8",
                "\"we 3.9 4.0",
                "agree.\" 4.0 4.4",
                "Any 4.7 4.9",
                "questions? 4.9 5.4",
            ],
        );
        assert_eq!(
            texts(&english),
            [
                "Hello everyone.",
                "The app costs $3.5.",
                "Dr. Kim said \"we agree.\"",
                "Any questions?"
            ]
        );
        let lines = english.lines(60_000);
        assert_eq!((lines[1].start_ms, lines[1].end_ms), (61_220, 62_600));

        // Japanese and Chinese words are not spaced, and come without their marks.
        let japanese = segment(
            "始めます。「案を作ろう。」と言った。",
            &[
                "始 0 0.2",
                "め 0.2 0.3",
                "ます 0.3 0.6",
                "案 0.9 1.0",
                "を 1.0 1.1",
                "作 1.1 1.3",
                "ろう 1.3 1.5",
                "と 1.8 1.9",
                "言 1.9 2.0",
                "った 2.0 2.3",
            ],
        );
        assert_eq!(
            texts(&japanese),
            ["始めます。", "「案を作ろう。」", "と言った。"]
        );
        let chinese = segment(
            "大家好,开会。请看(草稿)。",
            &[
                "大家 0 0.4",
                "好 0.4 0.7",
                "开 0.96 1.2",
                "会 1.2 1.4",
                "请 1.6 1.8",
                "看 1.8 2.0",
                "草 2.0 2.2",
                "稿 2.2 2.5",
            ],
        );
        assert_eq!(texts(&chinese), ["大家好,开会。", "请看(草稿)。"]);
    }

    #[test]
    fn a_long_pause_ends_a_line_and_words_that_do_not_match_leave_the_segment_whole() {
        let paused = segment(
            "그러면 다음 주에",
            &["그러면 0 1", "다음 3.1 3.4", "주에 3.4 4"],
        );
        assert_eq!(texts(&paused), ["그러면", "다음 주에"]);

        for words in [&[][..], &["그러면 0 1", "주에 3.4 4"], &["딴말 0 1"]] {
            let heard = segment("그러면 다음 주에", words);
            assert_eq!(texts(&heard), ["그러면 다음 주에"], "{words:?}");
            assert_eq!(heard.lines(5_000)[0].end_ms, 35_000);
        }
        assert!(segment("", &[]).lines(0).is_empty(), "nothing was said");
    }

    #[test]
    fn a_segment_without_words_does_not_take_those_of_the_next() {
        let mut heard = segment("음악", &["안녕하세요. 31 32", "네. 33 34"]);
        heard.segments.push(HeardSegment {
            start: 30.0,
            end: 40.0,
            text: "안녕하세요. 네.".to_owned(),
        });
        assert_eq!(texts(&heard), ["음악", "안녕하세요.", "네."]);
    }

    #[test]
    fn a_time_the_model_got_wrong_does_not_fail_the_recording() {
        let mut heard = segment("안녕", &["안녕 1e300 -4"]);
        heard.segments[0].end = f64::NAN;
        assert_eq!(texts(&heard), ["안녕"]);
        assert_eq!(heard.lines(1_000)[0].end_ms, 1_000);
    }
}
