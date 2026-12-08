//! Completion on the real `mdma`, through the protocol a shell script calls back with
//! (`--bpaf-complete-rev=1 words...`): what it offers from the replica, from the sources
//! directory, and with no replica at all.
//!
//! The cache, the config and the `MDMA_*` variables are given to the child only, so no
//! test process sets one. The replica is built as just synced, so a completion asks for no
//! refresh (a detached `mdma replica sync` would outlive the test); the case with no
//! replica records a fresh first attempt for the same reason. Each spawn holds `spawn_lock`
//! (#107: a child forked while another test holds a sync flock would inherit it).
#![cfg(unix)]

use std::path::Path;
use std::process::Command;

use client_facts::test_support::{
    decline_first_sync, nodes_dir, replica_with_lines_at, spawn_lock,
};
use client_facts::{CompletionSnapshot, NodeId, Probe, Probed, Replica, UnixSecs};
use fact_replica::LineCount;

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(ToString::to_string).collect()
}

/// What the replica of the node has been probed to know, as of `at`.
fn snapshot(at: u64) -> CompletionSnapshot {
    CompletionSnapshot {
        lines: LineCount::new(10),
        marks: strings(&["banger", "liked", "opener"]),
        artists: strings(&["CBL", "Carbon Based Lifeforms", "deadmau5"]),
        titles: strings(&["Blue Monday", "Strobe", "carbon"]),
        albums: strings(&["Power"]),
        labels: strings(&["Factory"]),
        genres: strings(&["Techno"]),
        styles: strings(&["Acid"]),
        origins: strings(&["Bandcamp", "User"]),
        newer_kinds: 0,
        unparseable: 0,
        probe: Probe {
            playlists: Some(Probed {
                at: UnixSecs::new(at),
                names: strings(&["friday", "saturday"]),
            }),
            sources: Some(Probed {
                at: UnixSecs::new(at),
                names: strings(&["bandcamp", "beatport"]),
            }),
        },
    }
}

/// A cache holding one replica, of the node reached as `mdma-test.local`, synced just now.
fn replica_in(dir: &Path) {
    let now = UnixSecs::now().get();
    let nodes = nodes_dir(dir);
    replica_with_lines_at(&nodes, "n", "mdma-test.local", Vec::new(), now);
    let replica = Replica::new(&nodes, &NodeId::new("n").expect("a node id"));
    let json = serde_json::to_vec(&snapshot(now)).expect("a snapshot as JSON");
    std::fs::write(replica.dir().join("completion.json"), json).expect("wrote the snapshot");
}

/// What `mdma` offers for `words`, one value per line (the description after a tab is
/// dropped; a blank line is skipped), with the cache and config under `dir`, `node` as `MDMA_NODE`, no socket given
/// and `env` on top.
fn complete(dir: &Path, node: &str, env: &[(&str, &Path)], words: &[&str]) -> Vec<String> {
    let _lock = spawn_lock();
    let mut command = Command::new(env!("CARGO_BIN_EXE_mdma"));
    command
        .arg("--bpaf-complete-rev=1")
        .args(words)
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("MDMA_NODE", node)
        .env("MDMA_LIBRARY_SOCKET", "")
        .env("MDMA_PLAYBACK_SOCKET", "")
        .env_remove("MDMA_SOURCES_DIR");
    for (name, value) in env {
        command.env(name, value);
    }
    let output = command.output().expect("ran mdma");
    assert!(
        output.status.success(),
        "{words:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.split('\t').next().unwrap_or_default().to_string())
        // The reply starts with a blank line; no candidate is empty.
        .filter(|value| !value.is_empty())
        .collect()
}

#[test]
fn the_arguments_complete_from_the_local_replica() {
    let dir = tempfile::tempdir().expect("temp dir");
    replica_in(dir.path());

    let cases: [(&[&str], &[&str]); 22] = [
        // marks
        (&["mark", ""], &["banger", "liked", "opener"]),
        (&["mark", "BA"], &["banger"]),
        (&["unmark", "o"], &["opener"]),
        (&["marked", "l"], &["liked"]),
        // playlists
        (&["playlist", "get", "f"], &["friday"]),
        (&["playlist", "append", "sat"], &["saturday"]),
        (&["playlist", "rename", "f"], &["friday"]),
        // TO names a new playlist: nothing to offer
        (&["playlist", "rename", "friday", "s"], &[]),
        (&["playlist", "new", "s"], &[]),
        // search filters
        (&["search", "--artist", "ca"], &["Carbon Based Lifeforms"]),
        (&["search", "--title", "bl"], &["Blue Monday"]),
        (&["search", "--album", "po"], &["Power"]),
        (&["search", "--label", "fa"], &["Factory"]),
        (&["search", "--genre", "te"], &["Techno"]),
        (&["search", "--style", "ac"], &["Acid"]),
        // the free-text query: titles and artists
        (&["search", "ca"], &["carbon", "Carbon Based Lifeforms"]),
        (&["search", "dead"], &["deadmau5"]),
        // sources
        (&["search", "--source", "bea"], &["beatport"]),
        (&["search", "--source", "up"], &["upload"]),
        (&["source", "bandc"], &["bandcamp"]),
        (&["--node", "x", "mark", "ban"], &["banger"]),
        // origins: the ones the CLI writes, then the ones found
        (&["fact", "retract", "--origin", "b"], &["Bandcamp"]),
    ];
    for (words, expected) in cases {
        assert_eq!(
            complete(dir.path(), "mdma-test.local", &[], words),
            expected,
            "{words:?}"
        );
    }
}

#[test]
fn without_a_replica_the_arguments_complete_to_nothing() {
    let dir = tempfile::tempdir().expect("temp dir");
    decline_first_sync(dir.path());

    for words in [
        &["mark", ""][..],
        &["playlist", "get", ""],
        &["search", "--artist", ""],
    ] {
        let offered = complete(dir.path(), "nobody.local", &[], words);
        assert!(offered.is_empty(), "{words:?}: {offered:?}");
    }
}

#[test]
fn source_names_complete_from_the_sources_directory_variable() {
    let dir = tempfile::tempdir().expect("temp dir");
    decline_first_sync(dir.path());
    let sources = tempfile::tempdir().expect("temp dir");
    for file in ["bandcamp.sock", "beatport.sock", "notes.txt"] {
        std::fs::write(sources.path().join(file), b"").expect("file");
    }
    let env = [("MDMA_SOURCES_DIR", sources.path())];

    let by_prefix = complete(dir.path(), "nobody.local", &env, &["source", "b"]);
    let narrowed = complete(dir.path(), "nobody.local", &env, &["source", "ban"]);

    assert_eq!(by_prefix, ["bandcamp", "beatport"]);
    assert_eq!(narrowed, ["bandcamp"]);
}
