mod app;
mod background;
mod browse_field;
mod browser_pane;
mod commands;
mod events;
mod input;
mod link;
mod now_playing;
mod pane;
mod playlist_pane;
mod playlists_pane;
mod queue_pane;
mod recording_title;
mod rows;
mod search_pane;
mod search_parse;
mod selection;
#[cfg(test)]
mod test_support;
mod theme;
mod track_list;
mod ui;
mod update;

use app::App;
use clap::Parser;
use client_facts::{FactsChoice, FactsWord, Urgency};
use color_eyre::Result;
use link::Link;
use mdma_client::{ClientEnv, NeededBy, Node, NodeOptions, NodeSpec};
use std::rc::Rc;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "mdma-tui",
    about = "MDMA Terminal User Interface",
    after_help = "ENVIRONMENT:\n  \
        MDMA_TUI_COLORS  truecolor|24bit|256. Force 24-bit or 256-colour output. Without it\n  \
        \x20                the TUI uses 24-bit colour only when COLORTERM is truecolor or 24bit.\n  \
        \x20                Set it when COLORTERM is not forwarded, for example over SSH.\n  \
        MDMA_NODE        host[:port] of the node to use (same as --node).\n  \
        MDMA_FACTS       replica|node. Where browsing and search read from (same as --facts).\n  \
        MDMA_LIBRARY_SOCKET, MDMA_PLAYBACK_SOCKET\n  \
        \x20                Local-mode socket paths on the node; ignored when --node or\n  \
        \x20                MDMA_NODE is set."
)]
struct Cli {
    /// MDMA node as host[:port] (e.g. mdma-909.local). Without it, MDMA_NODE, local
    /// services, the node chosen with `mdma node select`, or discovery are used.
    // No `env = "MDMA_NODE"`: `Node` reads it itself, so an explicit flag stays
    // distinguishable from the environment.
    #[arg(long, value_parser = clap::value_parser!(NodeSpec))]
    node: Option<NodeSpec>,

    /// Library IPC socket path, for local mode on the node. Ignored when --node or
    /// MDMA_NODE is set.
    #[arg(long, env = "MDMA_LIBRARY_SOCKET")]
    library_socket: Option<String>,

    /// Playback IPC socket path, for local mode on the node. Ignored when --node or
    /// MDMA_NODE is set.
    #[arg(long, env = "MDMA_PLAYBACK_SOCKET")]
    playback_socket: Option<String>,

    /// Where browsing and search read from: replica (the local copy of the node's
    /// facts, works offline) or node. Defaults to replica. The flag wins over
    /// MDMA_FACTS; an empty value counts as not given.
    #[arg(long, env = "MDMA_FACTS")]
    facts: Option<FactsWord>,
}

impl Cli {
    /// The facts source asked for, the replica when none was.
    fn facts_choice(&self) -> FactsChoice {
        self.facts.and_then(FactsWord::choice).unwrap_or_default()
    }
}

/// The node options the command line gives, in the environment `env`.
fn node_options(cli: Cli, env: ClientEnv) -> NodeOptions {
    NodeOptions {
        node: cli.node,
        library_socket: cli.library_socket,
        playback_socket: cli.playback_socket,
        sources_dir: None,
        env,
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let facts = cli.facts_choice();
    // What an update needs once the TUI is over, taken before an update replaces the file:
    // where this TUI is (symlinks resolved, so `mdma` is found next to the real one) and
    // the node it was told to use.
    let this_exe = std::env::current_exe().and_then(std::fs::canonicalize);
    let node_flag = cli.node.clone();
    // The environment is read once, here.
    let env = ClientEnv::from_process();
    let node = Rc::new(Node::needed_by(
        NeededBy::new("mdma-tui"),
        node_options(cli, env),
    ));

    // Resolve the node, probe it once (at most 2 s for a remote node) and open the
    // facts before raw mode, so the pick prompt and notes print on the normal
    // terminal. A node that cannot be chosen or reached is a state the panes show,
    // not a reason to exit. Events are subscribed to on the first tick, and again
    // whenever the node comes back.
    let link = Link::new(node, facts);

    color_eyre::install()?;
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();

    // Decide once, before the terminal switches to the alternate screen, so a
    // warning about a bad MDMA_TUI_COLORS stays visible.
    let color_mode = theme::mode_from_env();

    // Left = Browser (Artists), right = Queue.
    let mut app = App::start(link, color_mode);

    // A sync of the replica is due when it is stale; the TUI never syncs inline.
    if let Some(problem) = app.request_sync(Urgency::WhenStale) {
        app.set_status(problem);
    }

    tui_base::run(&mut app, &tui_base::TuiConfig::default())?;

    // The terminal is back: the update can print and ask on it. The app (and the link it
    // holds to the node) is gone first, so nothing of it is open while the binaries change.
    let update = app.update_requested;
    drop(app);
    if update {
        let exe = this_exe.map_err(|e| color_eyre::eyre::eyre!("could not find mdma-tui: {e}"))?;
        let args = std::env::args_os().skip(1).collect();
        update::update_and_restart(&exe, node_flag.as_ref(), args)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::LinkError;
    use clap::{CommandFactory, FromArgMatches};
    use mdma_client::NodeError;

    /// The arguments that clap also reads from the environment.
    const ENV_ARGS: [(&str, &str); 3] = [
        ("facts", "MDMA_FACTS"),
        ("library_socket", "MDMA_LIBRARY_SOCKET"),
        ("playback_socket", "MDMA_PLAYBACK_SOCKET"),
    ];

    /// `args` parsed by [`Cli`] with no argument bound to an environment variable, so
    /// the process environment plays no part. The bindings themselves are checked in
    /// `the_variables_are_bound_to_the_options`, and the variables on the real binary
    /// in `tests/env_globals.rs`.
    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        let mut command = Cli::command();
        for (arg, _) in ENV_ARGS {
            command = command.mut_arg(arg, |arg| arg.env(None));
        }
        let matches = command.try_get_matches_from(args)?;
        Cli::from_arg_matches(&matches)
    }

    /// Clap runs a value from the environment through the same value parser as one from
    /// the command line, so the flag tests cover what the variables may hold.
    #[test]
    fn the_variables_are_bound_to_the_options() {
        let command = Cli::command();

        for (arg, variable) in ENV_ARGS {
            let bound = command
                .get_arguments()
                .find(|candidate| candidate.get_id() == arg)
                .and_then(|arg| arg.get_env())
                .and_then(|name| name.to_str());
            assert_eq!(bound, Some(variable), "{arg}");
        }
    }

    fn options(args: &[&str]) -> NodeOptions {
        node_options(parse(args).unwrap(), ClientEnv::nowhere())
    }

    fn facts_choice(args: &[&str]) -> Result<FactsChoice, clap::Error> {
        parse(args).map(|cli| cli.facts_choice())
    }

    #[test]
    fn sockets_are_the_ones_given() {
        let given = options(&[
            "mdma-tui",
            "--library-socket",
            "x",
            "--playback-socket",
            "y",
        ]);

        assert_eq!(given.library_socket.as_deref(), Some("x"));
        assert_eq!(given.playback_socket.as_deref(), Some("y"));
    }

    /// `MDMA_NODE` is not an option of the parser: it is in the [`ClientEnv`], which
    /// `Node` resolves, so a flag stays distinguishable from the environment.
    #[test]
    fn mdma_node_env_is_left_to_node() {
        let env = ClientEnv {
            node: Ok(Some("mdma.local".parse().unwrap())),
            ..ClientEnv::nowhere()
        };

        let options = node_options(parse(&["mdma-tui"]).unwrap(), env);

        assert!(options.node.is_none());
        assert_eq!(options.env.node.unwrap().unwrap().host(), "mdma.local");
    }

    #[test]
    fn node_flag_is_parsed_as_a_node_spec() {
        let good = options(&["mdma-tui", "--node", "mdma.local:6000"]);
        let bad = parse(&["mdma-tui", "--node", "mdma.local:nope"]);

        let spec = good.node.unwrap();
        assert_eq!(spec.host(), "mdma.local");
        assert_eq!(spec.port(), Some(6000));
        assert!(bad.is_err());
    }

    /// A node that cannot even be named does not end the TUI: it is a state the node
    /// panes show, and the facts are read from the replica all the same.
    #[test]
    fn invalid_mdma_node_is_a_node_error_not_a_reason_to_exit() {
        let node = Rc::new(Node::needed_by(
            NeededBy::new("mdma-tui"),
            NodeOptions {
                env: ClientEnv {
                    node: Err("invalid MDMA_NODE: mdma.local:nope".to_string()),
                    ..ClientEnv::nowhere()
                },
                ..NodeOptions::default()
            },
        ));

        let link = Link::new(node, FactsChoice::default());

        let error = link.library().err().expect("the node cannot be named");
        assert!(
            matches!(error, LinkError::Node(NodeError::InvalidEnv(_))),
            "{error:?}"
        );
    }

    #[test]
    fn the_facts_flag_names_the_source_and_an_invalid_one_is_a_usage_error() {
        let node = facts_choice(&["mdma-tui", "--facts=node"]);
        let replica = facts_choice(&["mdma-tui", "--facts=replica"]);
        let invalid = facts_choice(&["mdma-tui", "--facts=cache"]);

        assert_eq!(node.unwrap(), FactsChoice::Node);
        assert_eq!(replica.unwrap(), FactsChoice::Replica);
        assert!(invalid.is_err(), "an invalid value is a usage error");
    }

    /// An empty value counts as not given.
    #[test]
    fn an_empty_facts_flag_is_not_given() {
        let empty_flag = facts_choice(&["mdma-tui", "--facts="]);

        assert_eq!(empty_flag.unwrap(), FactsChoice::Replica);
    }
}
