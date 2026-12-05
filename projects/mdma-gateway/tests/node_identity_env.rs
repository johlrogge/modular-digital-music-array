//! `MDMA_NODE_ID` and `MDMA_NODE_NAME` stand in for `--node-id` and `--node-name`.
//!
//! Run on the real binary with the variables given to the child only: the test process
//! never sets one, so no other test can see it.
#![cfg(unix)]

use std::process::Command;

fn help(env: &[(&str, &str)]) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mdma-gateway"));
    command
        .arg("--help")
        .env_remove("MDMA_NODE_ID")
        .env_remove("MDMA_NODE_NAME");
    for (name, value) in env {
        command.env(name, value);
    }
    let output = command.output().expect("ran mdma-gateway");
    assert!(output.status.success(), "{output:?}");
    // clap wraps long lines: compare the words.
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn the_variables_give_the_node_identity_options() {
    let text = help(&[("MDMA_NODE_ID", "mdma-stage"), ("MDMA_NODE_NAME", "Stage")]);

    assert!(text.contains("[env: MDMA_NODE_ID=mdma-stage]"), "{text}");
    assert!(text.contains("[env: MDMA_NODE_NAME=Stage]"), "{text}");
}
