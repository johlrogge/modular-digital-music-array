//! The "Update mdma" action: after the TUI has given the terminal back, run
//! `mdma self-update` (which replaces `mdma` and `mdma-tui`), show what it said, wait for
//! Enter and start the TUI again, which is the new one when the update went through.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use color_eyre::eyre::eyre;
use mdma_client::NodeSpec;

/// The `mdma` installed next to the TUI at `tui`. The two are updated together, so this is
/// the one that matches.
pub fn mdma_beside(tui: &Path) -> PathBuf {
    tui.with_file_name("mdma")
}

/// The command that updates mdma from the TUI at `tui`: `mdma [--node NODE] self-update`.
/// The node the TUI was given by flag is the node to match; `MDMA_NODE` and the rest the
/// child finds in its environment, as the TUI did. A node the TUI found by itself (discovery,
/// the node cache) is not passed on: the child finds its own, which is normally the same.
pub fn update_command(tui: &Path, node: Option<&NodeSpec>) -> Command {
    let mut command = Command::new(mdma_beside(tui));
    if let Some(node) = node {
        command.arg("--node").arg(node.to_string());
    }
    command.arg("self-update");
    command
}

/// What to tell the user once the update has run, before asking for Enter.
pub fn summary(ran: &io::Result<ExitStatus>) -> String {
    match ran {
        Ok(status) if status.success() => "The update finished.".to_string(),
        Ok(status) => format!("The update did not finish ({status})."),
        Err(error) => format!("Could not run mdma to update: {error}."),
    }
}

/// Run the update, wait for Enter and start the TUI again with `args`. Returns only when it
/// could not be started again.
///
/// Ctrl-C while the update runs reaches this process too, and ends it, as it ends the
/// update. (Ignoring it here would make the update ignore it as well, since ignored
/// signals stay ignored across `exec`.)
pub fn update_and_restart(
    tui: &Path,
    node: Option<&NodeSpec>,
    args: Vec<OsString>,
) -> color_eyre::Result<()> {
    use std::os::unix::process::CommandExt;

    println!();
    let ran = update_command(tui, node).status();
    println!("\n{}", summary(&ran));
    println!("Press Enter to start mdma-tui again.");
    let mut line = String::new();
    // A closed stdin means nobody can answer: start again at once.
    let _ = io::stdin().read_line(&mut line);

    let error = Command::new(tui).args(args).exec();
    Err(eyre!(
        "could not start {} again: {error}; start mdma-tui yourself",
        tui.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    fn words(command: &Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn the_cli_is_the_mdma_next_to_the_tui() {
        assert_eq!(
            mdma_beside(Path::new("/Users/x/.local/bin/mdma-tui")),
            PathBuf::from("/Users/x/.local/bin/mdma")
        );
        assert_eq!(mdma_beside(Path::new("mdma-tui")), PathBuf::from("mdma"));
    }

    #[test]
    fn the_update_runs_self_update_of_the_cli_next_to_the_tui() {
        let command = update_command(Path::new("/opt/mdma/bin/mdma-tui"), None);
        assert_eq!(command.get_program(), "/opt/mdma/bin/mdma");
        assert_eq!(words(&command), ["self-update"]);
    }

    #[test]
    fn the_node_flag_the_tui_was_given_is_passed_on() {
        let node: NodeSpec = "mdma-stage.local:5555".parse().unwrap();
        let command = update_command(Path::new("/opt/mdma/bin/mdma-tui"), Some(&node));
        assert_eq!(
            words(&command),
            ["--node", "mdma-stage.local:5555", "self-update"]
        );
    }

    #[test]
    fn the_summary_says_whether_the_update_went_through() {
        let ok = summary(&Ok(ExitStatus::from_raw(0)));
        let failed = summary(&Ok(ExitStatus::from_raw(1 << 8)));
        let missing = summary(&Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no such file",
        )));
        assert!(ok.contains("finished"), "{ok}");
        assert!(failed.contains("did not finish"), "{failed}");
        assert!(missing.contains("Could not run mdma"), "{missing}");
        assert!(missing.contains("no such file"), "{missing}");
    }
}
