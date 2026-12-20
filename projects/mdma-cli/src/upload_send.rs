//! The sending half of `mdma upload` (ADR-046 S3): the files the plan calls new go to the
//! node's console, one `PUT /api/inbox/files/<rel>` each, and each is ingested as soon as it
//! has arrived. The CLI states its own source for the ingest (ADR-020: `mdma`/`Upload` and
//! `Source("upload")`), so the console stays a file sink.
//!
//! A transfer that fails in a way a second try may mend (the network, a busy or failing node,
//! a body the node found different from its hash) is restarted from the first byte, up to
//! [`RETRIES`] times. What is said while it runs goes to stderr: a live line on a terminal, and
//! one line a file everywhere.

use crate::import_view::{LiveKey, LiveLine};
use crate::origins::upload_source;
use crate::transfer::error_chain;
use color_eyre::eyre::eyre;
use color_eyre::Result;
use library_ipc_client::{CanonicalHash, InboxPath};
use library_scan::ScanFile;
use mdma_client::LibraryBackend;
use music_facts::MusicValue;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use storage_primitives::{bytes_progress_text, ByteSize};
use track_formatter::short_hash;

/// How many times a failed transfer is tried again.
pub(crate) const RETRIES: u32 = 2;

/// The slowest speed a transfer is expected to keep up, in bytes a second. A request that
/// takes longer than its file needs at this speed (plus [`REQUEST_FLOOR`]) is given up and
/// tried again: nothing hangs for ever on a stalled connection.
const SLOWEST_SPEED: u64 = 50_000;

/// What is added to the time a file needs at [`SLOWEST_SPEED`]: the node reads and checks the
/// file after the last byte, and answers only then.
const REQUEST_FLOOR: Duration = Duration::from_secs(120);

/// How long one PUT of a file of `size` bytes may take, all told.
pub(crate) fn request_timeout(size: u64) -> Duration {
    Duration::from_secs(size / SLOWEST_SPEED) + REQUEST_FLOOR
}

/// The speed is that of the last this-many seconds.
const RATE_WINDOW: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------------------------
// The transfer

/// Why a file was not put into the node's inbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PutError {
    /// The node answered with a refusal (or something that is not an answer to a PUT).
    Refused { status: u16, message: String },
    /// The request did not get through, or its answer did not come back.
    Network(String),
    /// The file could not be read here: how (a caller may try again after a hiccup of the
    /// disk, never after a refusal of the file system), and what was said.
    Local {
        kind: std::io::ErrorKind,
        message: String,
    },
}

impl std::fmt::Display for PutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused { status, message } => {
                write!(f, "refused by the node ({status}): {message}")
            }
            Self::Network(message) => write!(f, "{message}"),
            Self::Local { message, .. } => write!(f, "{message}"),
        }
    }
}

impl PutError {
    /// Whether the same request may work another time: a network failure, a body that the node
    /// found damaged (422), a path busy with another upload (409), a node that failed or is
    /// not ready (5xx but 507). A refusal of the request itself (400, 411, 413, 415) or of the
    /// disk (507) is the same every time, and a file that cannot be read here is too.
    pub(crate) fn retryable(&self) -> bool {
        match self {
            Self::Network(_) => true,
            Self::Refused { status, .. } => matches!(status, 408 | 409 | 422 | 429 | 500..=504),
            Self::Local { .. } => false,
        }
    }

    /// Whether the node has no room: no other file will fit either, so the run stops.
    pub(crate) fn is_out_of_space(&self) -> bool {
        matches!(self, Self::Refused { status: 507, .. })
    }
}

/// What the node did with a PUT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Put {
    /// The inbox path the file has now (a name the node found taken is changed).
    pub(crate) path: String,
    /// False when the node already had these bytes under that name (a retry that had landed).
    pub(crate) created: bool,
}

/// A reader that says how many bytes it gave.
struct Counting<R> {
    inner: R,
    advanced: Arc<dyn Fn(u64) + Send + Sync>,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        (self.advanced)(n as u64);
        Ok(n)
    }
}

/// The node's console, to PUT files to.
pub(crate) struct HttpPutter {
    client: reqwest::blocking::Client,
    base: reqwest::Url,
}

impl HttpPutter {
    /// `base` is the console's address, as `http://mdma-909.local/`.
    pub(crate) fn new(client: reqwest::blocking::Client, base: &str) -> Result<Self> {
        let base = reqwest::Url::parse(base).map_err(|e| eyre!("{base}: {e}"))?;
        Ok(Self { client, base })
    }

    /// `<base>/api/inbox/files/<path>`, each part of the path percent-encoded.
    pub(crate) fn url(&self, inbox: &InboxPath) -> reqwest::Url {
        let mut url = self.base.clone();
        if let Ok(mut segments) = url.path_segments_mut() {
            segments
                .pop_if_empty()
                .extend(
                    inbox_utils::UPLOAD_ROUTE
                        .split('/')
                        .filter(|s| !s.is_empty()),
                )
                .extend(inbox.as_str().split('/'));
        }
        url
    }

    /// PUT `file` (whose SHA-256 is `sha256`) as `inbox`. `advanced` is told each count of
    /// bytes read from the file. A file that is not as it was scanned (its size or its
    /// modification time) is not sent: its hash would not be the one the node checks it by.
    pub(crate) fn put(
        &self,
        file: &ScanFile,
        sha256: &CanonicalHash,
        inbox: &InboxPath,
        advanced: Arc<dyn Fn(u64) + Send + Sync>,
    ) -> std::result::Result<Put, PutError> {
        let local = |e: std::io::Error| PutError::Local {
            kind: e.kind(),
            message: format!("{}: {e}", file.path.display()),
        };
        let handle = std::fs::File::open(&file.path).map_err(local)?;
        let meta = handle.metadata().map_err(local)?;
        if !file.is_as_scanned(&meta) {
            // its hash is no longer the one the node checks it by
            return Err(PutError::Local {
                kind: std::io::ErrorKind::InvalidData,
                message: format!("{}: changed since it was scanned", file.path.display()),
            });
        }
        let length = meta.len();
        let body = reqwest::blocking::Body::sized(
            Counting {
                inner: handle,
                advanced,
            },
            length,
        );
        let response = self
            .client
            .put(self.url(inbox))
            .header(inbox_utils::UPLOAD_SHA256_HEADER, sha256.hex())
            .timeout(request_timeout(length))
            .body(body)
            .send()
            .map_err(|e| PutError::Network(error_chain(&e)))?;
        let status = response.status();
        let text = response
            .text()
            .map_err(|e| PutError::Network(error_chain(&e)))?;
        let json: Option<serde_json::Value> = serde_json::from_str(&text).ok();
        let refused = |message: String| PutError::Refused {
            status: status.as_u16(),
            message,
        };
        if !status.is_success() {
            let message = json
                .as_ref()
                .and_then(|j| j["error"].as_str())
                .map(str::to_owned)
                .unwrap_or_else(|| status.to_string());
            return Err(refused(message));
        }
        let path = json
            .as_ref()
            .and_then(|j| j["path"].as_str())
            .ok_or_else(|| refused("the answer names no path".to_string()))?;
        Ok(Put {
            path: path.to_owned(),
            created: status == reqwest::StatusCode::CREATED,
        })
    }
}

// ---------------------------------------------------------------------------------------------
// What is said

/// The speed over the last [`RATE_WINDOW`], from the counts of bytes sent so far.
#[derive(Debug, Default)]
struct RateWindow {
    samples: VecDeque<(Duration, u64)>,
}

impl RateWindow {
    /// `sent` bytes in all, at `now` since the start.
    fn record(&mut self, now: Duration, sent: u64) {
        self.samples.push_back((now, sent));
        while self.samples.len() > 2
            && self
                .samples
                .front()
                .is_some_and(|(at, _)| now.saturating_sub(*at) > RATE_WINDOW)
        {
            self.samples.pop_front();
        }
    }

    /// Bytes a second, or 0 before there is a measure of it.
    fn rate(&self) -> f64 {
        let (Some((from, first)), Some((to, last))) = (self.samples.front(), self.samples.back())
        else {
            return 0.0;
        };
        let seconds = to.saturating_sub(*from).as_secs_f64();
        if seconds <= 0.0 {
            return 0.0;
        }
        last.saturating_sub(*first) as f64 / seconds
    }
}

/// `uploading 3/12  Friday/a.flac  1.2 GB / 45.6 GB  8 MB/s  ~7m12s left`.
pub(crate) fn progress_text(
    number: usize,
    files: usize,
    name: &str,
    done: u64,
    total: u64,
    rate: f64,
) -> String {
    format!(
        "uploading {number}/{files}  {name}  {}",
        bytes_progress_text(done, total, rate)
    )
}

struct State {
    live: LiveLine,
    rate: RateWindow,
    files: usize,
    bytes: u64,
    number: usize,
    name: String,
    /// Bytes of the files that are done, and of the one being sent.
    before: u64,
    current: u64,
}

impl State {
    fn draw(&mut self) {
        let sent = self.before + self.current;
        let now = self.live.elapsed();
        self.rate.record(now, sent);
        let (number, files, bytes, rate) = (self.number, self.files, self.bytes, self.rate.rate());
        let name = &self.name;
        self.live.show(false, |_| {
            progress_text(number, files, name, sent, bytes, rate)
        });
    }
}

/// What the upload says to the person, on stderr (or a sink a test reads).
#[derive(Clone)]
pub(crate) struct Reporter {
    state: Arc<Mutex<State>>,
}

impl Reporter {
    /// A reporter of an upload of `files` files and `bytes` bytes to `sink`; `tty` says whether
    /// a live line is rewritten.
    pub(crate) fn new(sink: Box<dyn Write + Send>, tty: bool, files: usize, bytes: u64) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                live: LiveLine::new(sink, tty, false, LiveKey::new(0, "uploading")),
                rate: RateWindow::default(),
                files,
                bytes,
                number: 0,
                name: String::new(),
                before: 0,
                current: 0,
            })),
        }
    }

    /// A reporter on stderr: a live line when it is a terminal.
    pub(crate) fn stderr(files: usize, bytes: u64) -> Self {
        use std::io::IsTerminal;
        Self::new(
            Box::new(std::io::stderr()),
            std::io::stderr().is_terminal(),
            files,
            bytes,
        )
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn begin(&self, number: usize, name: &str) {
        let mut state = self.lock();
        state.number = number;
        state.name = name.to_owned();
        state.current = 0;
    }

    /// `n` more bytes of the file being sent have gone.
    fn advance(&self, n: u64) {
        let mut state = self.lock();
        state.current += n;
        state.draw();
    }

    /// The file being sent starts again from its first byte.
    fn restart(&self) {
        self.lock().current = 0;
    }

    /// The file being sent, of `size` bytes, is done.
    fn end(&self, size: u64) {
        let mut state = self.lock();
        state.before += size;
        state.current = 0;
    }

    /// A line that stays.
    pub(crate) fn line(&self, text: &str) {
        self.lock().live.line(text);
    }

    /// End the output: the newline a live line still lacks.
    pub(crate) fn finish(&self) {
        self.lock().live.finish();
    }
}

// ---------------------------------------------------------------------------------------------
// Sending

/// A file the plan calls new, with the SHA-256 the node checks it against.
pub(crate) struct ToSend {
    pub(crate) file: ScanFile,
    pub(crate) content: CanonicalHash,
}

/// A file the node took for the background: its name, and the SHA-256 the plan gave it (what
/// the library is asked about when its worker no longer lists the file).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Waiter {
    pub(crate) name: String,
    pub(crate) content: CanonicalHash,
}

/// How the sending went.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Sent {
    pub(crate) wanted: usize,
    pub(crate) uploaded: usize,
    pub(crate) bytes: u64,
    pub(crate) ingested: usize,
    /// Accepted by the node and stored in the background (`Pending`); the outcome is in
    /// `mdma inbox list`.
    pub(crate) ingesting: usize,
    /// The files counted in `ingesting`: what each is, and where the node has it in its
    /// inbox. [`follow_ingests`] takes them.
    pub(crate) waiting: Vec<(Waiter, InboxPath)>,
    pub(crate) not_ingested: usize,
    pub(crate) failed: usize,
    /// Files left unsent because the node ran out of space.
    pub(crate) not_sent: usize,
}

impl Sent {
    /// Whether any file did not make it (an exit status of 1).
    pub(crate) fn any_failed(&self) -> bool {
        self.not_ingested > 0 || self.failed > 0 || self.not_sent > 0
    }

    /// The end of the summary, on stdout.
    pub(crate) fn lines(&self) -> Vec<String> {
        let mut lines = vec![
            format!(
                "{} of {} new files uploaded ({})",
                self.uploaded,
                self.wanted,
                ByteSize::new(self.bytes)
            ),
            format!(
                "{} ingested, {} ingesting (stored by the node in the background), {} not ingested (left in the inbox)",
                self.ingested, self.ingesting, self.not_ingested
            ),
            format!("{} failed to upload", self.failed),
        ];
        if self.not_sent > 0 {
            lines.push(format!(
                "{} not sent (the node is out of space)",
                self.not_sent
            ));
        }
        lines
    }
}

/// Ingest the uploaded file at `path` as an upload: the CLI states its own source (ADR-020:
/// `mdma`/`Upload` and `Source("upload")`), so the console stays a file sink. The one ingest of
/// `mdma upload` and of the stick import.
pub(crate) fn ingest_upload(
    library: &LibraryBackend,
    path: &InboxPath,
) -> std::result::Result<mdma_client::IngestResult, library_ipc_client::ClientError> {
    library.ingest_file_as(
        path,
        &upload_source(),
        vec![MusicValue::Source("upload".to_string())],
    )
}

/// PUT `file` as `inbox`, again from its first byte after a failure that a second try may mend:
/// [`RETRIES`] times, `pause(n)` before the nth.
fn put_with_retries(
    putter: &HttpPutter,
    file: &ToSend,
    inbox: &InboxPath,
    reporter: &Reporter,
    pause: &dyn Fn(u32),
) -> std::result::Result<Put, PutError> {
    let mut retries = 0;
    loop {
        reporter.restart();
        let progress = reporter.clone();
        let result = putter.put(
            &file.file,
            &file.content,
            inbox,
            Arc::new(move |n| progress.advance(n)),
        );
        match result {
            Err(e) if e.retryable() && retries < RETRIES => {
                retries += 1;
                reporter.line(&format!(
                    "retry {retries}/{RETRIES}  {}  ({e})",
                    file.file.name
                ));
                pause(retries);
            }
            other => return other,
        }
    }
}

/// Upload each of `files` and ingest it as soon as it has arrived, saying a line for each on
/// `reporter`. A file that fails does not stop the others.
pub(crate) fn send_all(
    files: &[ToSend],
    putter: &HttpPutter,
    library: &LibraryBackend,
    reporter: &Reporter,
    pause: &dyn Fn(u32),
) -> Sent {
    let mut sent = Sent {
        wanted: files.len(),
        ..Sent::default()
    };
    for (i, file) in files.iter().enumerate() {
        let name = &file.file.name;
        let size = ByteSize::new(file.file.size);
        reporter.begin(i + 1, name);
        let inbox = match InboxPath::new(name) {
            Ok(inbox) => inbox,
            Err(e) => {
                reporter.line(&format!("FAILED    {name}  {e}"));
                sent.failed += 1;
                continue;
            }
        };
        let put = match put_with_retries(putter, file, &inbox, reporter, pause) {
            Ok(put) => put,
            Err(e) => {
                reporter.line(&format!("FAILED    {name}  {e}"));
                sent.failed += 1;
                reporter.end(file.file.size);
                if e.is_out_of_space() {
                    // no other file fits either: say so for each, and stop
                    for rest in &files[i + 1..] {
                        reporter.line(&format!(
                            "NOT SENT  {}  the node is out of space",
                            rest.file.name
                        ));
                        sent.not_sent += 1;
                    }
                    break;
                }
                continue;
            }
        };
        reporter.end(file.file.size);
        sent.uploaded += 1;
        sent.bytes += file.file.size;
        let there = if put.created {
            ""
        } else {
            " (already in the inbox)"
        };
        let at = InboxPath::new(&put.path).map_err(|e| e.to_string());
        let ingested = at
            .clone()
            .and_then(|path| ingest_upload(library, &path).map_err(|e| e.to_string()));
        match ingested {
            Ok(mdma_client::IngestResult::Success { hash, .. }) => {
                let hash = hash
                    .as_ref()
                    .map(|h| format!(" {}", short_hash(h)))
                    .unwrap_or_default();
                reporter.line(&format!(
                    "uploaded  {name}  ({size}){there}  ingested{hash}"
                ));
                sent.ingested += 1;
            }
            Ok(mdma_client::IngestResult::Pending { message }) => {
                reporter.line(&format!(
                    "uploaded  {name}  ({size}){there}  ingesting: {message}"
                ));
                sent.ingesting += 1;
                if let Ok(at) = at {
                    sent.waiting.push((
                        Waiter {
                            name: name.clone(),
                            content: file.content.clone(),
                        },
                        at,
                    ));
                }
            }
            Ok(mdma_client::IngestResult::Failure { message }) | Err(message) => {
                reporter.line(&format!(
                    "uploaded  {name}  ({size}){there}  NOT ingested: {message} (it stays in the inbox)"
                ));
                sent.not_ingested += 1;
            }
        }
    }
    reporter.finish();
    sent
}

/// How many polls in a row may pass without one more file ending before the wait is given
/// up (`pause(1)` between polls is 2 s: about 15 minutes). A long queue of AIFFs ends a
/// file every few minutes, so it keeps being followed; a node that stopped answering does
/// not hold the command for ever.
const STALL_POLLS: u32 = 450;

/// Follow the files the node accepted for ingest in the background (`sent.waiting`) to
/// their ends: poll `conversions` (the worker's status) until each is stored or has failed,
/// say how each ended, and count it (a failed one is a `not_ingested`, so the exit status
/// is 1). The worker lists only its last 100 outcomes, so a file it no longer lists is
/// looked up by the SHA-256 of the plan (`known`: does the library have that file?). It
/// never claims a file was ingested that is not: a file neither listed nor known stays
/// counted as ingesting, and so does the rest when the wait is given up (see
/// [`STALL_POLLS`]); both are said.
pub(crate) fn follow_ingests(
    sent: &mut Sent,
    conversions: &dyn Fn() -> std::result::Result<Vec<library_ipc_client::InboxConversion>, String>,
    known: &dyn Fn(&CanonicalHash) -> std::result::Result<bool, String>,
    reporter: &Reporter,
    pause: &dyn Fn(u32),
) {
    use crate::inbox::{wait_for_conversions, Progress};
    use library_ipc_client::ConversionState;

    let waiting = std::mem::take(&mut sent.waiting);
    if waiting.is_empty() {
        return;
    }
    reporter.line(&format!(
        "waiting for the node to ingest {} file(s) (Ctrl-C stops waiting; the node carries on)",
        waiting.len()
    ));
    let left = wait_for_conversions(
        waiting,
        conversions,
        &|| pause(1),
        Some(STALL_POLLS),
        |Waiter { name, content }, end| match end {
            Progress::Ended(ConversionState::Done {
                hash,
                already_in_library,
                ..
            }) => {
                let known = if *already_in_library {
                    "  (already in the library; the inbox copy was removed)"
                } else {
                    ""
                };
                reporter.line(&format!("ingested  {name}  {}{known}", short_hash(hash)));
                sent.ingesting -= 1;
                sent.ingested += 1;
            }
            Progress::Ended(ConversionState::Failed { message }) => {
                reporter.line(&format!(
                    "NOT ingested  {name}: {message} (it stays in the inbox)"
                ));
                sent.ingesting -= 1;
                sent.not_ingested += 1;
            }
            // No longer listed (an outcome pushed out by newer ones, or a restart): the
            // library knows the file, or it is not confirmed and stays counted as ingesting.
            _ => match known(content) {
                Ok(true) => {
                    reporter.line(&format!(
                        "ingested  {name}  (no longer listed; the library has the file)"
                    ));
                    sent.ingesting -= 1;
                    sent.ingested += 1;
                }
                _ => reporter.line(&format!(
                    "{name}  the node no longer reports it; see `mdma inbox list`"
                )),
            },
        },
    );
    match left.error {
        Some(e) => reporter.line(&format!(
            "could not ask the node how the ingest goes: {e}; see `mdma inbox list`"
        )),
        None if !left.files.is_empty() => reporter.line(&format!(
            "{} file(s) still ingesting; not waiting longer, see `mdma inbox list`",
            left.files.len()
        )),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{FakeServices, Setup};
    use library_ipc_client::{ContentHash, LibraryRequest, LibraryResponse};
    use pretty_assertions::assert_eq;
    use sha2::{Digest, Sha256};
    use std::io::BufRead;
    use std::net::TcpListener;
    use std::path::Path;

    // ---- a fake console -----------------------------------------------------------------

    /// What the fake console got in a PUT.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Request {
        method: String,
        target: String,
        sha256: Option<String>,
        content_length: Option<usize>,
        body: Vec<u8>,
    }

    /// A fake console: each PUT is answered with what `answer` says for it (its number counts
    /// from 0), and kept.
    struct Console {
        base: String,
        requests: Arc<Mutex<Vec<Request>>>,
    }

    impl Console {
        fn start(answer: impl Fn(usize, &Request) -> (u16, String) + Send + 'static) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}/", listener.local_addr().unwrap());
            let requests = Arc::new(Mutex::new(Vec::new()));
            let kept = Arc::clone(&requests);
            std::thread::spawn(move || {
                for (n, stream) in listener.incoming().enumerate() {
                    let Ok(mut stream) = stream else { break };
                    let request = read_request(&mut stream);
                    let (status, body) = answer(n, &request);
                    kept.lock().unwrap().push(request);
                    let reason = if status < 300 { "OK" } else { "Refused" };
                    let reply = format!(
                        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(reply.as_bytes());
                }
            });
            Self { base, requests }
        }

        /// A console that takes every file and says it is at the path it was put to.
        fn accepting() -> Self {
            Self::start(|_, request| {
                let path = request.target.strip_prefix("/api/inbox/files/").unwrap();
                (201, format!(r#"{{"path": "{}"}}"#, percent_decoded(path)))
            })
        }

        fn requests(&self) -> Vec<Request> {
            self.requests.lock().unwrap().clone()
        }

        fn putter(&self) -> HttpPutter {
            HttpPutter::new(reqwest::blocking::Client::new(), &self.base).unwrap()
        }
    }

    fn percent_decoded(s: &str) -> String {
        let mut out = Vec::new();
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
                i += 3;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        String::from_utf8(out).unwrap()
    }

    fn read_request(stream: &mut std::net::TcpStream) -> Request {
        let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut parts = line.split_whitespace();
        let (method, target) = (
            parts.next().unwrap().to_owned(),
            parts.next().unwrap().to_owned(),
        );
        let (mut sha256, mut content_length) = (None, None);
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).unwrap();
            let header = header.trim_end();
            if header.is_empty() {
                break;
            }
            let (name, value) = header.split_once(':').unwrap();
            match name.to_ascii_lowercase().as_str() {
                "x-content-sha256" => sha256 = Some(value.trim().to_owned()),
                "content-length" => content_length = value.trim().parse().ok(),
                _ => {}
            }
        }
        let mut body = vec![0; content_length.unwrap_or(0)];
        reader.read_exact(&mut body).unwrap();
        Request {
            method,
            target,
            sha256,
            content_length,
            body,
        }
    }

    // ---- files, the node's library ---------------------------------------------------------

    fn sha(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    fn to_send(dir: &Path, name: &str, bytes: &[u8]) -> ToSend {
        let path = dir.join(name.replace('/', "_"));
        std::fs::write(&path, bytes).unwrap();
        let meta = std::fs::metadata(&path).unwrap();
        let mtime_ns = meta
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64;
        ToSend {
            file: ScanFile {
                path,
                name: name.to_owned(),
                size: meta.len(),
                mtime_ns: Some(mtime_ns),
                dev: 0,
                ino: 0,
            },
            content: CanonicalHash::from_sha256(Sha256::digest(bytes).into()),
        }
    }

    /// A fake library that answers every `IngestFile` with `answer(path)` and keeps what it was
    /// asked.
    fn library(
        answer: impl Fn(&str) -> library_ipc_client::IngestResult + Send + 'static,
    ) -> (FakeServices, Arc<Mutex<Vec<LibraryRequest>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&asked);
        let node = FakeServices::start(Setup {
            library: Some(Box::new(move |request| {
                kept.lock().unwrap().push(request.clone());
                match request {
                    LibraryRequest::IngestFile { path, .. } => {
                        LibraryResponse::IngestResult(answer(path.as_str()))
                    }
                    other => panic!("unexpected {other:?}"),
                }
            })),
            ..Setup::default()
        });
        (node, asked)
    }

    fn ingested(hash: u8) -> library_ipc_client::IngestResult {
        library_ipc_client::IngestResult::Success {
            hash: Some(ContentHash::from(CanonicalHash::from_sha256([hash; 32]))),
            message: "Ingested".into(),
            warnings: Vec::new(),
        }
    }

    /// A reporter whose output a test reads.
    #[derive(Clone, Default)]
    struct Said(Arc<Mutex<Vec<u8>>>);

    impl Write for Said {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Said {
        fn lines(&self) -> Vec<String> {
            String::from_utf8(self.0.lock().unwrap().clone())
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect()
        }
    }

    fn reporter(files: &[ToSend]) -> (Reporter, Said) {
        let said = Said::default();
        let bytes = files.iter().map(|f| f.file.size).sum();
        (
            Reporter::new(Box::new(said.clone()), false, files.len(), bytes),
            said,
        )
    }

    fn no_pause(_: u32) {}

    // ---- tests ----------------------------------------------------------------------------

    #[test]
    fn a_file_is_put_with_its_hash_and_length_to_its_path_and_then_ingested() {
        let dir = tempfile::tempdir().unwrap();
        let console = Console::accepting();
        let files = vec![to_send(dir.path(), "Friday/a b.flac", b"fLaC one")];
        let (node, asked) = library(|_| ingested(1));
        let (reporter, said) = reporter(&files);

        let sent = send_all(
            &files,
            &console.putter(),
            &node.library,
            &reporter,
            &no_pause,
        );

        let requests = console.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "PUT");
        // (each part of the path is encoded, the slashes stay)
        assert_eq!(requests[0].target, "/api/inbox/files/Friday/a%20b.flac");
        // (the SHA-256 of the raw bytes, as the node computes it)
        assert_eq!(requests[0].sha256, Some(sha(&requests[0].body)));
        assert_eq!(requests[0].sha256, Some(sha(b"fLaC one")));
        assert_eq!(requests[0].content_length, Some(8));
        assert_eq!(requests[0].body, b"fLaC one");

        // ingested at the path the console named, as the CLI's own source (ADR-020)
        match &asked.lock().unwrap()[..] {
            [LibraryRequest::IngestFile {
                path,
                writer: Some(writer),
                facts,
                ..
            }] => {
                assert_eq!(path.as_str(), "Friday/a b.flac");
                assert_eq!(*writer, upload_source());
                assert_eq!(facts.len(), 1);
                let said = format!("{facts:?}");
                assert!(said.contains("Source") && said.contains("upload"), "{said}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            sent,
            Sent {
                wanted: 1,
                uploaded: 1,
                bytes: 8,
                ingested: 1,
                ..Sent::default()
            }
        );
        assert!(!sent.any_failed());
        let lines = said.lines();
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(
            lines[0].starts_with("uploaded  Friday/a b.flac  (8 bytes)  ingested 0101"),
            "{lines:?}"
        );
    }

    /// The node holds the body to the hash it is sent (the browser sends none): the CLI always
    /// sends it, so a body changed on the way is a refusal and not a file in the inbox.
    #[test]
    fn every_put_carries_the_sha256_of_its_body() {
        let dir = tempfile::tempdir().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let put_seen = Arc::clone(&seen);
        let console = Console::start(move |_, request| {
            put_seen
                .lock()
                .unwrap()
                .push((request.sha256.clone(), request.body.clone()));
            let path = request.target.strip_prefix("/api/inbox/files/").unwrap();
            (201, format!(r#"{{"path": "{path}"}}"#))
        });
        let files = vec![
            to_send(dir.path(), "F/one.flac", b"fLaC 1"),
            to_send(dir.path(), "F/two.mp3", b"ID3 2"),
            to_send(dir.path(), "F/three.flac", b"fLaC 33"),
        ];
        let (node, _) = library(|_| ingested(1));
        let (reporter, _) = reporter(&files);

        send_all(
            &files,
            &console.putter(),
            &node.library,
            &reporter,
            &no_pause,
        );

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        for (header, body) in seen.iter() {
            assert_eq!(
                *header,
                Some(sha(body)),
                "{}",
                String::from_utf8_lossy(body)
            );
        }
    }

    #[test]
    fn files_go_in_order_and_each_is_ingested_as_it_lands() {
        let dir = tempfile::tempdir().unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let put_log = Arc::clone(&log);
        let console = Console::start(move |_, request| {
            put_log
                .lock()
                .unwrap()
                .push(format!("put {}", request.target));
            let path = request.target.strip_prefix("/api/inbox/files/").unwrap();
            (201, format!(r#"{{"path": "{path}"}}"#))
        });
        let files = vec![
            to_send(dir.path(), "F/one.flac", b"fLaC 1"),
            to_send(dir.path(), "F/two.mp3", b"ID3 2"),
        ];
        let ingest_log = Arc::clone(&log);
        let (node, _) = library(move |path| {
            ingest_log.lock().unwrap().push(format!("ingest {path}"));
            ingested(1)
        });
        let (reporter, _) = reporter(&files);

        send_all(
            &files,
            &console.putter(),
            &node.library,
            &reporter,
            &no_pause,
        );

        assert_eq!(
            *log.lock().unwrap(),
            vec![
                "put /api/inbox/files/F/one.flac",
                "ingest F/one.flac",
                "put /api/inbox/files/F/two.mp3",
                "ingest F/two.mp3",
            ]
        );
    }

    #[test]
    fn a_transient_failure_is_tried_again_from_the_first_byte() {
        let dir = tempfile::tempdir().unwrap();
        let console = Console::start(|n, request| match n {
            0 => (503, r#"{"error": "busy"}"#.to_string()),
            1 => (
                422,
                r#"{"error": "the body does not have the SHA-256 it was sent with"}"#.to_string(),
            ),
            _ => {
                let path = request.target.strip_prefix("/api/inbox/files/").unwrap();
                (201, format!(r#"{{"path": "{path}"}}"#))
            }
        });
        let files = vec![to_send(dir.path(), "F/a.flac", b"fLaC data")];
        let (node, asked) = library(|_| ingested(1));
        let (reporter, said) = reporter(&files);
        let pauses = Mutex::new(Vec::new());

        let sent = send_all(&files, &console.putter(), &node.library, &reporter, &|n| {
            pauses.lock().unwrap().push(n)
        });

        let requests = console.requests();
        assert_eq!(requests.len(), 3);
        for request in &requests {
            assert_eq!(request.body, b"fLaC data", "every try sends the whole file");
        }
        assert_eq!(*pauses.lock().unwrap(), vec![1, 2]);
        assert_eq!((sent.uploaded, sent.ingested, sent.failed), (1, 1, 0));
        // ingested once, after the transfer that worked
        assert_eq!(asked.lock().unwrap().len(), 1);
        let lines = said.lines();
        assert_eq!(
            lines[0],
            "retry 1/2  F/a.flac  (refused by the node (503): busy)"
        );
        assert!(lines[1].starts_with("retry 2/2  F/a.flac  (refused by the node (422)"));
        assert!(lines[2].starts_with("uploaded  F/a.flac"));
    }

    #[test]
    fn a_file_that_keeps_failing_is_reported_after_its_retries_and_the_others_go_on() {
        let dir = tempfile::tempdir().unwrap();
        let console = Console::start(|_, request| {
            if request.target.ends_with("bad.flac") {
                (422, r#"{"error": "hash"}"#.to_string())
            } else {
                let path = request.target.strip_prefix("/api/inbox/files/").unwrap();
                (201, format!(r#"{{"path": "{path}"}}"#))
            }
        });
        let files = vec![
            to_send(dir.path(), "F/bad.flac", b"fLaC bad"),
            to_send(dir.path(), "F/good.flac", b"fLaC good"),
        ];
        let (node, asked) = library(|_| ingested(1));
        let (reporter, said) = reporter(&files);

        let sent = send_all(
            &files,
            &console.putter(),
            &node.library,
            &reporter,
            &no_pause,
        );

        // one try and two retries of the bad one, then the good one
        assert_eq!(console.requests().len(), 4);
        assert_eq!((sent.uploaded, sent.failed, sent.ingested), (1, 1, 1));
        assert!(sent.any_failed());
        assert_eq!(
            asked.lock().unwrap().len(),
            1,
            "a failed file is never ingested"
        );
        assert!(
            said.lines()
                .contains(&"FAILED    F/bad.flac  refused by the node (422): hash".to_string()),
            "{:?}",
            said.lines()
        );
    }

    #[test]
    fn a_refusal_of_the_request_is_not_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        for status in [400, 411, 413, 415, 507] {
            let console = Console::start(move |_, _| (status, r#"{"error": "no"}"#.to_string()));
            let files = vec![to_send(dir.path(), "F/a.flac", b"fLaC")];
            let (node, _) = library(|_| ingested(1));
            let (reporter, _) = reporter(&files);
            let sent = send_all(
                &files,
                &console.putter(),
                &node.library,
                &reporter,
                &no_pause,
            );
            assert_eq!(console.requests().len(), 1, "{status}");
            assert_eq!(sent.failed, 1, "{status}");
        }
    }

    #[test]
    fn a_node_that_cannot_be_reached_fails_the_file_after_its_retries() {
        let dir = tempfile::tempdir().unwrap();
        // port 1 (tcpmux): reserved, nothing of ours ever listens on it, so the connection is
        // refused at once
        let putter =
            HttpPutter::new(reqwest::blocking::Client::new(), "http://127.0.0.1:1/").unwrap();
        let files = vec![to_send(dir.path(), "F/a.flac", b"fLaC")];
        let (node, asked) = library(|_| ingested(1));
        let (reporter, said) = reporter(&files);
        let sent = send_all(&files, &putter, &node.library, &reporter, &no_pause);
        assert_eq!((sent.uploaded, sent.failed), (0, 1));
        assert!(asked.lock().unwrap().is_empty());
        assert_eq!(said.lines().len(), 3, "two retries and the failure");
    }

    #[test]
    fn an_ingest_that_fails_or_queues_is_counted_apart_and_does_not_stop_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let console = Console::accepting();
        let files = vec![
            to_send(dir.path(), "F/a.flac", b"fLaC a"),
            to_send(dir.path(), "F/b.aiff", b"FORM b"),
            to_send(dir.path(), "F/c.flac", b"fLaC c"),
        ];
        let (node, asked) = library(|path| match path {
            "F/a.flac" => library_ipc_client::IngestResult::Failure {
                message: "not audio".into(),
            },
            "F/b.aiff" => library_ipc_client::IngestResult::Pending {
                message: "queued".into(),
            },
            _ => ingested(3),
        });
        let (reporter, said) = reporter(&files);

        let sent = send_all(
            &files,
            &console.putter(),
            &node.library,
            &reporter,
            &no_pause,
        );

        assert_eq!(asked.lock().unwrap().len(), 3);
        assert_eq!(
            sent,
            Sent {
                wanted: 3,
                uploaded: 3,
                bytes: 18,
                ingested: 1,
                ingesting: 1,
                waiting: vec![(
                    Waiter {
                        name: "F/b.aiff".to_string(),
                        content: CanonicalHash::from_sha256(Sha256::digest(b"FORM b").into()),
                    },
                    InboxPath::new("F/b.aiff").unwrap()
                )],
                not_ingested: 1,
                ..Sent::default()
            }
        );
        assert!(sent.any_failed());
        let lines = said.lines();
        assert_eq!(
            lines[0],
            "uploaded  F/a.flac  (6 bytes)  NOT ingested: not audio (it stays in the inbox)"
        );
        assert_eq!(lines[1], "uploaded  F/b.aiff  (6 bytes)  ingesting: queued");
        assert_eq!(
            sent.lines(),
            vec![
                "3 of 3 new files uploaded (18 bytes)".to_string(),
                "1 ingested, 1 ingesting (stored by the node in the background), 1 not ingested (left in the inbox)".to_string(),
                "0 failed to upload".to_string(),
            ]
        );
    }

    // ---- following the ingests the node took for the background ------------------------------

    fn held(
        name: &str,
        state: library_ipc_client::ConversionState,
    ) -> library_ipc_client::InboxConversion {
        library_ipc_client::InboxConversion {
            path: InboxPath::new(name).unwrap(),
            state,
        }
    }

    fn done(already_in_library: bool) -> library_ipc_client::ConversionState {
        library_ipc_client::ConversionState::Done {
            hash: ContentHash::from(CanonicalHash::from_sha256([7; 32])),
            warnings: Vec::new(),
            already_in_library,
        }
    }

    fn waiting_sent(names: &[&str]) -> Sent {
        Sent {
            ingesting: names.len(),
            waiting: names
                .iter()
                .map(|n| {
                    (
                        Waiter {
                            name: n.to_string(),
                            content: CanonicalHash::from_sha256(
                                Sha256::digest(n.as_bytes()).into(),
                            ),
                        },
                        InboxPath::new(n).unwrap(),
                    )
                })
                .collect(),
            ..Sent::default()
        }
    }

    #[test]
    fn a_file_the_node_fails_to_ingest_after_accepting_it_is_reported_and_fails_the_upload() {
        use library_ipc_client::ConversionState::{Converting, Failed};
        let mut sent = waiting_sent(&["a.flac", "b.flac", "c.flac"]);
        let polls = Mutex::new(VecDeque::from(vec![
            vec![
                held("a.flac", Converting),
                held("b.flac", Converting),
                held("c.flac", Converting),
            ],
            vec![
                held("a.flac", done(false)),
                held(
                    "b.flac",
                    Failed {
                        message: "not audio".into(),
                    },
                ),
                held("c.flac", Converting),
            ],
            vec![
                held("a.flac", done(false)),
                held("c.flac", done(true)),
                held(
                    "b.flac",
                    Failed {
                        message: "not audio".into(),
                    },
                ),
            ],
        ]));
        let (reporter, said) = reporter(&[]);

        follow_ingests(
            &mut sent,
            &|| Ok(polls.lock().unwrap().pop_front().unwrap()),
            &|_| Ok(false),
            &reporter,
            &no_pause,
        );

        assert_eq!(
            (sent.ingested, sent.ingesting, sent.not_ingested),
            (2, 0, 1)
        );
        assert!(sent.any_failed());
        let lines = said.lines();
        let hash = ContentHash::from(CanonicalHash::from_sha256([7; 32]));
        let short = short_hash(&hash).to_string();
        assert!(lines[0].starts_with("waiting for the node to ingest 3 file(s)"));
        assert_eq!(
            lines[1..],
            [
                format!("ingested  a.flac  {short}"),
                "NOT ingested  b.flac: not audio (it stays in the inbox)".to_string(),
                format!(
                    "ingested  c.flac  {short}  (already in the library; the inbox copy was removed)"
                ),
            ]
        );
    }

    #[test]
    fn following_gives_up_on_a_node_that_ends_nothing_and_does_not_call_that_a_failure() {
        use library_ipc_client::ConversionState::Converting;
        let mut sent = waiting_sent(&["a.aiff"]);
        let polls = std::cell::Cell::new(0u32);
        let (reporter, said) = reporter(&[]);

        follow_ingests(
            &mut sent,
            &|| {
                polls.set(polls.get() + 1);
                Ok(vec![held("a.aiff", Converting)])
            },
            &|_| Ok(false),
            &reporter,
            &no_pause,
        );

        assert_eq!(polls.get(), STALL_POLLS + 1);
        assert_eq!(
            (sent.ingested, sent.ingesting, sent.not_ingested),
            (0, 1, 0)
        );
        assert!(!sent.any_failed());
        assert!(said.lines().last().unwrap().contains("still ingesting"));
    }

    #[test]
    fn a_status_that_cannot_be_read_is_said_and_confirms_nothing() {
        let mut sent = waiting_sent(&["a.flac"]);
        let (reporter, said) = reporter(&[]);
        let asks = std::cell::Cell::new(0u32);
        follow_ingests(
            &mut sent,
            &|| {
                asks.set(asks.get() + 1);
                Err("no answer".into())
            },
            &|_| Ok(false),
            &reporter,
            &no_pause,
        );
        assert_eq!((sent.ingested, sent.ingesting), (0, 1));
        assert_eq!(asks.get(), 3, "one failed poll is not the end");
        assert!(said.lines().last().unwrap().contains("no answer"));
    }

    #[test]
    fn a_failed_poll_in_between_does_not_stop_the_following() {
        let mut sent = waiting_sent(&["a.flac"]);
        let (reporter, _said) = reporter(&[]);
        let polls = Mutex::new(VecDeque::from(vec![
            Err("busy".to_string()),
            Ok(vec![held("a.flac", done(false))]),
        ]));
        follow_ingests(
            &mut sent,
            &|| polls.lock().unwrap().pop_front().unwrap(),
            &|_| Ok(false),
            &reporter,
            &no_pause,
        );
        assert_eq!((sent.ingested, sent.ingesting), (1, 0));
    }

    /// The worker lists only its last 100 outcomes: a file it no longer lists is ingested
    /// when the library knows its hash, and unconfirmed (never a failure) when it does not.
    #[test]
    fn a_file_the_worker_no_longer_lists_is_ingested_when_the_library_knows_it() {
        let mut sent = waiting_sent(&["a.flac", "b.flac"]);
        let known_hash = sent.waiting[0].0.content.clone();
        let (reporter, said) = reporter(&[]);

        follow_ingests(
            &mut sent,
            &|| Ok(Vec::new()),
            &|content| Ok(*content == known_hash),
            &reporter,
            &no_pause,
        );

        assert_eq!(
            (sent.ingested, sent.ingesting, sent.not_ingested),
            (1, 1, 0)
        );
        assert!(!sent.any_failed());
        let lines = said.lines();
        assert_eq!(
            lines[1],
            "ingested  a.flac  (no longer listed; the library has the file)"
        );
        assert!(lines[2].starts_with("b.flac  the node no longer reports it"));
    }

    #[test]
    fn a_name_the_node_found_taken_is_ingested_under_the_name_it_got() {
        let dir = tempfile::tempdir().unwrap();
        let console = Console::start(|_, _| (201, r#"{"path": "F/a_1.flac"}"#.to_string()));
        let files = vec![to_send(dir.path(), "F/a.flac", b"fLaC a")];
        let (node, asked) = library(|_| ingested(1));
        let (reporter, said) = reporter(&files);
        send_all(
            &files,
            &console.putter(),
            &node.library,
            &reporter,
            &no_pause,
        );
        match &asked.lock().unwrap()[..] {
            [LibraryRequest::IngestFile { path, .. }] => assert_eq!(path.as_str(), "F/a_1.flac"),
            other => panic!("{other:?}"),
        }
        assert!(!said.lines()[0].contains("(already in the inbox)"));
    }

    #[test]
    fn a_200_is_the_same_bytes_already_in_the_inbox_and_is_ingested_all_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let console = Console::start(|_, _| (200, r#"{"path": "F/a.flac"}"#.to_string()));
        let files = vec![to_send(dir.path(), "F/a.flac", b"fLaC a")];
        let (node, asked) = library(|_| ingested(1));
        let (reporter, said) = reporter(&files);
        let sent = send_all(
            &files,
            &console.putter(),
            &node.library,
            &reporter,
            &no_pause,
        );
        assert_eq!((sent.uploaded, sent.ingested), (1, 1));
        assert_eq!(asked.lock().unwrap().len(), 1);
        assert!(said.lines()[0].contains("(already in the inbox)"));
    }

    #[test]
    fn a_node_out_of_space_stops_the_run_and_the_rest_is_not_sent() {
        let dir = tempfile::tempdir().unwrap();
        let console =
            Console::start(|_, _| (507, r#"{"error": "not enough free space"}"#.to_string()));
        let files = vec![
            to_send(dir.path(), "F/a.flac", b"fLaC a"),
            to_send(dir.path(), "F/b.flac", b"fLaC b"),
            to_send(dir.path(), "F/c.flac", b"fLaC c"),
        ];
        let (node, asked) = library(|_| ingested(1));
        let (reporter, said) = reporter(&files);
        let sent = send_all(
            &files,
            &console.putter(),
            &node.library,
            &reporter,
            &no_pause,
        );
        // one try, no retry, and no other file is tried
        assert_eq!(console.requests().len(), 1);
        assert!(asked.lock().unwrap().is_empty());
        assert_eq!((sent.failed, sent.not_sent), (1, 2));
        assert!(sent.any_failed());
        assert_eq!(
            sent.lines().last().unwrap(),
            "2 not sent (the node is out of space)"
        );
        assert_eq!(
            said.lines()[1..],
            [
                "NOT SENT  F/b.flac  the node is out of space",
                "NOT SENT  F/c.flac  the node is out of space"
            ]
        );
    }

    #[test]
    fn a_file_modified_since_the_scan_is_not_sent_even_at_the_same_size() {
        let dir = tempfile::tempdir().unwrap();
        let console = Console::accepting();
        let mut file = to_send(dir.path(), "F/a.flac", b"fLaC a");
        file.file.mtime_ns = file.file.mtime_ns.map(|t| t + 1);
        let files = vec![file];
        let (node, _) = library(|_| ingested(1));
        let (reporter, said) = reporter(&files);
        send_all(
            &files,
            &console.putter(),
            &node.library,
            &reporter,
            &no_pause,
        );
        assert!(console.requests().is_empty());
        assert!(said.lines()[0].contains("changed since it was scanned"));
    }

    #[test]
    fn a_request_may_take_what_its_file_needs_at_the_slowest_speed_and_two_minutes_more() {
        assert_eq!(request_timeout(0), Duration::from_secs(120));
        assert_eq!(request_timeout(5_000_000), Duration::from_secs(100 + 120));
        assert_eq!(request_timeout(49_999), Duration::from_secs(120));
    }

    #[test]
    fn a_file_that_changed_since_the_scan_is_not_sent() {
        let dir = tempfile::tempdir().unwrap();
        let console = Console::accepting();
        let mut file = to_send(dir.path(), "F/a.flac", b"fLaC a");
        file.file.size += 1;
        let files = vec![file];
        let (node, _) = library(|_| ingested(1));
        let (reporter, said) = reporter(&files);
        let sent = send_all(
            &files,
            &console.putter(),
            &node.library,
            &reporter,
            &no_pause,
        );
        assert!(console.requests().is_empty());
        assert_eq!(sent.failed, 1);
        assert!(said.lines()[0].contains("changed since it was scanned"));
    }

    #[test]
    fn the_url_encodes_each_part_of_the_path() {
        let putter =
            HttpPutter::new(reqwest::blocking::Client::new(), "http://mdma-909.local/").unwrap();
        let url = putter.url(&InboxPath::new("Björk/100% #1 ?.flac").unwrap());
        assert_eq!(
            url.as_str(),
            "http://mdma-909.local/api/inbox/files/Bj%C3%B6rk/100%25%20%231%20%3F.flac"
        );
    }

    #[test]
    fn the_retry_rule_follows_the_adr() {
        let refused = |status| PutError::Refused {
            status,
            message: String::new(),
        };
        for status in [408, 409, 422, 429, 500, 502, 503, 504] {
            assert!(refused(status).retryable(), "{status}");
        }
        for status in [400, 411, 413, 415, 507] {
            assert!(!refused(status).retryable(), "{status}");
        }
        assert!(PutError::Network("reset".into()).retryable());
        assert!(!PutError::Local {
            kind: std::io::ErrorKind::NotFound,
            message: "gone".into()
        }
        .retryable());
    }

    // ---- the whole command ----------------------------------------------------------------

    #[test]
    fn only_the_new_files_are_put_and_the_summary_says_what_else_was_found() {
        use library_ipc_client::{FileMatch, MatchTier, TrackState};
        use library_scan::test_support::write;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Friday");
        for (name, bytes) in [
            ("a-new.flac", &b"fLaC new one"[..]),
            ("b-there.flac", b"fLaC there one"),
            ("c-retagged.mp3", b"ID3 retagged one"),
            ("d-deleted.wav", b"RIFF deleted one"),
            ("e-twin.flac", b"fLaC new one"),
            (".hidden.flac", b"fLaC hidden"),
        ] {
            write(&root.join(name), bytes);
        }
        let known = |by: MatchTier, state| FileMatch::Known {
            entity: ContentHash::from(CanonicalHash::from_sha256([7; 32])),
            by: by.into(),
            state,
            others: 0,
        };
        let asks = std::sync::atomic::AtomicUsize::new(0);
        let ingested_paths = Arc::new(Mutex::new(Vec::new()));
        let kept = Arc::clone(&ingested_paths);
        let node = FakeServices::start(Setup {
            library: Some(Box::new(move |request| match request {
                LibraryRequest::KnownFiles { files } => {
                    let first = asks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
                    LibraryResponse::KnownFilesResult(if first {
                        vec![FileMatch::New]
                    } else {
                        assert_eq!(files.len(), 4, "the twin is asked about once");
                        vec![
                            FileMatch::New,
                            known(MatchTier::Content, TrackState::Live),
                            known(MatchTier::Audio, TrackState::Live),
                            known(MatchTier::Content, TrackState::Deleted),
                        ]
                    })
                }
                LibraryRequest::IngestFile { path, .. } => {
                    kept.lock().unwrap().push(path.to_string());
                    LibraryResponse::IngestResult(ingested(1))
                }
                other => panic!("unexpected {other:?}"),
            })),
            ..Setup::default()
        });
        let console = Console::accepting();
        let said = Said::default();
        let mut out = Vec::new();

        let failed = crate::upload_plan::upload_on(
            &node.library,
            &console.putter(),
            &root,
            crate::transfer::UploadInput::Folder,
            None,
            None,
            &mut out,
            &|files, bytes| Reporter::new(Box::new(said.clone()), false, files, bytes),
            &no_pause,
        )
        .unwrap();

        assert!(!failed);
        // exactly the new file went: not what the node has, not the retagged, deleted or twin
        let requests = console.requests();
        assert_eq!(requests.len(), 1, "{requests:?}");
        assert_eq!(requests[0].target, "/api/inbox/files/Friday/a-new.flac");
        assert_eq!(requests[0].body, b"fLaC new one");
        assert_eq!(requests[0].sha256, Some(sha(b"fLaC new one")));
        assert_eq!(*ingested_paths.lock().unwrap(), vec!["Friday/a-new.flac"]);

        let out: Vec<String> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            out,
            vec![
                "1 new (12 bytes)".to_string(),
                "1 already there (1 by content, 0 converted from this original)".to_string(),
                "1 retagged (the audio is there under other tags; tags will be compared and sent as facts in a later version)".to_string(),
                "1 deleted on the node (skipped; `mdma library track restore` brings one back)".to_string(),
                "1 the same file as an earlier one here (counted once; see --list)".to_string(),
                "0 unreadable or unsupported (skipped)".to_string(),
                "1 of 1 new files uploaded (12 bytes)".to_string(),
                "1 ingested, 0 ingesting (stored by the node in the background), 0 not ingested (left in the inbox)".to_string(),
                "0 failed to upload".to_string(),
            ]
        );
        assert_eq!(said.lines().len(), 1, "one result line a file");
    }

    #[test]
    fn a_file_that_cannot_be_read_is_a_failure_though_the_rest_goes() {
        use library_ipc_client::FileMatch;
        use library_scan::test_support::write;
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Friday");
        write(&root.join("a-good.flac"), b"fLaC good");
        let bad = root.join("b-bad.flac");
        write(&bad, b"fLaC bad");
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&bad).is_ok() {
            // (root reads anything: nothing to see here)
            return;
        }
        let node = FakeServices::start(Setup {
            library: Some(Box::new(|request| match request {
                LibraryRequest::KnownFiles { files } => {
                    LibraryResponse::KnownFilesResult(vec![FileMatch::New; files.len()])
                }
                LibraryRequest::IngestFile { .. } => LibraryResponse::IngestResult(ingested(1)),
                other => panic!("unexpected {other:?}"),
            })),
            ..Setup::default()
        });
        let console = Console::accepting();
        let mut out = Vec::new();
        let failed = crate::upload_plan::upload_on(
            &node.library,
            &console.putter(),
            &root,
            crate::transfer::UploadInput::Folder,
            None,
            None,
            &mut out,
            &|files, bytes| Reporter::new(Box::new(Said::default()), false, files, bytes),
            &no_pause,
        )
        .unwrap();
        assert!(failed, "an unreadable file is a failure");
        assert_eq!(console.requests().len(), 1);
    }

    #[test]
    fn nothing_new_sends_nothing_and_says_so() {
        use library_ipc_client::{FileMatch, MatchTier, TrackState};
        use library_scan::test_support::write;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Friday");
        write(&root.join("a.flac"), b"fLaC a");
        let asks = std::sync::atomic::AtomicUsize::new(0);
        let node = FakeServices::start(Setup {
            library: Some(Box::new(move |request| match request {
                LibraryRequest::KnownFiles { .. } => {
                    let first = asks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
                    LibraryResponse::KnownFilesResult(vec![if first {
                        FileMatch::New
                    } else {
                        FileMatch::Known {
                            entity: ContentHash::from(CanonicalHash::from_sha256([7; 32])),
                            by: MatchTier::Content.into(),
                            state: TrackState::Live,
                            others: 0,
                        }
                    }])
                }
                other => panic!("unexpected {other:?}"),
            })),
            ..Setup::default()
        });
        let console = Console::accepting();
        let mut out = Vec::new();
        let failed = crate::upload_plan::upload_on(
            &node.library,
            &console.putter(),
            &root,
            crate::transfer::UploadInput::Folder,
            None,
            None,
            &mut out,
            &|files, bytes| Reporter::new(Box::new(Said::default()), false, files, bytes),
            &no_pause,
        )
        .unwrap();
        assert!(!failed);
        assert!(console.requests().is_empty());
        assert!(String::from_utf8(out)
            .unwrap()
            .ends_with("Nothing new to upload.\n"));
    }

    // ---- the words ----------------------------------------------------------------------

    #[test]
    fn the_speed_is_the_average_of_the_last_ten_seconds() {
        let mut window = RateWindow::default();
        assert_eq!(window.rate(), 0.0);
        window.record(Duration::from_secs(0), 0);
        assert_eq!(window.rate(), 0.0, "one sample is no measure");
        window.record(Duration::from_secs(2), 20_000_000);
        assert_eq!(window.rate(), 10_000_000.0);
        // a slow stretch: what happened more than 10 s ago no longer counts
        window.record(Duration::from_secs(12), 30_000_000);
        window.record(Duration::from_secs(22), 40_000_000);
        assert_eq!(window.rate(), 1_000_000.0);
    }

    #[test]
    fn progress_says_which_file_how_far_how_fast_and_how_long_is_left() {
        assert_eq!(
            progress_text(
                3,
                12,
                "Friday/a.flac",
                1_200_000_000,
                45_600_000_000,
                100_000_000.0
            ),
            "uploading 3/12  Friday/a.flac  1.2 GB / 45.6 GB  100 MB/s  ~7m24s left"
        );
        assert_eq!(
            progress_text(1, 1, "a.flac", 0, 3_000_000, 0.0),
            "uploading 1/1  a.flac  0 bytes / 3 MB"
        );
    }

    #[test]
    fn on_a_terminal_the_progress_is_a_live_line_and_the_results_stay() {
        let said = Said::default();
        let reporter = Reporter::new(Box::new(said.clone()), true, 1, 100);
        reporter.begin(1, "a.flac");
        reporter.advance(50);
        reporter.line("uploaded  a.flac");
        reporter.finish();
        let text = String::from_utf8(said.0.lock().unwrap().clone()).unwrap();
        assert!(
            text.starts_with("\r\x1b[Kuploading 1/1  a.flac  50 bytes / 100 bytes"),
            "{text:?}"
        );
        assert!(text.ends_with("\nuploaded  a.flac\n"), "{text:?}");
    }
}
