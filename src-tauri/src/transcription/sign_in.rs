//! Getting an API key for the server by signing in with Google in the user's browser.
//!
//! The browser brings a code back to a port of this Mac, where any program may see it or send one
//! of its own. The code is therefore worth nothing without the verifier, which never leaves this
//! process except on its way to the server, and only an answer with this sign-in's `state` counts.

use std::{
    ffi::c_void,
    fs::File,
    io::{self, Read as _, Write as _},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use serde::Deserialize;

use super::{
    engine::EngineError,
    server::{CANCEL_POLL, KeyError, Server, send},
};
use crate::platform::macos::keychain::is_key;

/// The server forgets a sign-in after the same time.
const TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// A browser opens connections ahead of need, and those stay silent.
const VISIT: Duration = Duration::from_secs(10);
const MAX_VISITORS: usize = 16;
/// Room for the cookies of everything else the user runs on 127.0.0.1, which come along.
const MAX_REQUEST_BYTES: usize = 64 * 1024;

/// Why a sign-in ended without a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInError {
    Cancelled,
    /// The account waits for approval.
    Pending,
    Blocked,
    TimedOut,
    Failed,
    /// The Keychain did not take the key.
    Storage,
}

impl SignInError {
    /// `None` for a cancelled sign-in, which is no error.
    pub const fn message_code(self) -> Option<&'static str> {
        match self {
            Self::Cancelled => None,
            Self::Pending => Some("server_sign_in_pending"),
            Self::Blocked => Some("server_sign_in_blocked"),
            Self::TimedOut => Some("server_sign_in_timed_out"),
            Self::Failed => Some("server_sign_in_failed"),
            Self::Storage => Some(KeyError::Storage.message_code()),
        }
    }
}

impl From<io::Error> for SignInError {
    fn from(_: io::Error) -> Self {
        Self::Failed
    }
}

impl From<EngineError> for SignInError {
    fn from(error: EngineError) -> Self {
        match error {
            EngineError::Cancelled => Self::Cancelled,
            _ => Self::Failed,
        }
    }
}

/// What the server gives for a sign-in.
#[derive(Deserialize)]
pub struct Issued {
    pub key: String,
    /// The address of the account the key is for.
    pub email: String,
}

/// Signs in and returns what `keep` makes of the key.
///
/// Blocking, for up to ten minutes. `open` gets the address for the browser and tells whether it
/// could be opened. A key that `keep` fails on is deleted on the server.
pub fn sign_in<T>(
    server: &Server,
    cancel: &AtomicBool,
    open: impl FnOnce(&str) -> bool,
    keep: impl FnOnce(&Issued) -> Result<T, SignInError>,
) -> Result<T, SignInError> {
    sign_in_within(TIMEOUT, server, cancel, open, keep)
}

fn sign_in_within<T>(
    timeout: Duration,
    server: &Server,
    cancel: &AtomicBool,
    open: impl FnOnce(&str) -> bool,
    keep: impl FnOnce(&Issued) -> Result<T, SignInError>,
) -> Result<T, SignInError> {
    let until = Instant::now() + timeout;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let verifier = random_token()?;
    let state = random_token()?;
    let opened = open(&format!(
        "{}/auth/app/login?port={port}&challenge={}&state={state}",
        server.origin,
        challenge(&verifier)
    ));
    if !opened {
        return Err(SignInError::Failed);
    }
    let (browser, answer) = wait_for_answer(listener, &state, until, cancel)?;
    let result = answer.and_then(|code| connect(server, &code, &verifier, cancel, keep));
    respond(browser, "200 OK", message(&result));
    result
}

/// Trades the code for a key and has it kept.
fn connect<T>(
    server: &Server,
    code: &str,
    verifier: &str,
    cancel: &AtomicBool,
    keep: impl FnOnce(&Issued) -> Result<T, SignInError>,
) -> Result<T, SignInError> {
    let body = serde_json::json!({ "code": code, "verifier": verifier, "name": "Backup Mic" });
    let config = format!(
        "header = \"Content-Type: application/json\"\ndata = \"{}\"\n",
        body.to_string().replace('"', "\\\"")
    );
    let arguments = ["--max-time".to_owned(), "20".to_owned()];
    if cancel.load(Ordering::SeqCst) {
        return Err(SignInError::Cancelled);
    }
    // No file for the answer, because the key is in it. Cancelling does not end this request: the
    // server may have made the key already, and only the answer tells which one to take back.
    let reply = send(
        &server.origin,
        "/auth/app/token",
        &arguments,
        &config,
        None,
        &AtomicBool::new(false),
    )?;
    let issued: Issued = match reply {
        Some(reply) if reply.status == 200 => {
            serde_json::from_str(&reply.body).map_err(|_| SignInError::Failed)?
        }
        // The account was blocked since it signed in.
        Some(reply) if reply.status == 403 => return Err(SignInError::Blocked),
        _ => return Err(SignInError::Failed),
    };
    if !is_key(&issued.key) {
        return Err(SignInError::Failed);
    }
    let kept = check(server, &issued.key, cancel).and_then(|()| keep(&issued));
    if kept.is_err() {
        // Nobody has a use for the key, and it would never expire.
        let _ = server.revoke_key(&issued.key);
    }
    kept
}

fn check(server: &Server, key: &str, cancel: &AtomicBool) -> Result<(), SignInError> {
    if cancel.load(Ordering::SeqCst) {
        return Err(SignInError::Cancelled);
    }
    match server.engine(key.to_owned()).check(cancel) {
        Err(EngineError::Cancelled) => Err(SignInError::Cancelled),
        Err(EngineError::KeyRejected) => Err(SignInError::Failed),
        // A server that does not answer has only just issued the key.
        Ok(()) | Err(_) => Ok(()),
    }
}

/// A connection whose request is still coming in.
struct Visitor {
    stream: TcpStream,
    request: Vec<u8>,
    until: Instant,
}

impl Visitor {
    /// The request up to its body, or `None` while there is more to come. Fails when there never
    /// will be, or when there is too much.
    fn request(&mut self) -> io::Result<Option<String>> {
        let mut buffer = [0; 4096];
        while self.request.len() <= MAX_REQUEST_BYTES {
            match self.stream.read(&mut buffer) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(read) => self.request.extend_from_slice(&buffer[..read]),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(error) => return Err(error),
            }
            let end = self.request.windows(4).position(|end| end == b"\r\n\r\n");
            if let Some(end) = end {
                return Ok(Some(
                    String::from_utf8_lossy(&self.request[..end]).into_owned(),
                ));
            }
        }
        Err(io::ErrorKind::InvalidData.into())
    }
}

/// Waits until the browser comes back from this sign-in, and turns everyone else away. The port
/// is free again once this returns.
///
/// Visitors are heard side by side, so one that says nothing does not hold up the browser.
fn wait_for_answer(
    listener: TcpListener,
    state: &str,
    until: Instant,
    cancel: &AtomicBool,
) -> Result<(TcpStream, Result<String, SignInError>), SignInError> {
    let host = listener.local_addr()?.to_string();
    let mut visitors = Vec::new();
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(SignInError::Cancelled);
        }
        if Instant::now() >= until {
            return Err(SignInError::TimedOut);
        }
        for _ in 0..MAX_VISITORS {
            let Ok((stream, _)) = listener.accept() else {
                break;
            };
            if stream.set_nonblocking(true).is_ok() {
                visitors.push(Visitor {
                    stream,
                    request: Vec::new(),
                    until: Instant::now() + VISIT,
                });
            }
        }
        // The oldest go first, because the browser sends its request at once.
        visitors.drain(..visitors.len().saturating_sub(MAX_VISITORS));
        for mut visitor in std::mem::take(&mut visitors) {
            match visitor.request() {
                Ok(Some(request)) => match read_answer(&request, &host, state) {
                    Some(answer) => return Ok((visitor.stream, answer)),
                    None => respond(
                        visitor.stream,
                        "404 Not Found",
                        message::<()>(&Err(SignInError::Failed)),
                    ),
                },
                Ok(None) if Instant::now() < visitor.until => visitors.push(visitor),
                Ok(None) | Err(_) => {}
            }
        }
        std::thread::sleep(CANCEL_POLL);
    }
}

/// The code or the refusal that a request brings back from this sign-in, or `None` for any other
/// request. A page elsewhere that points its own name at this Mac gives itself away by `Host`.
fn read_answer(request: &str, host: &str, state: &str) -> Option<Result<String, SignInError>> {
    let mut lines = request.split("\r\n");
    let query = lines
        .next()?
        .strip_prefix("GET /?")?
        .strip_suffix(" HTTP/1.1")?;
    let mut hosts = lines
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("host"));
    if hosts.next()?.1.trim() != host || hosts.next().is_some() {
        return None;
    }
    let value = |name: &str| {
        query
            .split('&')
            .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
    };
    if value("state")? != state {
        return None;
    }
    match (value("code"), value("error")) {
        // A code has to be a plain word for curl, just like a key.
        (Some(code), None) if is_key(code) => Some(Ok(code.to_owned())),
        (None, Some("pending")) => Some(Err(SignInError::Pending)),
        (None, Some("blocked")) => Some(Err(SignInError::Blocked)),
        (None, Some("cancelled")) => Some(Err(SignInError::Cancelled)),
        (None, Some("failed")) => Some(Err(SignInError::Failed)),
        _ => None,
    }
}

const fn message<T>(result: &Result<T, SignInError>) -> &'static str {
    match result {
        Ok(_) => "Backup Mic에 연결했습니다. 이 창을 닫아도 됩니다.",
        Err(SignInError::Cancelled) => "로그인을 취소했습니다. 이 창을 닫아도 됩니다.",
        Err(SignInError::Pending) => {
            "계정이 승인을 기다리고 있습니다. 승인을 받은 뒤 Backup Mic에서 다시 로그인해 주세요."
        }
        Err(SignInError::Blocked) => "이 계정으로는 전사 서버를 쓸 수 없습니다.",
        Err(SignInError::Storage) => {
            "키체인에 API 키를 저장하지 못했습니다. Backup Mic에서 다시 로그인해 주세요."
        }
        Err(SignInError::TimedOut | SignInError::Failed) => {
            "로그인하지 못했습니다. Backup Mic에서 다시 로그인해 주세요."
        }
    }
}

/// Shows `message` in the browser. Nothing from the request may get into the page.
fn respond(mut browser: TcpStream, status: &str, message: &str) {
    let page = format!(
        "<!doctype html><html lang=\"ko\"><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\"><title>Backup Mic</title>\
         <style>:root{{color-scheme:light dark}}body{{margin:20vh auto;max-width:26em;\
         padding:0 1.5em;font:17px/1.6 -apple-system,sans-serif;text-align:center;\
         word-break:keep-all}}</style><p>{message}</p></html>"
    );
    // A browser that is gone loses only this page.
    let _ = browser
        .set_nonblocking(false)
        .and_then(|()| browser.set_write_timeout(Some(Duration::from_secs(1))))
        .and_then(|()| {
            write!(
                browser,
                "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
                 Content-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\
                 Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n\
                 Referrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\n\r\n{page}",
                page.len()
            )
        });
}

/// 256 random bits as text.
fn random_token() -> io::Result<String> {
    let mut bytes = [0; 32];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(base64url(&bytes))
}

/// What the server gets of `verifier` at first: its SHA-256.
fn challenge(verifier: &str) -> String {
    unsafe extern "C" {
        /// From CommonCrypto, which is a part of libSystem.
        fn CC_SHA256(data: *const c_void, length: u32, digest: *mut u8) -> *mut u8;
    }
    let mut digest = [0; 32];
    // SAFETY: The data is as long as it says (43 bytes), and a SHA-256 fills exactly 32 bytes.
    unsafe {
        CC_SHA256(
            verifier.as_ptr().cast(),
            verifier.len() as u32,
            digest.as_mut_ptr(),
        )
    };
    base64url(&digest)
}

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    bytes
        .chunks(3)
        .flat_map(|chunk| {
            let bits = (0..3).fold(0, |bits, index| {
                bits << 8 | usize::from(chunk.get(index).copied().unwrap_or(0))
            });
            (0..=chunk.len()).map(move |index| char::from(ALPHABET[bits >> (18 - 6 * index) & 63]))
        })
        .collect()
}

#[cfg(test)]
pub(super) mod tests {
    use std::{process::Command, thread};

    use super::*;
    use crate::{
        platform::macos::keychain::throwaway,
        transcription::server::tests::{Fake, KEY, answer},
    };

    pub(in crate::transcription) const CODE: &str = "code-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const ISSUED: &str = r#"{"key":"sk-example-AAAAAAAAAAAAAAAA_-","email":"someone@example.com"}"#;

    /// What a browser can tell from the address it is given.
    pub(in crate::transcription) struct Browser {
        port: u16,
        state: String,
        challenge: String,
    }

    impl Browser {
        pub(in crate::transcription) fn given(url: &str) -> Self {
            let value = |name: &str| {
                let rest = url.split_once(&format!("{name}=")).unwrap().1;
                rest.split('&').next().unwrap().to_owned()
            };
            Self {
                port: value("port").parse().unwrap(),
                state: value("state"),
                challenge: value("challenge"),
            }
        }

        fn connect(&self) -> TcpStream {
            TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).unwrap()
        }

        /// Sends `request` as it is, and gives whatever comes back.
        fn send(&self, request: &str) -> String {
            let mut stream = self.connect();
            let mut answer = String::new();
            // Fails once too much was sent.
            let _ = stream.write_all(request.as_bytes());
            let _ = stream.read_to_string(&mut answer);
            answer
        }

        fn get(&self, target: &str) -> String {
            let port = self.port;
            self.send(&format!(
                "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
            ))
        }

        /// Comes back from the sign-in with `answer`.
        pub(in crate::transcription) fn bring(&self, answer: &str) -> String {
            self.get(&format!("/?{answer}&state={}", self.state))
        }
    }

    /// Whether nothing listens there any more. A process that another test starts holds the port
    /// too until it runs its own program.
    fn is_closed(port: u16) -> bool {
        (0..100).any(|_| {
            thread::sleep(Duration::from_millis(20));
            TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err()
        })
    }

    /// Saves the key and gives the account, as the app does.
    fn keep(server: &Server) -> impl FnOnce(&Issued) -> Result<String, SignInError> {
        |issued| {
            let saved = server.keychain.save(&issued.key);
            saved.map_err(|_| SignInError::Storage)?;
            Ok(issued.email.clone())
        }
    }

    /// Signs in at `server` while `browse` plays the browser on another thread.
    fn with_browser<T: Send>(
        server: &Server,
        cancel: &AtomicBool,
        browse: impl FnOnce(&Browser) -> T + Send,
    ) -> (Result<String, SignInError>, T) {
        thread::scope(|scope| {
            let mut browser = None;
            let open = |url: &str| {
                let given = Browser::given(url);
                browser = Some(scope.spawn(move || browse(&given)));
                true
            };
            let timeout = Duration::from_secs(20);
            let result = sign_in_within(timeout, server, cancel, open, keep(server));
            (result, browser.unwrap().join().unwrap())
        })
    }

    fn at(fake: &Fake, directory: &tempfile::TempDir) -> Server {
        Server {
            origin: fake.origin.clone(),
            keychain: throwaway(directory.path()),
        }
    }

    /// A server that nothing is asked of.
    fn unused(directory: &tempfile::TempDir) -> Server {
        at(&Fake::answering(Vec::new()), directory)
    }

    #[test]
    fn the_challenge_is_the_one_of_the_standard() {
        // RFC 7636, appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let token = random_token().unwrap();
        assert_eq!(token.len(), 43);
        assert_ne!(token, random_token().unwrap());
    }

    #[test]
    fn a_sign_in_gets_a_key_that_the_server_takes() {
        let directory = tempfile::tempdir().unwrap();
        let fake = Fake::answering(vec![answer(200, "", ISSUED), answer(200, "", "{}")]);
        let server = at(&fake, &directory);

        let (result, (page, challenged, closed)) =
            with_browser(&server, &AtomicBool::new(false), |browser| {
                let page = browser.bring(&format!("code={CODE}"));
                (page, browser.challenge.clone(), is_closed(browser.port))
            });
        assert_eq!(result.as_deref(), Ok("someone@example.com"));
        assert_eq!(server.keychain.read().unwrap().as_deref(), Some(KEY));
        assert!(page.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(page.contains("Backup Mic에 연결했습니다. 이 창을 닫아도 됩니다."));
        assert!(!page.contains(KEY) && !page.contains(CODE));
        assert!(closed, "the port is free again");

        let asked = fake.asked();
        assert!(asked[0].starts_with("POST /auth/app/token HTTP/1.1\r\n"));
        assert!(asked[0].contains("Content-Type: application/json\r\n"));
        let body = asked[0].split_once("\r\n\r\n").unwrap().1;
        let body: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(body["code"], CODE);
        assert_eq!(body["name"], "Backup Mic");
        assert_eq!(challenge(body["verifier"].as_str().unwrap()), challenged);
        assert!(asked[1].starts_with("GET /v1/models HTTP/1.1\r\n"));
    }

    #[test]
    fn only_the_answer_to_this_sign_in_ends_it() {
        let directory = tempfile::tempdir().unwrap();
        let fake = Fake::answering(vec![answer(200, "", ISSUED), answer(200, "", "{}")]);
        let (result, page) =
            with_browser(&at(&fake, &directory), &AtomicBool::new(false), |browser| {
                let (port, state) = (browser.port, &browser.state);
                // A browser holds connections open like this, and a port scan leaves at once.
                let silent = (0..40).map(|_| browser.connect()).collect::<Vec<_>>();
                drop(browser.connect());
                let mut slow = browser.connect();
                slow.write_all(b"GET /?code=").unwrap();

                let good = format!("/?code={CODE}&state={state}");
                let host = format!("Host: 127.0.0.1:{port}\r\n");
                for stray in [
                    browser.get("/"),
                    browser.get("/favicon.ico"),
                    browser.get(&format!("/?state={state}")),
                    browser.get(&format!("/?code={CODE}")),
                    browser.get(&format!("/?code={CODE}&state=<b>other</b>")),
                    browser.get(&format!("/?error=cancelled&state={}", "x".repeat(43))),
                    browser.get(&format!("/other{}", &good[1..])),
                    browser.bring("error=<script>"),
                    browser.bring(&format!("code={CODE}%22")),
                    browser.bring(&format!("code={CODE}&error=failed")),
                    browser.send(&format!("POST {good} HTTP/1.1\r\n{host}\r\n")),
                    browser.send(&format!("GET {good} HTTP/1.1\r\n\r\n")),
                    browser.send(&format!(
                        "GET {good} HTTP/1.1\r\nHost: evil.example:{port}\r\n\r\n"
                    )),
                    browser.send(&format!("GET {good} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")),
                    browser.send(&format!("GET {good} HTTP/1.1\r\n{host}{host}\r\n")),
                    browser.send("\r\n\r\n"),
                ] {
                    assert!(stray.starts_with("HTTP/1.1 404 "), "{stray}");
                    assert!(stray.contains("로그인하지 못했습니다."));
                    for reflected in ["<b>", "<script>", CODE, state.as_str()] {
                        assert!(!stray.contains(reflected), "{reflected}");
                    }
                }
                let endless = format!("GET {good} HTTP/1.1\r\n{host}X: {}", "x".repeat(200_000));
                assert_eq!(browser.send(&endless), "", "cut off without an answer");

                let page = browser.bring(&format!("code={CODE}"));
                drop((silent, slow));
                page
            });
        assert_eq!(result.as_deref(), Ok("someone@example.com"));
        assert!(page.contains("연결했습니다"));
        assert_eq!(fake.asked().len(), 2, "no stray code got to the server");
    }

    #[test]
    fn a_refusal_is_told_apart_and_asks_nothing_of_the_server() {
        let directory = tempfile::tempdir().unwrap();
        let server = unused(&directory);
        for (brought, expected, code, shown) in [
            (
                "error=pending",
                SignInError::Pending,
                Some("server_sign_in_pending"),
                "승인을 기다리고",
            ),
            (
                "error=blocked",
                SignInError::Blocked,
                Some("server_sign_in_blocked"),
                "이 계정으로는",
            ),
            ("error=cancelled", SignInError::Cancelled, None, "취소"),
            (
                "error=failed",
                SignInError::Failed,
                Some("server_sign_in_failed"),
                "로그인하지 못했습니다",
            ),
        ] {
            let (result, page) = with_browser(&server, &AtomicBool::new(false), |browser| {
                browser.bring(brought)
            });
            assert_eq!(result, Err(expected));
            assert_eq!(expected.message_code(), code);
            assert!(page.contains(shown), "{page}");
        }
        assert_eq!(server.keychain.read(), Ok(None));
    }

    #[test]
    fn a_key_the_server_does_not_give_or_does_not_take_is_not_saved() {
        let wrong_shape = r#"{"key":"sk\" --url","email":"someone@example.com"}"#;
        for (answers, expected) in [
            (vec![answer(400, "", "{}")], SignInError::Failed),
            (vec![answer(403, "", "{}")], SignInError::Blocked),
            (vec![answer(502, "", "")], SignInError::Failed),
            (vec![answer(200, "", "not json")], SignInError::Failed),
            (vec![answer(200, "", wrong_shape)], SignInError::Failed),
            (
                vec![
                    answer(200, "", ISSUED),
                    answer(401, "", "{}"),
                    answer(401, "", "{}"),
                ],
                SignInError::Failed,
            ),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let fake = Fake::answering(answers);
            let server = at(&fake, &directory);
            let earlier = KEY.replace('A', "B");
            server.keychain.save(&earlier).unwrap();
            let (result, page) = with_browser(&server, &AtomicBool::new(false), |browser| {
                browser.bring(&format!("code={CODE}"))
            });
            assert_eq!(result, Err(expected));
            assert!(!page.contains("연결했습니다"));
            assert_eq!(server.keychain.read(), Ok(Some(earlier)));
            fake.asked();
        }
    }

    #[test]
    fn a_key_that_cannot_be_saved_is_taken_back() {
        let directory = tempfile::tempdir().unwrap();
        let fake = Fake::answering(vec![
            answer(200, "", ISSUED),
            answer(200, "", "{}"),
            answer(204, "", ""),
        ]);
        let server = at(&fake, &directory);
        // Without its folder, the keychain cannot be written again either.
        directory.close().unwrap();
        let (result, page) = with_browser(&server, &AtomicBool::new(false), |browser| {
            browser.bring(&format!("code={CODE}"))
        });
        assert_eq!(result, Err(SignInError::Storage));
        assert!(page.contains("키체인에"));
        let asked = fake.asked();
        assert!(asked[2].starts_with("DELETE /api/app-key HTTP/1.1\r\n"));
        assert!(asked[2].contains(KEY));
    }

    #[test]
    fn cancelling_or_waiting_too_long_frees_the_port() {
        let directory = tempfile::tempdir().unwrap();
        let server = unused(&directory);
        let cancel = AtomicBool::new(false);
        let (result, (since, port)) = with_browser(&server, &cancel, |browser| {
            let _silent = browser.connect();
            thread::sleep(Duration::from_millis(100));
            cancel.store(true, Ordering::SeqCst);
            (Instant::now(), browser.port)
        });
        assert_eq!(result, Err(SignInError::Cancelled));
        assert!(since.elapsed() < Duration::from_secs(1));
        assert!(is_closed(port));

        let mut port = 0;
        let result = sign_in_within(
            Duration::from_millis(100),
            &server,
            &AtomicBool::new(false),
            |url| {
                port = Browser::given(url).port;
                true
            },
            keep(&server),
        );
        assert_eq!(result, Err(SignInError::TimedOut));
        assert!(is_closed(port));
        let refused = sign_in(&server, &AtomicBool::new(false), |_| false, keep(&server));
        assert_eq!(refused, Err(SignInError::Failed), "no browser");
    }

    #[test]
    fn no_process_shows_the_code_or_the_verifier_and_a_key_made_too_late_is_taken_back() {
        let directory = tempfile::tempdir().unwrap();
        let fake = Fake::answering(vec![answer(200, "", ISSUED), answer(204, "", "")]);
        let server = at(&fake, &directory);
        let cancel = AtomicBool::new(false);
        let (result, page) = with_browser(&server, &cancel, |browser| {
            let held = fake.hold.lock().unwrap();
            thread::scope(|scope| {
                let page = scope.spawn(|| browser.bring(&format!("code={CODE}")));
                while fake.asked.lock().unwrap().is_empty() {
                    thread::sleep(Duration::from_millis(5));
                }
                let processes = Command::new("/bin/ps").arg("-axwwo").arg("args").output();
                let processes = String::from_utf8_lossy(&processes.unwrap().stdout).into_owned();
                let asked = fake.asked.lock().unwrap()[0].clone();
                let verifier = asked.split("\"verifier\":\"").nth(1).unwrap();
                assert!(processes.contains(&fake.origin), "curl is running");
                assert!(!processes.contains(CODE) && !processes.contains(&verifier[..43]));
                cancel.store(true, Ordering::SeqCst);
                thread::sleep(CANCEL_POLL * 4);
                drop(held);
                page.join().unwrap()
            })
        });
        assert_eq!(result, Err(SignInError::Cancelled));
        assert!(page.contains("취소했습니다"));
        assert_eq!(server.keychain.read(), Ok(None));
        let taken_back = fake.asked.lock().unwrap().get(1).cloned();
        let taken_back = taken_back.expect("nobody else knows the key");
        assert!(taken_back.starts_with("DELETE /api/app-key HTTP/1.1\r\n"));
        assert!(taken_back.contains(KEY));
    }

    /// Signs in at a transcription server that runs for this test, at the address in
    /// `BACKUP_MIC_SIGN_IN_SERVER`. In place of Google it has something that vouches for the
    /// e-mail address sent to it as the code, and its administrator is `admin@example.com`:
    /// `cargo test -p backup-mic --lib -- --ignored a_real_server_gives`.
    #[test]
    #[ignore = "needs a transcription server with a stand-in for Google"]
    fn a_real_server_gives_a_key_and_takes_it_back() {
        let origin = std::env::var("BACKUP_MIC_SIGN_IN_SERVER").expect("the server's address");
        assert!(origin.starts_with("http://127.0.0.1:"), "never a real one");
        let directory = tempfile::tempdir().unwrap();
        let server = Server {
            origin,
            keychain: throwaway(directory.path()),
        };
        // The headers of the answer, without following it anywhere.
        let head = |url: &str, cookie: &str| {
            let output = Command::new("/usr/bin/curl")
                .args(["--disable", "--silent", "--output", "/dev/null"])
                .args([
                    "--dump-header",
                    "-",
                    "--header",
                    &format!("Cookie: {cookie}"),
                ])
                .args(["--url", url])
                .output();
            String::from_utf8(output.unwrap().stdout).unwrap()
        };
        let header = |head: &str, name: &str| {
            let line = head.lines().find_map(|line| line.strip_prefix(name));
            line.expect(name).trim().to_owned()
        };
        let sign_in_as = |google: &str| {
            thread::scope(|scope| {
                sign_in_within(
                    Duration::from_secs(20),
                    &server,
                    &AtomicBool::new(false),
                    |url| {
                        let login = head(url, "");
                        let origin = &server.origin;
                        scope.spawn(move || {
                            let to_google = header(&login, "Location:");
                            assert!(to_google.starts_with("https://accounts.google.com/"));
                            let state = to_google.split("&state=").nth(1).unwrap();
                            let state = state.split('&').next().unwrap();
                            let cookie = header(&login, "Set-Cookie:");
                            let cookie = cookie.split(';').next().unwrap();
                            let callback =
                                format!("{origin}/auth/google/callback?{google}&state={state}");
                            let back = header(&head(&callback, cookie), "Location:");
                            assert!(back.starts_with("http://127.0.0.1:"), "{back}");
                            head(&back, "");
                        });
                        true
                    },
                    keep(&server),
                )
            })
        };
        let check = |key: &str| server.engine(key.to_owned()).check(&AtomicBool::new(false));

        assert_eq!(
            sign_in_as("code=someone@example.com"),
            Err(SignInError::Pending)
        );
        assert_eq!(
            sign_in_as("error=access_denied"),
            Err(SignInError::Cancelled)
        );
        assert_eq!(server.keychain.read(), Ok(None));

        let admin = "code=admin@example.com";
        assert_eq!(sign_in_as(admin).as_deref(), Ok("admin@example.com"));
        let first = server.keychain.read().unwrap().unwrap();
        assert_eq!(check(&first), Ok(()));
        assert_eq!(sign_in_as(admin).as_deref(), Ok("admin@example.com"));
        let second = server.keychain.read().unwrap().unwrap();
        assert_ne!(first, second);
        assert_eq!(server.revoke_key(&first), Ok(()));
        assert_eq!(check(&first), Err(EngineError::KeyRejected));
        assert_eq!(check(&second), Ok(()));

        assert_eq!(server.revoke_key(&second), Ok(()));
        assert_eq!(check(&second), Err(EngineError::KeyRejected));
        assert_eq!(server.revoke_key(&second), Ok(()), "already gone");
    }
}
