//! Transcribing on the server: a recording goes there a few minutes at a time, through the
//! system `curl`.
//!
//! Nothing here runs a model, so a recording costs this Mac its decoding and the upload. The API
//! key only ever travels on stdin, because every process can read the arguments of another.

use std::{
    fs::{self, File},
    io::{self, BufWriter, Read as _, Write as _},
    path::Path,
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use backup_core::{
    dictionary::DictionaryContext,
    transcription::{SERVER_HOST, SERVER_LANGUAGES, SERVER_MODEL, WhisperOptions},
};
use serde::Deserialize;

use super::engine::{
    EngineError, Segment, Transcript, TranscriptionEngine, decode, overall_percent, samples_to_ms,
};
use crate::platform::macos::{
    audio::TRANSCRIPTION_SAMPLE_RATE_HZ,
    keychain::{Keychain, KeychainError, is_key},
    priority::{Priority, command_at},
};

/// How often a running request or a wait checks for cancellation.
pub(super) const CANCEL_POLL: Duration = Duration::from_millis(50);
/// How long to wait before a chunk is sent again after the server failed on it. Long enough for
/// the server to restart, because giving up starts the recording over.
const RESEND_AFTER: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(10),
    Duration::from_secs(60),
];
/// The longest wait the server can ask for that is worth sitting out. It asks for the rest of
/// the day once the day's hours are used up.
const LONGEST_WAIT: Duration = Duration::from_secs(60);
const DAY_SECONDS: u64 = 24 * 60 * 60;
const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;
/// The most dictionary terms the server takes with a request, and the longest of them. It refuses
/// a request that goes over either.
const MAX_KEYWORDS: usize = 100;
const MAX_KEYWORD_CHARS: usize = 40;
/// The pause that ends a line after a full stop. There is none after "Dr.", so a name is not cut.
const SENTENCE_PAUSE_MS: u64 = 100;
/// The pause that ends a line wherever it falls.
const LONG_PAUSE_MS: u64 = 2_000;

/// Where the server is, and the key to it.
#[derive(Debug, Clone)]
pub struct Server {
    pub origin: String,
    pub keychain: Keychain,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            origin: format!("https://{SERVER_HOST}"),
            keychain: Keychain::login(SERVER_HOST),
        }
    }
}

/// Why a new key was not saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    Rejected,
    Storage,
}

impl KeyError {
    pub const fn message_code(self) -> &'static str {
        match self {
            Self::Rejected => EngineError::KeyRejected.message_code(),
            Self::Storage => "server_key_storage_failed",
        }
    }
}

impl From<KeychainError> for KeyError {
    fn from(_: KeychainError) -> Self {
        Self::Storage
    }
}

impl Server {
    pub fn engine(&self, key: String) -> ServerEngine {
        ServerEngine {
            origin: self.origin.clone(),
            key,
            resend_after: RESEND_AFTER,
        }
    }

    /// Saves a key unless the server refuses it. A server that does not answer cannot tell, and
    /// the queue finds out later.
    pub fn save_key(&self, key: &str) -> Result<(), KeyError> {
        if !is_key(key) {
            return Err(KeyError::Rejected);
        }
        let check = self.engine(key.to_owned()).check(&AtomicBool::new(false));
        if check == Err(EngineError::KeyRejected) {
            return Err(KeyError::Rejected);
        }
        Ok(self.keychain.save(key)?)
    }

    /// Has the server delete a key that it issued to this app for a sign-in. One that is already
    /// gone is fine, and so is one the user made there, which the server keeps.
    ///
    /// Blocking, for up to 20 seconds.
    pub fn revoke_key(&self, key: &str) -> Result<(), EngineError> {
        let arguments = ["--max-time", "20", "--request", "DELETE"].map(str::to_owned);
        let reply = send(
            &self.origin,
            "/api/app-key",
            &arguments,
            &authorization(key),
            None,
            &AtomicBool::new(false),
        )?;
        match reply {
            Some(reply) if matches!(reply.status, 204 | 401 | 409) => Ok(()),
            _ => Err(EngineError::ServerUnavailable),
        }
    }
}

/// Cohere Transcribe 2 behind the server's OpenAI-style API.
pub struct ServerEngine {
    origin: String,
    key: String,
    resend_after: [Duration; 3],
}

/// What the server answered, once it answered at all.
pub(super) struct Reply {
    pub(super) status: u16,
    retry_after: Option<Duration>,
    pub(super) body: String,
}

impl Reply {
    /// Why the server did not do what it was asked. `ServerUnavailable` stands for anything that
    /// can be over in a moment. Only 401 is about the key: this server has no 403 for one, so
    /// that comes from something in between.
    fn refusal(&self) -> EngineError {
        match (self.status, self.retry_after) {
            (400 | 413, _) => EngineError::TranscriptionFailed,
            (401, _) => EngineError::KeyRejected,
            (429, Some(wait)) if wait > LONGEST_WAIT => EngineError::ServerLimitReached(wait),
            _ => EngineError::ServerUnavailable,
        }
    }
}

impl ServerEngine {
    /// Asks whether the server is there and takes the key, before a recording is decoded for it.
    pub fn check(&self, cancel: &AtomicBool) -> Result<(), EngineError> {
        let directory = tempfile::tempdir().map_err(|_| EngineError::ServerUnavailable)?;
        let arguments = ["--max-time".to_owned(), "20".to_owned()];
        match self.request("/v1/models", &arguments, "", directory.path(), cancel)? {
            Some(reply) if reply.status == 200 => Ok(()),
            Some(reply) => Err(reply.refusal()),
            None => Err(EngineError::ServerUnavailable),
        }
    }

    /// Sends one chunk until the server has heard it, or has failed on it too often.
    fn hear(
        &self,
        chunk: &Path,
        hints: &str,
        directory: &Path,
        cancel: &AtomicBool,
    ) -> Result<Heard, EngineError> {
        let arguments = [
            "--max-time".to_owned(),
            "900".to_owned(),
            "--form".to_owned(),
            format!("file=@\"{}\";type=audio/wav", chunk.display()),
            "--form-string".to_owned(),
            format!("model={SERVER_MODEL}"),
            "--form-string".to_owned(),
            "response_format=verbose_json".to_owned(),
        ];
        let mut resends = self.resend_after.iter();
        loop {
            let reply = self.request(
                "/v1/audio/transcriptions",
                &arguments,
                hints,
                directory,
                cancel,
            )?;
            let mut asked = None;
            if let Some(reply) = reply {
                if reply.status == 200
                    && let Ok(heard) = serde_json::from_str(&reply.body)
                {
                    return Ok(heard);
                }
                let refusal = reply.refusal();
                if refusal != EngineError::ServerUnavailable {
                    return Err(refusal);
                }
                asked = reply.retry_after.filter(|wait| *wait <= LONGEST_WAIT);
            }
            let resend = resends.next().ok_or(EngineError::ServerUnavailable)?;
            pause(asked.unwrap_or(*resend), cancel)?;
        }
    }

    /// One request with the key. See [`send`] for the rest.
    fn request(
        &self,
        path: &str,
        arguments: &[String],
        config: &str,
        directory: &Path,
        cancel: &AtomicBool,
    ) -> Result<Option<Reply>, EngineError> {
        let body = directory.join("response");
        // curl leaves the file alone when nothing comes back, and what it holds then is the
        // answer to the chunk before.
        let _ = fs::remove_file(&body);
        let config = authorization(&self.key) + config;
        send(&self.origin, path, arguments, &config, Some(&body), cancel)
    }
}

/// The key as a line of curl's configuration.
fn authorization(key: &str) -> String {
    format!("header = \"Authorization: Bearer {key}\"\n")
}

/// One request, or `None` when it did not get through. `config` is more of curl's configuration,
/// for what should not be read off its arguments.
///
/// Without a file for it, the answer has to be short: nobody takes it from curl before curl is
/// done.
pub(super) fn send(
    origin: &str,
    path: &str,
    arguments: &[String],
    config: &str,
    body: Option<&Path>,
    cancel: &AtomicBool,
) -> Result<Option<Reply>, EngineError> {
    let mut child = command_at(Priority::Background, "/usr/bin/curl")
        .args(curl_arguments(origin, path, body.unwrap_or(Path::new("-"))))
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| EngineError::ServerUnavailable)?;
    let written = child
        .stdin
        .take()
        .map(|mut stdin| stdin.write_all(config.as_bytes()));
    let status = loop {
        if !matches!(written, Some(Ok(()))) || cancel.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            if cancel.load(Ordering::SeqCst) {
                return Err(EngineError::Cancelled);
            }
            return Ok(None);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(CANCEL_POLL),
            Err(_) => return Ok(None),
        }
    };
    let mut output = String::new();
    let read = child
        .stdout
        .take()
        .map(|mut stdout| stdout.read_to_string(&mut output));
    if !status.success() || !matches!(read, Some(Ok(_))) {
        return Ok(None);
    }
    Ok(read_reply(&output, body))
}

impl TranscriptionEngine for ServerEngine {
    fn transcribe(
        &mut self,
        audio_path: &Path,
        _model_path: Option<&Path>,
        options: &WhisperOptions,
        dictionary: &DictionaryContext,
        cancel: &AtomicBool,
        mut progress: Box<dyn FnMut(i32) + Send>,
    ) -> Result<(Transcript, u64), EngineError> {
        let (directory, path, mut wav) = decode(audio_path, cancel)?;
        // The open file outlives its name, so an app that is killed while it sends leaves one chunk
        // behind and not the whole recording.
        let _ = fs::remove_file(path);
        let language = SERVER_LANGUAGES
            .contains(&options.language.as_str())
            .then_some(options.language.as_str());
        let hints = hints(language, dictionary);
        let chunk = directory.path().join("chunk.wav");
        let mut segments = Vec::new();
        let mut start = 0;
        loop {
            let samples = wav.chunk_at(start).map_err(|_| EngineError::DecodeFailed)?;
            write_wav(&chunk, &samples).map_err(|_| EngineError::DecodeFailed)?;
            let length = samples.len();
            drop(samples);
            let heard = self.hear(&chunk, &hints, directory.path(), cancel)?;
            segments.extend(heard.lines(samples_to_ms(start)));
            progress(overall_percent(start, length, wav.samples, 100));
            start += length;
            if length == 0 || start >= wav.samples {
                break;
            }
        }
        let transcript = Transcript {
            language: language.map(str::to_owned),
            segments,
        };
        Ok((transcript, wav.duration_ms()))
    }

    fn unload(&mut self) {}
}

/// The part of every `curl` call that says how to talk to the server. `--disable` keeps the
/// user's own `.curlrc` out, which could turn certificate checks off.
fn curl_arguments(origin: &str, path: &str, body: &Path) -> Vec<std::ffi::OsString> {
    let scheme = origin.split(':').next().unwrap_or_default();
    [
        "--disable",
        "--silent",
        "--proto",
        &format!("={scheme}"),
        "--tlsv1.2",
        "--connect-timeout",
        "10",
        "--config",
        "-",
        "--write-out",
        "\n%{http_code} %header{retry-after}",
        "--url",
        &format!("{origin}{path}"),
        "--output",
    ]
    .iter()
    .map(Into::into)
    .chain([body.as_os_str().to_owned()])
    .collect()
}

fn read_reply(output: &str, body: Option<&Path>) -> Option<Reply> {
    let (text, summary) = output.rsplit_once('\n')?;
    let (status, retry_after) = summary.split_once(' ')?;
    let mut text = text.to_owned();
    // No file is written for an empty body.
    if let Some(Ok(file)) = body.map(File::open) {
        file.take(MAX_RESPONSE_BYTES)
            .read_to_string(&mut text)
            .ok()?;
    }
    Some(Reply {
        status: status.parse().ok()?,
        retry_after: retry_after
            .trim()
            .parse()
            .ok()
            .map(|seconds: u64| Duration::from_secs(seconds.min(DAY_SECONDS))),
        body: text,
    })
}

/// The language and the dictionary's terms as lines of curl's configuration.
fn hints(language: Option<&str>, dictionary: &DictionaryContext) -> String {
    let language = language.map(|language| ("language", language));
    let keywords = dictionary
        .terms()
        .iter()
        .filter(|term| term.chars().count() <= MAX_KEYWORD_CHARS && !term.contains(['<', '>']))
        .take(MAX_KEYWORDS)
        .map(|term| ("keywords[]", term.as_str()));
    language
        .into_iter()
        .chain(keywords)
        .map(|(name, value)| {
            // The dictionary refuses control characters, so these two are all there is to escape.
            let value = value.replace('\\', "\\\\").replace('"', "\\\"");
            format!("form-string = \"{name}={value}\"\n")
        })
        .collect()
}

fn pause(length: Duration, cancel: &AtomicBool) -> Result<(), EngineError> {
    let until = Instant::now() + length;
    while Instant::now() < until {
        if cancel.load(Ordering::SeqCst) {
            return Err(EngineError::Cancelled);
        }
        std::thread::sleep(CANCEL_POLL.min(length));
    }
    Ok(())
}

fn write_wav(path: &Path, samples: &[f32]) -> io::Result<()> {
    let length = u32::try_from(samples.len() * 2).map_err(io::Error::other)?;
    let mut file = BufWriter::new(File::create(path)?);
    file.write_all(b"RIFF")?;
    file.write_all(&(36 + length).to_le_bytes())?;
    file.write_all(b"WAVEfmt ")?;
    file.write_all(&16_u32.to_le_bytes())?;
    file.write_all(&1_u16.to_le_bytes())?;
    file.write_all(&1_u16.to_le_bytes())?;
    file.write_all(&TRANSCRIPTION_SAMPLE_RATE_HZ.to_le_bytes())?;
    file.write_all(&(TRANSCRIPTION_SAMPLE_RATE_HZ * 2).to_le_bytes())?;
    file.write_all(&2_u16.to_le_bytes())?;
    file.write_all(&16_u16.to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&length.to_le_bytes())?;
    for sample in samples {
        file.write_all(&((sample * 32_768.0) as i16).to_le_bytes())?;
    }
    file.flush()
}

/// The server's answer for one chunk, in seconds from its start.
#[derive(Debug, Deserialize)]
struct Heard {
    segments: Vec<HeardSegment>,
    #[serde(default)]
    words: Vec<HeardWord>,
}

#[derive(Debug, Deserialize)]
struct HeardSegment {
    start: f64,
    end: f64,
    text: String,
}

#[derive(Debug, Deserialize)]
struct HeardWord {
    word: String,
    start: f64,
    end: f64,
}

impl Heard {
    /// The answer as lines of about a sentence. The server's own segments run up to 35 seconds,
    /// too long for a subtitle or a time stamp.
    fn lines(&self, offset_ms: u64) -> Vec<Segment> {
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

/// Saturates, so a time the server got wrong cannot fail a recording.
fn milliseconds(seconds: f64) -> u64 {
    (seconds * 1_000.0).round() as u64
}

#[cfg(test)]
pub(super) mod tests {
    use std::{
        net::{TcpListener, TcpStream},
        process::Command,
        sync::{Arc, Mutex},
        thread,
    };

    use backup_core::dictionary::DictionaryEntry;

    use super::*;
    use crate::platform::macos::keychain::throwaway;

    pub(in crate::transcription) const KEY: &str = "sk-example-AAAAAAAAAAAAAAAA_-";
    /// An answer that never comes.
    pub(in crate::transcription) const NOTHING: &str = "";
    const HEARD: &str = r#"{"duration":2,"text":"안녕하세요.","segments":[{"id":0,"start":0,"end":2,"text":"안녕하세요."}],"words":[{"word":"안녕하세요.","start":1,"end":1.5}]}"#;

    /// A server on this Mac that gives its answers in turn and keeps what it was asked.
    pub(in crate::transcription) struct Fake {
        pub(in crate::transcription) origin: String,
        pub(in crate::transcription) asked: Arc<Mutex<Vec<String>>>,
        thread: thread::JoinHandle<()>,
    }

    impl Fake {
        pub(in crate::transcription) fn answering(answers: Vec<String>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let asked = Arc::new(Mutex::new(Vec::new()));
            let heard = asked.clone();
            let thread = thread::spawn(move || {
                for answer in answers {
                    let (mut client, _) = listener.accept().unwrap();
                    heard.lock().unwrap().push(read_request(&mut client));
                    if answer == NOTHING {
                        // Returns once the other side is gone.
                        let _ = client.read(&mut [0]);
                    }
                    client.write_all(answer.as_bytes()).unwrap();
                }
            });
            Self {
                origin,
                asked,
                thread,
            }
        }

        fn engine(&self) -> ServerEngine {
            ServerEngine {
                origin: self.origin.clone(),
                key: KEY.to_owned(),
                resend_after: [Duration::from_millis(1); 3],
            }
        }

        /// Everything asked, once every answer was used.
        pub(in crate::transcription) fn asked(self) -> Vec<String> {
            self.thread.join().unwrap();
            self.asked.lock().unwrap().clone()
        }
    }

    fn read_request(client: &mut TcpStream) -> String {
        let mut request = Vec::new();
        let mut buffer = [0; 65_536];
        let mut length = None;
        loop {
            let read = client.read(&mut buffer).unwrap();
            request.extend_from_slice(&buffer[..read]);
            let Some(head) = request.windows(4).position(|window| window == b"\r\n\r\n") else {
                continue;
            };
            if length.is_none() {
                let head = String::from_utf8_lossy(&request[..head]).to_lowercase();
                if head.contains("expect: 100-continue") {
                    client.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").unwrap();
                }
                length = Some(
                    head.split("content-length: ")
                        .nth(1)
                        .map_or(0, |rest| rest.lines().next().unwrap().parse().unwrap()),
                );
            }
            if request.len() >= head + 4 + length.unwrap_or(0) {
                return String::from_utf8_lossy(&request).into_owned();
            }
        }
    }

    pub(in crate::transcription) fn answer(status: u16, headers: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status} Status\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
            body.len()
        )
    }

    fn hear(engine: &ServerEngine, hints: &str) -> Result<Vec<Segment>, EngineError> {
        let directory = tempfile::tempdir().unwrap();
        let chunk = directory.path().join("chunk.wav");
        write_wav(&chunk, &[0.0, 0.5]).unwrap();
        engine
            .hear(&chunk, hints, directory.path(), &AtomicBool::new(false))
            .map(|heard| heard.lines(0))
    }

    fn dictionary(terms: &[&str]) -> DictionaryContext {
        let entries = terms
            .iter()
            .enumerate()
            .map(|(index, term)| DictionaryEntry {
                id: index.to_string(),
                term: (*term).to_owned(),
                aliases: Vec::new(),
                enabled: true,
            })
            .collect::<Vec<_>>();
        DictionaryContext::compile(true, &entries)
    }

    #[test]
    fn a_chunk_arrives_with_the_key_the_language_and_the_dictionary() {
        let fake = Fake::answering(vec![answer(200, "", HEARD)]);
        // A form field that starts with "@" is a file to upload, unless it is sent as text.
        let hints = hints(
            Some("ko"),
            &dictionary(&["@/etc/hosts", r#"a "b" \c;type=x"#, "<b>", &"가".repeat(41)]),
        );
        let lines = hear(&fake.engine(), &hints).unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "안녕하세요.");

        let asked = fake.asked().remove(0);
        for expected in [
            "POST /v1/audio/transcriptions HTTP/1.1\r\n",
            &format!("Authorization: Bearer {KEY}\r\n"),
            "name=\"file\"; filename=\"chunk.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFF",
            "name=\"model\"\r\n\r\ncohere-transcribe-2\r\n",
            "name=\"response_format\"\r\n\r\nverbose_json\r\n",
            "name=\"language\"\r\n\r\nko\r\n",
            "name=\"keywords[]\"\r\n\r\n@/etc/hosts\r\n",
            "name=\"keywords[]\"\r\n\r\na \"b\" \\c;type=x\r\n",
        ] {
            assert!(asked.contains(expected), "{expected:?} is missing");
        }
        assert_eq!(
            asked.matches("keywords[]").count(),
            2,
            "a term the server refuses would cost the whole recording"
        );
    }

    #[test]
    fn a_chunk_is_sent_again_until_the_server_has_heard_it() {
        for failure in [
            answer(502, "", "{}"),
            answer(429, "Retry-After: 0\r\n", "{}"),
            answer(503, "Retry-After: 3600\r\n", "{}"),
            answer(200, "", "not what was asked for"),
            "HTTP/1.1 200 OK\r\nContent-Length: 900\r\n\r\n\n\n".to_owned(),
            "\r\n".to_owned(),
        ] {
            let slow = format!("\n\n\n{HEARD}");
            let fake = Fake::answering(vec![failure.clone(), answer(200, "", &slow)]);
            assert_eq!(hear(&fake.engine(), "").unwrap().len(), 1, "{failure}");
            assert_eq!(fake.asked().len(), 2);
        }
        let fake = Fake::answering(vec![answer(403, "", ""); 4]);
        assert_eq!(
            hear(&fake.engine(), ""),
            Err(EngineError::ServerUnavailable)
        );
        assert_eq!(fake.asked().len(), 4);
    }

    #[test]
    fn an_answer_that_will_not_change_is_not_asked_for_again() {
        for (answer, expected) in [
            (answer(400, "", "{}"), EngineError::TranscriptionFailed),
            (answer(413, "", "{}"), EngineError::TranscriptionFailed),
            (answer(401, "", "{}"), EngineError::KeyRejected),
            (
                answer(429, "Retry-After: 3600\r\n", "{}"),
                EngineError::ServerLimitReached(Duration::from_secs(3_600)),
            ),
            (
                answer(429, "Retry-After: 999999999999\r\n", "{}"),
                EngineError::ServerLimitReached(Duration::from_secs(DAY_SECONDS)),
            ),
        ] {
            let fake = Fake::answering(vec![answer]);
            assert_eq!(hear(&fake.engine(), ""), Err(expected));
            assert_eq!(fake.asked().len(), 1);
        }
    }

    #[test]
    fn the_check_tells_a_refused_key_from_a_server_that_is_not_there() {
        let go = AtomicBool::new(false);
        for (status, expected) in [
            (200, Ok(())),
            (401, Err(EngineError::KeyRejected)),
            (302, Err(EngineError::ServerUnavailable)),
            (500, Err(EngineError::ServerUnavailable)),
        ] {
            let fake = Fake::answering(vec![answer(status, "Location: /elsewhere\r\n", "")]);
            assert_eq!(fake.engine().check(&go), expected);
            assert!(fake.asked()[0].starts_with("GET /v1/models HTTP/1.1\r\n"));
        }
        let gone = Fake::answering(Vec::new());
        let engine = gone.engine();
        gone.asked();
        assert_eq!(engine.check(&go), Err(EngineError::ServerUnavailable));
    }

    #[test]
    fn cancelling_ends_the_upload_and_no_process_shows_the_key() {
        let fake = Fake::answering(vec![NOTHING.to_owned()]);
        let engine = fake.engine();
        let cancel = AtomicBool::new(false);
        let directory = tempfile::tempdir().unwrap();
        thread::scope(|scope| {
            let request = scope.spawn(|| {
                engine.request(
                    "/v1/models",
                    &[],
                    "form-string = \"keywords[]=비밀\"\n",
                    directory.path(),
                    &cancel,
                )
            });
            while fake.asked.lock().unwrap().is_empty() {
                thread::sleep(Duration::from_millis(5));
            }
            let processes = Command::new("/bin/ps").arg("-axwwo").arg("args").output();
            let processes = String::from_utf8_lossy(&processes.unwrap().stdout).into_owned();
            assert!(processes.contains(&engine.origin), "curl is running");
            assert!(!processes.contains(KEY) && !processes.contains("비밀"));
            cancel.store(true, Ordering::SeqCst);
            assert!(matches!(
                request.join().unwrap(),
                Err(EngineError::Cancelled)
            ));
        });
        // The fake is done only once curl is gone.
        fake.asked();
    }

    #[test]
    fn curl_ignores_the_users_own_settings_and_never_leaves_https() {
        let arguments = curl_arguments("https://example.test", "/v1/models", Path::new("/tmp/out"));
        assert_eq!(arguments[0], "--disable");
        let pair = ["--proto", "=https"];
        assert!(arguments.windows(2).any(|window| window == pair));
        for refused in ["--location", "--insecure", "--verbose"] {
            assert!(!arguments.iter().any(|argument| argument == refused));
        }
        assert_eq!(Server::default().origin, "https://transcribe.chann.dev");
    }

    #[test]
    fn a_long_recording_goes_in_pieces_and_keeps_its_times() {
        let directory = tempfile::tempdir().unwrap();
        let audio = directory.path().join("long.wav");
        let seconds = 320;
        write_wav(&audio, &vec![0.0; seconds * 8_000]).unwrap();
        // The same samples at 8 kHz, so there is something to convert.
        let mut bytes = fs::read(&audio).unwrap();
        bytes[24..28].copy_from_slice(&8_000_u32.to_le_bytes());
        bytes[28..32].copy_from_slice(&16_000_u32.to_le_bytes());
        fs::write(&audio, bytes).unwrap();

        let fake = Fake::answering(vec![answer(200, "", HEARD); 2]);
        let percents = Arc::new(Mutex::new(Vec::new()));
        let seen = percents.clone();
        let (transcript, duration_ms) = fake
            .engine()
            .transcribe(
                &audio,
                None,
                &WhisperOptions {
                    language: "th".to_owned(),
                    ..WhisperOptions::default()
                },
                &DictionaryContext::default(),
                &AtomicBool::new(false),
                Box::new(move |percent| seen.lock().unwrap().push(percent)),
            )
            .unwrap();
        let asked = fake.asked();
        let sent = |request: &str| {
            let head = request
                .split("content-length: ")
                .nth(1)
                .or_else(|| request.split("Content-Length: ").nth(1));
            head.unwrap()
                .lines()
                .next()
                .unwrap()
                .parse::<u64>()
                .unwrap()
        };

        assert_eq!(duration_ms, seconds as u64 * 1_000);
        assert_eq!(transcript.language, None, "the server has no Thai");
        assert!(!asked[0].contains("name=\"language\""));
        assert_eq!(transcript.segments.len(), 2);
        assert_eq!(transcript.segments[0].start_ms, 1_000);
        // 32 bytes a millisecond, and the forms around the two pieces are of one length.
        let first_ms = (sent(&asked[0]) - sent(&asked[1])) / 32;
        let offset = transcript.segments[1].start_ms - 1_000;
        assert_eq!(offset - (duration_ms - offset), first_ms);
        assert_eq!(percents.lock().unwrap().last(), Some(&100));
        assert_eq!(percents.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_key_is_saved_unless_the_server_refuses_it() {
        let directory = tempfile::tempdir().unwrap();
        let keychain = throwaway(directory.path());
        let with = |fake: &Fake| Server {
            origin: fake.origin.clone(),
            keychain: keychain.clone(),
        };

        let refusing = Fake::answering(vec![answer(401, "", "{}")]);
        assert_eq!(with(&refusing).save_key(KEY), Err(KeyError::Rejected));
        assert_eq!(keychain.read(), Ok(None));
        assert_eq!(
            with(&refusing).save_key("not a key"),
            Err(KeyError::Rejected),
            "refused without asking"
        );

        let down = Fake::answering(vec![answer(502, "", "{}")]);
        assert_eq!(with(&down).save_key(KEY), Ok(()));
        assert_eq!(keychain.read().unwrap().as_deref(), Some(KEY));
    }

    #[test]
    fn a_key_is_taken_back_and_one_that_is_gone_is_fine() {
        let directory = tempfile::tempdir().unwrap();
        let revoke = |fake: &Fake| {
            Server {
                origin: fake.origin.clone(),
                keychain: throwaway(tempfile::tempdir_in(&directory).unwrap().path()),
            }
            .revoke_key(KEY)
        };
        for (status, expected) in [
            (204, Ok(())),
            (401, Ok(())),
            (409, Ok(())),
            (403, Err(EngineError::ServerUnavailable)),
            (429, Err(EngineError::ServerUnavailable)),
            (502, Err(EngineError::ServerUnavailable)),
        ] {
            let fake = Fake::answering(vec![answer(status, "", "")]);
            assert_eq!(revoke(&fake), expected, "{status}");
            let asked = fake.asked().remove(0);
            assert!(asked.starts_with("DELETE /api/app-key HTTP/1.1\r\n"));
            assert!(asked.contains(&format!("Authorization: Bearer {KEY}\r\n")));
        }
        let gone = Fake::answering(Vec::new());
        assert_eq!(revoke(&gone), Err(EngineError::ServerUnavailable));
    }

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
    fn a_time_the_server_got_wrong_does_not_fail_the_recording() {
        let mut heard = segment("안녕", &["안녕 1e300 -4"]);
        heard.segments[0].end = f64::NAN;
        assert_eq!(texts(&heard), ["안녕"]);
        assert_eq!(heard.lines(1_000)[0].end_ms, 1_000);
    }

    /// Sends a spoken sentence to the real server with the key in the login Keychain:
    /// `cargo test -p backup-mic --lib -- --ignored the_real_server_hears`.
    #[test]
    #[ignore = "needs the network and a saved API key"]
    fn the_real_server_hears_a_sentence() {
        let directory = tempfile::tempdir().unwrap();
        let audio = directory.path().join("spoken.aiff");
        let spoken = Command::new("/usr/bin/say")
            .args(["-v", "Yuna", "-o"])
            .arg(&audio)
            .arg("안녕하세요. 오늘 회의를 시작하겠습니다.")
            .status();
        assert!(spoken.unwrap().success());
        let server = Server::default();
        let key = server.keychain.read().unwrap().expect("a saved key");
        let mut engine = server.engine(key);
        let cancel = AtomicBool::new(false);
        engine.check(&cancel).unwrap();
        let (transcript, _) = engine
            .transcribe(
                &audio,
                None,
                &WhisperOptions::default(),
                &DictionaryContext::default(),
                &cancel,
                Box::new(|_| {}),
            )
            .unwrap();
        let text = transcript.segments.iter().map(|line| line.text.as_str());
        assert!(text.collect::<String>().contains("회의"));
    }
}
