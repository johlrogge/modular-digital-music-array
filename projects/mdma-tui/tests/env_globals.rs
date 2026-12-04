//! The `MDMA_*` variables the command line reads, on the real `mdma-tui`. They are
//! given to the child process only: the test process never sets one, so no other test
//! can see it (`std::env::set_var` is process-wide).
//!
//! Only runs that end at the parser are here (`--help`, a usage error): any other would
//! start the TUI. Each spawn holds `spawn_lock` (#107).
#![cfg(unix)]

use client_facts::test_support::spawn_lock;
use std::process::{Command, Output, Stdio};

/// Every variable the parser reads; each is removed, then `env` is set.
const VARIABLES: [&str; 3] = ["MDMA_FACTS", "MDMA_LIBRARY_SOCKET", "MDMA_PLAYBACK_SOCKET"];

/// `mdma-tui args...` with `env` set on top of an environment without any of
/// [`VARIABLES`], and with the cache and the config in a temp dir.
fn mdma_tui(args: &[&str], env: &[(&str, &str)]) -> Output {
    let _lock = spawn_lock();
    let dir = tempfile::tempdir().expect("temp dir");
    let mut command = Command::new(env!("CARGO_BIN_EXE_mdma-tui"));
    command
        .args(args)
        .stdin(Stdio::null())
        .env("XDG_CACHE_HOME", dir.path().join("cache"))
        .env("XDG_CONFIG_HOME", dir.path().join("config"))
        .env_remove("MDMA_NODE");
    for name in VARIABLES {
        command.env_remove(name);
    }
    for (name, value) in env {
        command.env(name, value);
    }
    command.output().expect("ran mdma-tui")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn the_socket_and_facts_variables_are_the_options_by_other_means() {
    let output = mdma_tui(
        &["--help"],
        &[
            ("MDMA_LIBRARY_SOCKET", "ipc:///tmp/lib.sock"),
            ("MDMA_PLAYBACK_SOCKET", "ipc:///tmp/pb.sock"),
            ("MDMA_FACTS", "node"),
        ],
    );

    let help = text(&output.stdout);
    assert!(output.status.success(), "{}", text(&output.stderr));
    for expected in [
        r#"[env: MDMA_LIBRARY_SOCKET=ipc:///tmp/lib.sock]"#,
        r#"[env: MDMA_PLAYBACK_SOCKET=ipc:///tmp/pb.sock]"#,
        r#"[env: MDMA_FACTS=node]"#,
    ] {
        assert!(help.contains(expected), "{expected} in {help}");
    }
}

#[test]
fn an_invalid_mdma_facts_is_a_usage_error() {
    let output = mdma_tui(&[], &[("MDMA_FACTS", "cache")]);

    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
}

#[test]
fn an_invalid_facts_flag_is_a_usage_error() {
    let output = mdma_tui(&["--facts=cache"], &[]);

    assert_eq!(output.status.code(), Some(2), "{}", text(&output.stderr));
}
