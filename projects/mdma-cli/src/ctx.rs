//! Command context: the global options, and the node resolved from them.
//!
//! Every command receives a [`Ctx`] and asks it for the connections it needs.
//! The node is resolved lazily, the first time something needs it, so commands
//! that never talk to a node (`mdma node ...`, completions) never resolve one.
//! The context holds an `mdma_client::Node` ([`Ctx::node`]) and where the reads of
//! facts come from (`--facts`, ADR-030 §2.3); this module parses the options.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use client_facts::{Facts, FactsChoice, FactsError, FactsWord, UnixSecs};
use hicli::Arg;
use mdma_client::node::DEFAULT_LIBRARY_SOCKET;
use mdma_client::{ClientEnv, NeededBy, Node, NodeOptions};
use node_discovery::NodeSpec;

use crate::node;

/// What a command runs against: the node, resolved on first use, and the source its
/// reads of facts come from.
pub(crate) struct Ctx {
    node: Node,
    facts: FactsChoice,
}

impl Ctx {
    /// A context whose node errors say `needed_by` needed it.
    pub(crate) fn needed_by(needed_by: NeededBy, globals: Globals, env: ClientEnv) -> Self {
        let facts = globals.facts.choice().unwrap_or_default();
        let node = Node::needed_by(needed_by, node_options(globals, env));
        node.on_first_answer(say_newer_node);
        Self { node, facts }
    }

    /// A context for a node already resolved to `target`, in an environment with
    /// nothing in it.
    #[cfg(test)]
    pub(crate) fn with_target(globals: Globals, target: node_discovery::Target) -> Self {
        let facts = globals.facts.choice().unwrap_or_default();
        Self {
            node: Node::with_target(node_options(globals, ClientEnv::nowhere()), target),
            facts,
        }
    }

    /// The source `--facts` (or `MDMA_FACTS`) chose; the replica unless told otherwise.
    #[cfg(test)]
    pub(crate) fn facts_choice(&self) -> FactsChoice {
        self.facts
    }

    /// The node, resolved on first use. For everything that is not a read of facts
    /// (writes, queue, playback, playlists, sources, admin) and for reads that become
    /// writes (ADR-030 §5).
    pub(crate) fn node(&self) -> &Node {
        &self.node
    }

    /// A command a hint tells the user to run, as the user can paste it: `mdma [--node N] rest`.
    /// It repeats the `--node` this command was given, so that the hint reaches the same node;
    /// a node from `MDMA_NODE` or discovery is reached by the short form.
    pub(crate) fn command(&self, rest: &str) -> String {
        node_command(self.node.node_flag(), rest)
    }

    /// The facts to read from. The replica is folded now; the node is not touched
    /// until a read needs it.
    fn facts(&self) -> Result<Facts<&Node>, FactsError> {
        Facts::open(&self.node, self.facts)
    }

    /// Open the facts, run `read` on them and, once the replica has answered, say on
    /// stderr where the answer came from: for a refusal too, since a stale replica is
    /// when its age matters (ADR-030 §3). No note when the facts did not open. The one
    /// way a command reads facts, so none forgets the note, and stdout carries only
    /// the answer.
    pub(crate) fn read<T>(
        &self,
        read: impl FnOnce(&Facts<&Node>) -> color_eyre::Result<T>,
    ) -> color_eyre::Result<T> {
        let facts = self.facts()?;
        let outcome = read(&facts);
        note_source(&facts);
        outcome
    }
}

/// Say on stderr, once, that the node is newer than this CLI: the moment the node has
/// first answered, so a long-running command shows it up front.
fn say_newer_node(node: &Node) {
    if let Some(hint) = newer_node_hint(
        node,
        env!("CARGO_PKG_VERSION"),
        std::io::stderr().is_terminal(),
    ) {
        eprintln!("{hint}");
    }
}

/// The line that says `node` is newer than this CLI (version `own`), if it is. Nothing
/// when stderr is not a terminal: what runs in a script is not interrupted by advice
/// (the same rule as the other notes meant for a person).
fn newer_node_hint(node: &Node, own: &str, stderr_is_terminal: bool) -> Option<String> {
    stderr_is_terminal
        .then(|| node.newer_node_line("CLI", own))
        .flatten()
}

/// `mdma [--node N] rest`: the command of a hint, naming the node the user named.
pub(crate) fn node_command(node: Option<&NodeSpec>, rest: &str) -> String {
    match node {
        Some(node) => format!("mdma --node {node} {rest}"),
        None => format!("mdma {rest}"),
    }
}

/// The note of where `facts` read from (ADR-030 §3), on stderr: exactly once per
/// command, for the replica only (the node says nothing).
fn note_source(facts: &Facts<&Node>) {
    if let Some(note) = facts.source_note(UnixSecs::now()) {
        eprintln!("{note}");
    }
}

/// What needed the node when the command at `path` ran: `mdma` and the canonical
/// command path, e.g. `mdma queue append`. A line that did not parse as a command
/// names only the program.
pub(crate) fn needed_by(path: Option<&[&str]>) -> NeededBy {
    let words = path.unwrap_or_default().iter().copied();
    NeededBy::new(
        std::iter::once("mdma")
            .chain(words)
            .collect::<Vec<_>>()
            .join(" "),
    )
}

/// Node hostname (e.g. mdma-909.local), optionally with a port. Also read from
/// MDMA_NODE. Without either, the remembered or discovered node is used.
// No `env`: MDMA_NODE is read separately (see `node`), so the flag and the
// variable can be told apart and an empty variable counts as unset.
#[derive(Debug, Clone, Arg)]
#[arg(long = "node", metavar = "NODE", complete = node::complete_nodes)]
pub struct NodeFlag(pub Option<NodeSpec>);

/// Where reads of facts come from: `replica` (the local copy, the default) or `node`.
/// Also read from MDMA_FACTS; the flag wins.
// The variable is optional and never required. `None` is left to `FactsChoice`'s
// default (the replica), applied in `Ctx`.
#[derive(Debug, Clone, Arg)]
#[arg(long = "facts", metavar = "SOURCE", env = "MDMA_FACTS", complete = complete_facts)]
pub struct FactsFlag(pub Option<FactsWord>);

impl FactsFlag {
    /// The flag as given: `choice` is what it names, `None` when it was left out.
    #[cfg(test)]
    pub fn given(choice: Option<FactsChoice>) -> Self {
        Self(choice.map(FactsWord::given))
    }

    /// What the flag or the variable named; `None` when it is left out or empty.
    pub fn choice(&self) -> Option<FactsChoice> {
        self.0.and_then(FactsWord::choice)
    }
}

/// The words `--facts` takes, for completion.
fn complete_facts(typed: &str) -> Vec<hicli::Candidate> {
    [
        ("replica", "the local replica of the node's facts (default)"),
        ("node", "ask the node"),
    ]
    .into_iter()
    .filter(|(word, _)| word.starts_with(typed))
    .map(|(word, about)| (word.to_string(), Some(about.to_string())))
    .collect()
}

/// `ipc://` addresses of the sockets in `dir` that start with `typed`, sorted.
fn ipc_sockets_in(dir: &Path, typed: &str) -> Vec<hicli::Candidate> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "sock"))
        .map(|path| format!("ipc://{}", path.display()))
        .filter(|address| address.starts_with(typed))
        .collect();
    found.sort();
    found.into_iter().map(|address| (address, None)).collect()
}

/// The local services' sockets (`/run/mdma/*.sock`), for `--socket` and `--playback-socket`.
fn complete_ipc_sockets(typed: &str) -> Vec<hicli::Candidate> {
    let dir = DEFAULT_LIBRARY_SOCKET
        .strip_prefix("ipc://")
        .map(Path::new)
        .and_then(Path::parent);
    dir.map(|dir| ipc_sockets_in(dir, typed))
        .unwrap_or_default()
}

// The socket addresses stay `String`: the clients take the address text
// (`ipc://<path>` or `tcp://<host>:<port>`) and no address type exists to parse it into.

/// Library IPC socket address (direct mode, ignored when --node is set; default: ipc:///run/mdma/library.sock)
#[derive(Debug, Clone, Arg)]
#[arg(
    long = "socket",
    metavar = "SOCKET",
    env = "MDMA_LIBRARY_SOCKET",
    complete = complete_ipc_sockets
)]
pub struct LibrarySocket(pub Option<String>);

/// Playback server socket address (direct mode, ignored when --node is set; default: ipc:///run/mdma/playback.sock)
#[derive(Debug, Clone, Arg)]
#[arg(
    long = "playback-socket",
    metavar = "PLAYBACK_SOCKET",
    env = "MDMA_PLAYBACK_SOCKET",
    complete = complete_ipc_sockets
)]
pub struct PlaybackSocket(pub Option<String>);

/// Sources directory for direct mode, containing *.sock files (default: /run/mdma/sources)
#[derive(Debug, Clone, Arg)]
#[arg(
    long = "sources-dir",
    metavar = "SOURCES_DIR",
    env = "MDMA_SOURCES_DIR",
    complete = dirs
)]
pub struct SourcesDir(pub Option<PathBuf>);

// The global options, as given on the command line or in the environment.
//
// Each is `None` when left at its default (applied where it is used), so that
// "given explicitly" can be told apart from "defaulted". An empty value (a
// flag or a variable set to nothing) counts as not given, like `MDMA_NODE`.
#[derive(Debug, Clone, Arg)]
pub struct Globals {
    pub node: NodeFlag,
    pub socket: LibrarySocket,
    pub playback_socket: PlaybackSocket,
    pub sources_dir: SourcesDir,
    pub facts: FactsFlag,
}

/// The node options the global options give, in the environment `env`.
pub(crate) fn node_options(globals: Globals, env: ClientEnv) -> NodeOptions {
    NodeOptions {
        node: globals.node.0,
        library_socket: globals.socket.0,
        playback_socket: globals.playback_socket.0,
        sources_dir: globals.sources_dir.0,
        env,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{failure_text, local_ctx, no_globals};
    use pretty_assertions::assert_eq;

    #[test]
    fn admin_needs_a_gateway_over_ipc() {
        assert_eq!(
            failure_text(local_ctx().node().admin().map_err(Into::into)),
            "admin commands need a gateway; use --node (or MDMA_NODE) to name the node"
        );
    }

    /// A node that answered "who are you" with `version`.
    fn node_saying(version: &'static str) -> Node {
        use mdma_client::node::{Answer, NodeEffects};
        let effects = NodeEffects {
            now: Box::new(std::time::Instant::now),
            resolve: Box::new(|_, _, _, _, _| unreachable!("the target is given")),
            probe: Box::new(move |_| {
                Ok(Answer::Identity(gateway_client::NodeIdentity {
                    id: None,
                    name: None,
                    version: version.to_string(),
                    proto: 1,
                }))
            }),
        };
        let target = node_discovery::Target::Remote(node_discovery::RemoteTarget {
            host: "mdma-909.local".to_string(),
            ip: Some(std::net::Ipv4Addr::new(192, 168, 0, 9)),
            port: 5555,
            source: node_discovery::Source::Cache,
        });
        let node = Node::with_target(node_options(no_globals(), ClientEnv::nowhere()), target)
            .with_effects(effects);
        node.gateway().expect("the node answers");
        node
    }

    #[test]
    fn a_newer_node_is_said_once_with_both_versions_on_a_terminal() {
        assert_eq!(
            newer_node_hint(&node_saying("0.60.0"), "0.59.2", true).as_deref(),
            Some("node mdma-909.local is 0.60.0, this CLI is 0.59.2 — run `mdma self-update`")
        );
    }

    #[test]
    fn the_same_or_an_older_node_is_not_said() {
        for version in ["0.59.2", "0.58.0"] {
            assert_eq!(newer_node_hint(&node_saying(version), "0.59.2", true), None);
        }
    }

    #[test]
    fn nothing_is_said_when_stderr_is_not_a_terminal() {
        assert_eq!(
            newer_node_hint(&node_saying("0.60.0"), "0.59.2", false),
            None
        );
    }

    #[test]
    fn a_node_that_was_never_reached_says_nothing() {
        assert_eq!(
            newer_node_hint(&local_ctx().node, "0.59.2", true),
            None,
            "local services have no version to compare"
        );
    }

    #[test]
    fn the_label_is_the_command_as_typed() {
        assert_eq!(
            needed_by(Some(&["queue", "append"])),
            NeededBy::new("mdma queue append")
        );
        assert_eq!(needed_by(Some(&["ping"])), NeededBy::new("mdma ping"));
        assert_eq!(needed_by(None), NeededBy::new("mdma"));
    }

    #[test]
    fn a_hint_command_repeats_the_node_flag_and_is_short_without_one() {
        let short = crate::test_support::ctx_named(None);
        assert_eq!(short.command("status"), "mdma status");
        let named = crate::test_support::ctx_named(Some("mdma-stage2.local"));
        assert_eq!(
            named.command("library identity status"),
            "mdma --node mdma-stage2.local library identity status"
        );
        let port = "h.local:5556".parse().unwrap();
        assert_eq!(
            node_command(Some(&port), "status"),
            "mdma --node h.local:5556 status"
        );
    }

    // --- --facts ---------------------------------------------------------------

    /// The choice a command line (and the environment as it is) parses to.
    fn facts_of(args: &[&str]) -> Option<FactsChoice> {
        crate::test_support::parse_cli(args)
            .expect("valid args")
            .0
            .facts
            .choice()
    }

    // MDMA_FACTS is never set in this process: the environment is shared with every
    // test that parses a command line, and one bad value would fail them all.
    // `tests/facts_source.rs` runs the real binary with the variable set instead.
    #[test]
    fn facts_is_a_global_that_is_replica_or_node() {
        assert_eq!(
            facts_of(&["--facts=node", "search"]),
            Some(FactsChoice::Node)
        );
        assert_eq!(
            facts_of(&["search", "--facts", "replica"]),
            Some(FactsChoice::Replica),
            "a global may follow the command"
        );
        assert_eq!(
            facts_of(&["--facts=", "search"]),
            None,
            "empty is not given"
        );
        let refused = crate::test_support::usage_error(&["--facts=cache", "search"]);
        assert!(
            refused.contains("unknown facts source 'cache'; use replica or node"),
            "{refused}"
        );
    }

    #[test]
    fn the_choice_defaults_to_the_replica() {
        let ctx = Ctx::with_target(no_globals(), node_discovery::Target::LocalIpc);
        assert_eq!(ctx.facts_choice(), FactsChoice::Replica);
    }

    /// Whether a context with these options sees a library or playback socket as given.
    /// The options are built here, not parsed, so the process environment (which the
    /// parser reads for the `MDMA_*` fallbacks) cannot change the answer. What the
    /// variables become is tested on the real binary, in `tests/env_globals.rs`.
    fn given(library: Option<&str>, playback: Option<&str>, sources_dir: Option<&str>) -> bool {
        let globals = Globals {
            socket: LibrarySocket(library.map(String::from)),
            playback_socket: PlaybackSocket(playback.map(String::from)),
            sources_dir: SourcesDir(sources_dir.map(Into::into)),
            ..no_globals()
        };
        Ctx::with_target(globals, node_discovery::Target::LocalIpc)
            .node()
            .sockets_given()
    }

    #[test]
    fn explicit_sockets_are_detected_from_options() {
        assert!(!given(None, None, None), "defaults are not explicit");
        assert!(given(Some("ipc:///tmp/lib.sock"), None, None));
        assert!(given(None, Some("ipc:///tmp/pb.sock"), None));
        // The sources directory says nothing about library/playback.
        assert!(!given(None, None, Some("/tmp/sources")));
        // An empty value (an empty variable, as parsed) is unset, like MDMA_NODE.
        assert!(!given(Some(""), None, None));
        assert!(!given(None, Some(""), None));
    }

    #[test]
    fn globals_become_node_options_unchanged() {
        let options = node_options(
            Globals {
                socket: LibrarySocket(Some("ipc:///tmp/lib.sock".into())),
                sources_dir: SourcesDir(Some(PathBuf::from("/tmp/sources"))),
                ..no_globals()
            },
            ClientEnv::nowhere(),
        );
        assert_eq!(
            options.library_socket.as_deref(),
            Some("ipc:///tmp/lib.sock")
        );
        assert_eq!(options.playback_socket, None);
        assert_eq!(options.sources_dir, Some(PathBuf::from("/tmp/sources")));
        assert!(options.node.is_none());
    }
}
