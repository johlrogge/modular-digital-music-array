//! The global options and the `MDMA_*` variables that stand in for them, on the real
//! `mdma`. The variables are given to the child process only: the test process never
//! sets one, so no other test can see it (`std::env::set_var` is process-wide).
//!
//! No test here takes a lock or shares a file, so they run in parallel; each has a
//! temp dir of its own for the cache and the config.
#![cfg(unix)]

use std::process::{Command, Output};

/// Every variable a run reads for the globals; each is removed, then `env` is set.
const GLOBAL_VARIABLES: [&str; 6] = [
    "MDMA_NODE",
    "MDMA_FACTS",
    "MDMA_LIBRARY_SOCKET",
    "MDMA_PLAYBACK_SOCKET",
    "MDMA_SOURCES_DIR",
    "MDMA_SSH_KEY",
];

/// `mdma args...` with `env` set on top of an environment without any `MDMA_*` global
/// and with no replica or remembered node to find.
fn mdma(args: &[&str], env: &[(&str, &str)]) -> Output {
    let dir = tempfile::tempdir().expect("temp dir");
    let mut command = Command::new(env!("CARGO_BIN_EXE_mdma"));
    command
        .args(args)
        .env("XDG_CACHE_HOME", dir.path().join("cache"))
        .env("XDG_CONFIG_HOME", dir.path().join("config"));
    for name in GLOBAL_VARIABLES {
        command.env_remove(name);
    }
    for (name, value) in env {
        command.env(name, value);
    }
    command.output().expect("ran mdma")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn help(env: &[(&str, &str)]) -> String {
    let output = mdma(&["--help"], env);
    assert!(output.status.success(), "{}", text(&output.stderr));
    text(&output.stdout)
}

#[test]
fn the_socket_and_sources_variables_are_the_options_by_other_means() {
    let help = help(&[
        ("MDMA_LIBRARY_SOCKET", "ipc:///tmp/lib.sock"),
        ("MDMA_PLAYBACK_SOCKET", "ipc:///tmp/pb.sock"),
        ("MDMA_SOURCES_DIR", "/tmp/sources"),
    ]);

    for expected in [
        r#"[env:MDMA_LIBRARY_SOCKET = "ipc:///tmp/lib.sock"]"#,
        r#"[env:MDMA_PLAYBACK_SOCKET = "ipc:///tmp/pb.sock"]"#,
        r#"[env:MDMA_SOURCES_DIR = "/tmp/sources"]"#,
    ] {
        assert!(help.contains(expected), "{expected} in {help}");
    }
}

#[test]
fn a_socket_variable_makes_the_services_local() {
    // With a socket given, `node show` has nothing to resolve: the services are local.
    for variable in ["MDMA_LIBRARY_SOCKET", "MDMA_PLAYBACK_SOCKET"] {
        let output = mdma(&["node", "show"], &[(variable, "ipc:///tmp/none.sock")]);
        let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
        assert!(output.status.success(), "{variable}: {stderr}");
        assert!(
            stdout.contains("Local services over IPC (no node)"),
            "{variable}: {stdout}"
        );
    }
}

#[test]
fn an_empty_mdma_node_is_unset() {
    // An empty MDMA_NODE must not be parsed as a node (that would be an invalid
    // MDMA_NODE error): with a socket given, the services are local.
    let output = mdma(
        &["node", "show"],
        &[
            ("MDMA_NODE", ""),
            ("MDMA_LIBRARY_SOCKET", "ipc:///tmp/none.sock"),
        ],
    );

    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(output.status.success(), "{stderr}");
    assert!(
        stdout.contains("Local services over IPC (no node)"),
        "{stdout}"
    );
}

#[test]
fn mdma_ssh_key_is_checked_when_the_command_line_is_parsed() {
    // A key that is not there is refused as a usage error (exit 2) before any scp runs.
    let dir = tempfile::tempdir().expect("temp dir");
    let zip = dir.path().join("tracks.zip");
    std::fs::write(&zip, b"PK\x03\x04").expect("write zip magic");

    let output = mdma(
        &["upload", zip.to_str().expect("utf-8 path")],
        &[("MDMA_SSH_KEY", "/nonexistent")],
    );

    let stderr = text(&output.stderr)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("file does not exist"), "{stderr}");
}

#[test]
fn mdma_node_is_the_node_unless_the_flag_names_another() {
    // MDMA_NODE is read apart from the option, so the flag and the variable can be told
    // apart: `node show` says which of them named the node.
    let by_env = mdma(&["node", "show"], &[("MDMA_NODE", "127.0.0.1:5555")]);
    let by_flag = mdma(
        &["--node", "127.0.0.1:5556", "node", "show"],
        &[("MDMA_NODE", "127.0.0.1:5555")],
    );

    let (env_out, env_err) = (text(&by_env.stdout), text(&by_env.stderr));
    assert!(by_env.status.success(), "{env_err}");
    assert!(env_out.contains("Port:   5555"), "{env_out}");
    assert!(
        env_out.contains("Source: MDMA_NODE environment variable"),
        "{env_out}"
    );
    let (flag_out, flag_err) = (text(&by_flag.stdout), text(&by_flag.stderr));
    assert!(by_flag.status.success(), "{flag_err}");
    assert!(flag_out.contains("Port:   5556"), "{flag_out}");
    assert!(flag_out.contains("Source: --node"), "{flag_out}");
}
