//! What the client stack reads from the process environment, read once.
//!
//! [`ClientEnv::from_process`] is the only place that reads the environment variables
//! and the user's base directories; everything else is handed a [`ClientEnv`] (or the
//! [`Locations`] in it). That keeps tests from changing the process environment: they
//! build the value they want with [`ClientEnv::from_values`], or with the test-support
//! constructors `nowhere` and `under`.

use std::path::PathBuf;

use node_discovery::NodeSpec;

/// Environment variable naming the node (split from `--node` so the two can be
/// told apart).
pub const NODE_ENV: &str = "MDMA_NODE";
/// Library socket address, as given in the environment.
const LIBRARY_SOCKET_ENV: &str = "MDMA_LIBRARY_SOCKET";
/// Playback socket address, as given in the environment.
const PLAYBACK_SOCKET_ENV: &str = "MDMA_PLAYBACK_SOCKET";
/// Directory of the source sockets, as given in the environment.
const SOURCES_DIR_ENV: &str = "MDMA_SOURCES_DIR";

/// How the error for a bad `MDMA_NODE` starts.
const INVALID_ENV_NODE: &str = "invalid MDMA_NODE";

/// The user's base directories. Each is `None` when it is not known. What lives in
/// them is laid out by the crates that own the files, as functions of the base
/// directory (`node_discovery::cache::path_in`, `fact_replica::nodes_dir_in`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locations {
    pub cache: Option<PathBuf>,
    pub config: Option<PathBuf>,
    pub state: Option<PathBuf>,
}

impl Locations {
    /// The user's directories: the XDG ones, with `~/.local/state` standing in for a
    /// state directory the platform does not have.
    fn from_process() -> Self {
        Self {
            cache: dirs::cache_dir(),
            config: dirs::config_dir(),
            state: dirs::state_dir()
                .or_else(|| dirs::home_dir().map(|home| home.join(".local").join("state"))),
        }
    }
}

/// The environment of a client process: where its files are and what the `MDMA_*`
/// variables say. An empty variable counts as not set.
#[derive(Debug, Clone)]
pub struct ClientEnv {
    pub locations: Locations,
    /// `MDMA_NODE`: a bad value is an error carrying the text for the user.
    pub node: Result<Option<NodeSpec>, String>,
    /// `MDMA_LIBRARY_SOCKET`.
    pub library_socket: Option<String>,
    /// `MDMA_PLAYBACK_SOCKET`.
    pub playback_socket: Option<String>,
    /// `MDMA_SOURCES_DIR`.
    pub sources_dir: Option<PathBuf>,
}

impl ClientEnv {
    /// Read the process environment and the user's directories. The only reader.
    pub fn from_process() -> Self {
        let text = |name: &str| std::env::var(name).ok();
        Self::from_values(
            Locations::from_process(),
            text(NODE_ENV).as_deref(),
            text(LIBRARY_SOCKET_ENV),
            text(PLAYBACK_SOCKET_ENV),
            std::env::var_os(SOURCES_DIR_ENV).map(PathBuf::from),
        )
    }

    /// The environment that the given values make. Empty values are not set, and a
    /// `node` that is not a node is an error naming the variable.
    pub fn from_values(
        locations: Locations,
        node: Option<&str>,
        library_socket: Option<String>,
        playback_socket: Option<String>,
        sources_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            locations,
            node: parse_node(node),
            library_socket: library_socket.filter(|v| !v.is_empty()),
            playback_socket: playback_socket.filter(|v| !v.is_empty()),
            sources_dir: sources_dir.filter(|v| !v.as_os_str().is_empty()),
        }
    }

    /// An environment with nothing in it: no directories, no variables.
    #[cfg(any(test, feature = "test-support"))]
    pub fn nowhere() -> Self {
        Self::from_values(
            Locations {
                cache: None,
                config: None,
                state: None,
            },
            None,
            None,
            None,
            None,
        )
    }

    /// An environment whose directories are `cache`, `config` and `state` under `dir`,
    /// with no variables.
    #[cfg(any(test, feature = "test-support"))]
    pub fn under(dir: &std::path::Path) -> Self {
        Self {
            locations: Locations {
                cache: Some(dir.join("cache")),
                config: Some(dir.join("config")),
                state: Some(dir.join("state")),
            },
            ..Self::nowhere()
        }
    }
}

fn parse_node(value: Option<&str>) -> Result<Option<NodeSpec>, String> {
    match value.filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(v) => v
            .parse()
            .map(Some)
            .map_err(|e| format!("{INVALID_ENV_NODE}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::path::Path;

    fn values(node: Option<&str>) -> ClientEnv {
        ClientEnv::from_values(ClientEnv::nowhere().locations, node, None, None, None)
    }

    #[test]
    fn unset_or_empty_values_are_not_given() {
        let env = ClientEnv::from_values(
            ClientEnv::nowhere().locations,
            Some(""),
            Some(String::new()),
            Some(String::new()),
            Some(PathBuf::new()),
        );
        assert_eq!(env.node, Ok(None));
        assert_eq!(env.library_socket, None);
        assert_eq!(env.playback_socket, None);
        assert_eq!(env.sources_dir, None);
        assert_eq!(values(None).node, Ok(None));
    }

    #[test]
    fn given_values_are_kept() {
        let env = ClientEnv::from_values(
            ClientEnv::nowhere().locations,
            Some("mdma.local:6000"),
            Some("ipc:///tmp/lib.sock".to_string()),
            Some("ipc:///tmp/pb.sock".to_string()),
            Some(PathBuf::from("/tmp/sources")),
        );
        let spec = env.node.unwrap().unwrap();
        assert_eq!((spec.host(), spec.port()), ("mdma.local", Some(6000)));
        assert_eq!(env.library_socket.as_deref(), Some("ipc:///tmp/lib.sock"));
        assert_eq!(env.playback_socket.as_deref(), Some("ipc:///tmp/pb.sock"));
        assert_eq!(env.sources_dir, Some(PathBuf::from("/tmp/sources")));
        let spec = values(Some("mdma.local")).node.unwrap().unwrap();
        assert_eq!((spec.host(), spec.port()), ("mdma.local", None));
    }

    #[test]
    fn a_bad_node_is_an_error_naming_the_variable() {
        assert_eq!(
            values(Some("mdma.local:nope")).node,
            Err(
                "invalid MDMA_NODE: invalid port 'nope' in node 'mdma.local:nope', \
                 expected 1-65535"
                    .to_string()
            )
        );
    }

    #[test]
    fn nowhere_has_no_directories_and_no_variables() {
        let env = ClientEnv::nowhere();
        assert_eq!(
            env.locations,
            Locations {
                cache: None,
                config: None,
                state: None
            }
        );
        assert_eq!(env.node, Ok(None));
        assert_eq!(env.library_socket, None);
        assert_eq!(env.playback_socket, None);
        assert_eq!(env.sources_dir, None);
    }

    #[test]
    fn under_puts_each_directory_below_the_given_one() {
        let env = ClientEnv::under(Path::new("/x"));
        assert_eq!(env.locations.cache.as_deref(), Some(Path::new("/x/cache")));
        assert_eq!(
            env.locations.config.as_deref(),
            Some(Path::new("/x/config"))
        );
        assert_eq!(env.locations.state.as_deref(), Some(Path::new("/x/state")));
        assert_eq!(env.node, Ok(None));
    }
}
