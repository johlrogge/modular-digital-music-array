//! Test helpers shared by several modules' tests.

use crate::ctx::{Ctx, FactsFlag, Globals, LibrarySocket, NodeFlag, PlaybackSocket, SourcesDir};
use bpaf::Parser as _;
use hicli::Stop;
use library_ipc_client::{
    ContentHash, DedupScanReport, IdentityBackfillProgress, IdentityBackfillScope,
    IdentityBackfillStart, IdentityBackfillStatus, TrackInfo,
};
use source_protocol::{
    Capability, SourceDescription, SourceName, SourceRequest, SourceResponse, DESCRIBE_PROTO,
};

/// Parse `args` (without the program name) as an `mdma` command line.
pub(crate) fn parse_cli(args: &[&str]) -> Result<(Globals, hicli::Invocation<Ctx>), Stop> {
    crate::app().parse(args.iter().copied())
}

/// Parse `args` (without the program name), keeping only the command.
pub(crate) fn parse(args: &[&str]) -> Result<hicli::Invocation<Ctx>, Stop> {
    parse_cli(args).map(|(_, invocation)| invocation)
}

/// Parse `args`, which must be a valid command line; the path of the command it reaches.
pub(crate) fn parses(args: &[&str]) -> Vec<&'static str> {
    match parse(args) {
        Ok(invocation) => invocation.path().to_vec(),
        Err(e) => panic!("{args:?} should parse: {e:?}"),
    }
}

/// Parse `args`, which must be rejected as a usage error (exit code 2); the message.
pub(crate) fn usage_error(args: &[&str]) -> String {
    match parse(args) {
        Ok(invocation) => panic!("{args:?} should be rejected, got {:?}", invocation.path()),
        Err(failure) => {
            assert_eq!(failure.exit_code(), 2, "{args:?}");
            flat(&failure.unwrap_stderr())
        }
    }
}

/// Parse `args`, which must ask for help (exit code 0); the help text.
pub(crate) fn help(args: &[&str]) -> String {
    match parse(args) {
        Ok(invocation) => panic!("{args:?} should show help, got {:?}", invocation.path()),
        Err(failure) => {
            assert_eq!(failure.exit_code(), 0, "{args:?}");
            failure.unwrap_stdout()
        }
    }
}

/// Run the [`hicli::Arg`] parser of `T` over `args`; an error is bpaf's message
/// (which wraps long lines, so its whitespace is collapsed to single spaces).
pub(crate) fn run_arg<T: hicli::Arg>(args: &[&str]) -> Result<T, String> {
    <T as hicli::Arg>::parser()
        .to_options()
        .run_inner(args)
        .map_err(|failure| flat(&failure.unwrap_stderr()))
}

// Any test that starts a process, or takes a sync flock, must hold `spawn_lock` (#107: a
// forked child inherits the flock until its exec). Tests never set environment variables;
// a test that needs one runs the real binary and sets it on the child `Command`.
pub(crate) use client_facts::test_support::spawn_lock;

/// Global options with nothing given: everything at its default. Build others with
/// `Globals { socket: .., ..no_globals() }`.
pub(crate) fn no_globals() -> Globals {
    Globals {
        facts: FactsFlag(None),
        node: NodeFlag(None),
        socket: LibrarySocket(None),
        playback_socket: PlaybackSocket(None),
        sources_dir: SourcesDir(None),
    }
}

/// A context for the local services (IPC), with no node to resolve. Its sockets
/// and sources directory do not exist, so no test can reach a real local service.
/// It reads facts from the node (which is not there), never from the replica of
/// whoever runs the tests.
pub(crate) fn local_ctx() -> Ctx {
    let nowhere = "/nonexistent/mdma-test";
    Ctx::with_target(
        Globals {
            facts: FactsFlag::given(Some(client_facts::FactsChoice::Node)),
            socket: LibrarySocket(Some(format!("ipc://{nowhere}/library.sock"))),
            playback_socket: PlaybackSocket(Some(format!("ipc://{nowhere}/playback.sock"))),
            sources_dir: SourcesDir(Some(std::path::PathBuf::from(format!("{nowhere}/sources")))),
            ..no_globals()
        },
        node_discovery::Target::LocalIpc,
    )
}

pub(crate) use mdma_client::test_support::{dead_node, serve, track};

/// The text hicli would print (after its `Error: ` prefix) for a failed command result.
pub(crate) fn failure_text<T>(r: color_eyre::Result<T>) -> String {
    hicli::Failure::from(r.err().expect("an error"))
        .message()
        .to_owned()
}

/// `message` with its whitespace collapsed to single spaces.
fn flat(message: &str) -> String {
    message.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Strip ANSI escape codes from a string.
pub(crate) fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if let Some(next) = chars.next() {
                if next == '[' {
                    for seq_char in chars.by_ref() {
                        if seq_char.is_ascii_alphabetic() || seq_char == '~' {
                            break;
                        }
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Fake library and playback services over inproc (ADR-056), for commands that talk to both.
///
/// The library knows the tracks given and resolves a hash the way the real one
/// does: a unique prefix (with or without `sha256:`) is its track, anything else
/// is an error. (This prefix matching is a simplification of
/// `library_projection::resolve_prefix`, which the real library uses.) Playback
/// answers a queue listing with the queue given and every other command with
/// success (a removal counts every hash it was given), and keeps what it was
/// sent, as JSON. A request either fake does not understand gets an error
/// response, so a failure shows as itself rather than as a timeout.
pub(crate) struct FakeServices {
    pub(crate) library: mdma_client::LibraryBackend,
    pub(crate) playback: mdma_client::PlaybackBackend,
    sent: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
}

/// What the fake services know, beyond the tracks of the library.
#[derive(Default)]
pub(crate) struct Setup<'a> {
    /// The full hashes the fake library holds.
    pub(crate) tracks: &'a [&'a str],
    /// What the fake playback lists as its queue.
    pub(crate) queue: &'a [&'a str],
    /// What the fake playback answers `GetTransport` with (nothing, if `None`).
    pub(crate) transport: Option<mdma_client::TransportStatus>,
    /// What it answers `Seek` with: where the track is afterwards.
    pub(crate) seeked: Option<mdma_client::TransportStatus>,
    /// The track it answers `EndPreview` with as audible afterwards.
    pub(crate) resumed: Option<mdma_client::ContentHash>,
    /// The beat grid every track of the fake library has.
    pub(crate) grid: Option<library_ipc_client::BeatGridInfo>,
    /// How the fake library answers every request. When unset it answers `GetTrack`
    /// for `tracks` and refuses everything else.
    pub(crate) library: Option<LibraryHandler>,
}

impl FakeServices {
    /// `tracks`: the full hashes the fake library holds.
    pub(crate) fn new(tracks: &[&str]) -> Self {
        Self::with_queue(tracks, &[])
    }

    /// `tracks`: the full hashes the fake library holds; `queue`: what the
    /// fake playback lists as its queue.
    pub(crate) fn with_queue(tracks: &[&str], queue: &[&str]) -> Self {
        Self::start(Setup {
            tracks,
            queue,
            ..Setup::default()
        })
    }

    pub(crate) fn start(setup: Setup) -> Self {
        let Setup {
            tracks,
            queue,
            transport,
            seeked,
            resumed,
            grid,
            library,
        } = setup;
        let library_addr = nng_transport::unique_inproc("cli-library");
        let playback_addr = nng_transport::unique_inproc("cli-playback");
        let tracks: Vec<String> = tracks.iter().map(|t| t.to_string()).collect();
        let queue: Vec<ContentHash> = queue.iter().map(|h| ContentHash::new(*h)).collect();
        let answer: LibraryHandler = library.unwrap_or_else(|| {
            Box::new(move |request| resolve_get_track(&tracks, grid.as_ref(), request))
        });
        serve(&library_addr, move |request| {
            let response = match serde_json::from_slice(request) {
                Ok(request) => answer(request),
                Err(e) => internal_error(format!("the fake library cannot read the request: {e}")),
            };
            serde_json::to_vec(&response).expect("a response")
        });
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = sent.clone();
        serve(&playback_addr, move |request| {
            let command = serde_json::from_slice::<serde_json::Value>(request).and_then(|value| {
                serde_json::from_value::<mdma_client::Command>(value.clone())
                    .map(|command| (value, command))
            });
            let response = match command {
                Ok((value, command)) => {
                    log.lock().unwrap().push(value);
                    let data = match command {
                        mdma_client::Command::QueueRemove { hashes } => {
                            Some(mdma_client::ResponseData::Count(hashes.len()))
                        }
                        mdma_client::Command::QueueList => {
                            Some(mdma_client::ResponseData::Queue(queue.clone()))
                        }
                        mdma_client::Command::GetTransport { .. } => {
                            transport.clone().map(mdma_client::ResponseData::Transport)
                        }
                        mdma_client::Command::Seek { .. } => {
                            seeked.clone().map(mdma_client::ResponseData::Transport)
                        }
                        mdma_client::Command::EndPreview { .. } => {
                            Some(mdma_client::ResponseData::NowPlaying(resumed.clone()))
                        }
                        _ => None,
                    };
                    mdma_client::Response::Ok { data }
                }
                Err(e) => mdma_client::Response::Err {
                    message: format!("the fake playback cannot read the command: {e}"),
                },
            };
            serde_json::to_vec(&response).expect("a response")
        });
        Self {
            library: mdma_client::LibraryBackend::connect_direct(&library_addr)
                .expect("connect to the fake library"),
            playback: mdma_client::PlaybackBackend::connect_direct(&playback_addr)
                .expect("connect to the fake playback"),
            sent,
        }
    }

    /// The playback commands received so far, as JSON, in order.
    pub(crate) fn sent(&self) -> Vec<serde_json::Value> {
        self.sent.lock().unwrap().clone()
    }
}

/// How a fake library answers a request.
pub(crate) type LibraryHandler =
    Box<dyn Fn(library_ipc_client::LibraryRequest) -> library_ipc_client::LibraryResponse + Send>;

fn internal_error(message: String) -> library_ipc_client::LibraryResponse {
    library_ipc_client::LibraryResponse::Error(library_ipc_client::ProtocolError::Internal {
        message,
    })
}

/// The default fake library: it answers `GetTrack` for the tracks it holds, and
/// `ResolveTracks` as that `GetTrack` would each hash; it refuses every other request.
fn resolve_get_track(
    tracks: &[String],
    grid: Option<&library_ipc_client::BeatGridInfo>,
    request: library_ipc_client::LibraryRequest,
) -> library_ipc_client::LibraryResponse {
    use library_ipc_client::{
        CanonicalHash, EntryError, LibraryRequest, LibraryResponse, PlaylistEntry, ProtocolError,
    };
    let hash = match request {
        LibraryRequest::GetTrack { hash } => hash,
        LibraryRequest::ResolveTracks { hashes } => {
            let mut entries = Vec::with_capacity(hashes.len());
            for hash in hashes {
                let error = match resolve_get_track(
                    tracks,
                    grid,
                    LibraryRequest::GetTrack { hash: hash.clone() },
                ) {
                    LibraryResponse::Track(track) => {
                        match CanonicalHash::try_from(track.content_hash) {
                            Ok(full) => {
                                entries.push(PlaylistEntry::Track { hash: full });
                                continue;
                            }
                            Err(not_canonical) => EntryError::NotCanonical {
                                hash,
                                found: not_canonical.0,
                            },
                        }
                    }
                    LibraryResponse::Error(ProtocolError::TrackNotFound { .. }) => {
                        EntryError::Unknown { hash }
                    }
                    other => return internal_error(format!("cannot resolve: {other:?}")),
                };
                entries.push(PlaylistEntry::Unresolved { error });
            }
            return LibraryResponse::TracksResolved(entries);
        }
        other => {
            return internal_error(format!(
                "the fake library only answers GetTrack and ResolveTracks, got {other:?}"
            ))
        }
    };
    let wanted = hash.as_str().trim_start_matches("sha256:");
    let found: Vec<&String> = tracks
        .iter()
        .filter(|t| t.trim_start_matches("sha256:").starts_with(wanted))
        .collect();
    match found.as_slice() {
        [one] => LibraryResponse::Track(Box::new(TrackInfo {
            beat_grid: grid.cloned(),
            ..track(one)
        })),
        [] => LibraryResponse::Error(ProtocolError::TrackNotFound {
            hash: hash.to_string(),
        }),
        _ => internal_error(format!("ambiguous hash prefix: {hash}")),
    }
}

/// A fresh sources directory for fake sources to listen in: under the MDMA test-socket
/// root (ADR-056), removed on drop.
pub(crate) fn sources_dir() -> tempfile::TempDir {
    nng_transport::test_support::socket_dir("cli")
}

/// A context whose sources directory is `dir`, where fake sources can listen.
pub(crate) fn ctx_with_sources(dir: &std::path::Path) -> Ctx {
    ctx_with_sources_on(dir, None)
}

/// A context that never talks to a node, with `--node` given on the command line as `node`:
/// for what a hint says.
pub(crate) fn ctx_named(node: Option<&str>) -> Ctx {
    ctx_with_sources_on(std::path::Path::new("/nonexistent/mdma-test/sources"), node)
}

/// As [`ctx_with_sources`], with `--node` given on the command line as `node`.
pub(crate) fn ctx_with_sources_on(dir: &std::path::Path, node: Option<&str>) -> Ctx {
    Ctx::with_target(
        Globals {
            facts: FactsFlag::given(Some(client_facts::FactsChoice::Node)),
            node: NodeFlag(node.map(|node| node.parse().unwrap())),
            socket: LibrarySocket(Some("ipc:///nonexistent/mdma-test/library.sock".into())),
            playback_socket: PlaybackSocket(Some(
                "ipc:///nonexistent/mdma-test/playback.sock".into(),
            )),
            sources_dir: SourcesDir(Some(dir.to_path_buf())),
        },
        node_discovery::Target::LocalIpc,
    )
}

fn description(name: &str, capabilities: &[Capability]) -> SourceResponse {
    SourceResponse::Description(SourceDescription {
        name: SourceName::new(name).unwrap(),
        version: "1".into(),
        proto: DESCRIBE_PROTO,
        capabilities: capabilities.iter().copied().collect(),
        writes: Default::default(),
        config: None,
    })
}

/// A fake source called `name` that describes itself with `capabilities` and answers
/// everything else with `reply`; the requests other than `Describe` it gets.
pub(crate) fn fake_source(
    dir: &std::path::Path,
    name: &str,
    capabilities: &[Capability],
    reply: SourceResponse,
) -> std::sync::mpsc::Receiver<Vec<u8>> {
    fake_source_answering(dir, name, capabilities, move |_| reply.clone())
}

/// Like [`fake_source`], answering each request other than `Describe` with what `answer` says
/// (it may answer differently the second time).
pub(crate) fn fake_source_answering(
    dir: &std::path::Path,
    name: &str,
    capabilities: &[Capability],
    answer: impl Fn(SourceRequest) -> SourceResponse + Send + 'static,
) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (sent, received) = std::sync::mpsc::channel();
    let describe = serde_json::to_vec(&description(name, capabilities)).unwrap();
    serve(
        &format!("ipc://{}/{name}.sock", dir.display()),
        move |request| match serde_json::from_slice(request) {
            Ok(SourceRequest::Describe) => describe.clone(),
            Ok(parsed) => {
                // The receiver may be gone: nobody wants the request.
                let _ = sent.send(request.to_vec());
                serde_json::to_vec(&answer(parsed)).unwrap()
            }
            // Nothing the CLI sends: say so rather than leave the client waiting.
            Err(_) => serde_json::to_vec(&SourceResponse::Pong).unwrap(),
        },
    );
    received
}

/// A command as the fake playback records it.
pub(crate) fn recorded(command: &mdma_client::Command) -> serde_json::Value {
    serde_json::to_value(command).expect("a command as JSON")
}

/// A scripted library for `identity backfill` and `dedup --deep`: each request takes
/// its next answer from a queue (an empty queue is a test bug and panics), and is
/// recorded in `calls`.
#[derive(Default)]
pub(crate) struct FakeLibrary {
    pub(crate) starts: std::cell::RefCell<std::collections::VecDeque<IdentityBackfillStart>>,
    pub(crate) statuses:
        std::cell::RefCell<std::collections::VecDeque<Result<IdentityBackfillStatus, String>>>,
    pub(crate) scans: std::cell::RefCell<std::collections::VecDeque<DedupScanReport>>,
    pub(crate) calls: std::cell::RefCell<Vec<String>>,
}

impl crate::backfill::BackfillPort for FakeLibrary {
    type Error = String;
    fn identity_backfill(
        &self,
        scope: IdentityBackfillScope,
    ) -> Result<IdentityBackfillStart, String> {
        self.calls
            .borrow_mut()
            .push(format!("backfill pcm={}", scope.include_pcm));
        Ok(self.starts.borrow_mut().pop_front().expect("a start"))
    }
    fn identity_backfill_status(&self) -> Result<IdentityBackfillStatus, String> {
        self.calls.borrow_mut().push("status".into());
        self.statuses.borrow_mut().pop_front().expect("a status")
    }
    fn dedup_scan(&self, apply: bool) -> Result<DedupScanReport, String> {
        self.calls.borrow_mut().push(format!("scan apply={apply}"));
        Ok(self.scans.borrow_mut().pop_front().expect("a scan"))
    }
}

/// Progress of a run with `total` tracks of which `done` are done and `failed` failed.
pub(crate) fn progress(
    include_pcm: bool,
    total: usize,
    done: usize,
    failed: usize,
) -> IdentityBackfillProgress {
    IdentityBackfillProgress {
        scope: IdentityBackfillScope {
            include_pcm,
            include_duration: false,
            include_spectrum: false,
        },
        total,
        done,
        failed,
        skipped: 0,
        last_error: (failed > 0).then(|| "boom".to_owned()),
    }
}
