//! Package management via xbps

use crate::types::PackageName;
use std::process::Stdio;
use thiserror::Error;
use tokio::process::Command;

#[derive(Debug, Error)]
pub enum PackageError {
    #[error("command failed: {0}")]
    CommandFailed(String),

    #[error("an update is already running")]
    UpdateRunning,

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

/// Information about an installed package
#[derive(Debug, Clone, serde::Serialize)]
pub struct InstalledPackage {
    pub name: PackageName,
    pub version: String,
}

/// Information about an available update
#[derive(Debug, Clone, serde::Serialize)]
pub struct AvailableUpdate {
    pub name: PackageName,
    pub current_version: String,
    pub new_version: String,
}

/// Split `name-version` at the last hyphen that is followed by a digit; only MDMA packages
/// (a valid `PackageName`) come out.
fn mdma_name_version(name_version: &str) -> Option<(PackageName, &str)> {
    let idx = find_version_split(name_version)?;
    let name = PackageName::new(&name_version[..idx]).ok()?;
    Some((name, &name_version[idx + 1..]))
}

/// The MDMA packages in the output of `xbps-query -l`.
fn parse_installed(stdout: &str) -> Vec<InstalledPackage> {
    stdout
        .lines()
        .filter_map(|line| {
            // Format: "ii package-name-version description"; only installed (ii) packages count,
            // as in the helper
            let mut fields = line.split_whitespace();
            if fields.next()? != "ii" {
                return None;
            }
            let name_version = fields.next()?;
            let (name, version) = mdma_name_version(name_version)?;
            Some(InstalledPackage {
                name,
                version: version.to_string(),
            })
        })
        .collect()
}

/// List all installed MDMA packages
pub async fn list_installed() -> Result<Vec<InstalledPackage>, PackageError> {
    let output = Command::new("xbps-query")
        .args(["-l"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(PackageError::CommandFailed(format!(
            "xbps-query -l failed: {}",
            stderr
        )));
    }

    Ok(parse_installed(&String::from_utf8_lossy(&output.stdout)))
}

/// Find the split point between package name and version
/// Returns the index of the hyphen before the version
fn find_version_split(s: &str) -> Option<usize> {
    // Version typically starts with a digit after a hyphen
    // Find the last hyphen followed by a digit
    let mut last_split = None;
    let chars: Vec<char> = s.chars().collect();
    for i in 0..chars.len().saturating_sub(1) {
        if chars[i] == '-' && chars[i + 1].is_ascii_digit() {
            last_split = Some(i);
        }
    }
    last_split
}

/// The root-owned helper (shipped by the mdma-console package) through which every privileged
/// package operation goes. The console runs as the unprivileged `mdma` user; the sudoers drop-in
/// shipped with the package allows exactly this one path without a password. The helper validates
/// its arguments itself.
const HELPER: &str = "/usr/libexec/mdma/mdma-pkg";

/// Where the helper keeps the status and the log of the last update-all. World-readable, so the
/// console reads them without sudo.
const UPDATE_DIR: &str = "/var/log/mdma-update";

/// The helper's lock file: held (flock) for as long as an update runs.
const UPDATE_LOCK: &str = "/run/mdma-pkg.lock";

/// How many lines of the log go to the page.
const LOG_TAIL_LINES: usize = 15;

/// The helper's exit code for "an update is already running".
const EXIT_UPDATE_RUNNING: i32 = 3;

/// Run `sudo -n HELPER <args>`; the helper's exit code, stdout and stderr come back as they are.
async fn run_helper(args: &[&str]) -> Result<std::process::Output, PackageError> {
    Ok(Command::new("sudo")
        .arg("-n")
        .arg(HELPER)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await?)
}

/// A step that must succeed: anything but exit code 0 is an error carrying what the command said.
/// A failed sync is an error, never "no updates" read from a stale index.
fn require_success(what: &str, code: Option<i32>, stderr: &str) -> Result<(), PackageError> {
    if code == Some(0) {
        return Ok(());
    }
    let said = stderr.trim();
    let said = if said.is_empty() {
        "no output".to_string()
    } else {
        said.to_string()
    };
    Err(PackageError::CommandFailed(format!(
        "{what} failed ({}): {said}",
        code.map_or("killed by a signal".to_string(), |c| format!("exit {c}"))
    )))
}

/// The result of listing updates: exit code 17 from `xbps-install -un` means "nothing to do",
/// which is fine; any other failure is an error.
fn list_updates_outcome(
    code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> Result<Vec<AvailableUpdate>, PackageError> {
    if code != Some(17) {
        require_success("listing updates", code, stderr)?;
    }
    Ok(parse_updates(stdout))
}

/// The updates the local index knows of, without syncing it first.
pub async fn list_updates() -> Result<Vec<AvailableUpdate>, PackageError> {
    let output = run_helper(&["list-updates"]).await?;
    list_updates_outcome(
        output.status.code(),
        &String::from_utf8_lossy(&output.stdout),
        &String::from_utf8_lossy(&output.stderr),
    )
}

/// Check for available updates for MDMA packages. Syncs the index first; if that fails (or
/// listing fails) the error goes to the caller, never an empty list.
pub async fn check_updates() -> Result<Vec<AvailableUpdate>, PackageError> {
    let sync = run_helper(&["sync"]).await?;
    require_success(
        "syncing the package index",
        sync.status.code(),
        &String::from_utf8_lossy(&sync.stderr),
    )?;
    list_updates().await
}

/// The MDMA updates in the output of `xbps-install -un`.
fn parse_updates(stdout: &str) -> Vec<AvailableUpdate> {
    stdout
        .lines()
        .filter_map(|line| {
            // Format: "name-newversion update arch (current-version -> new-version)"
            // or: "name-version download ..."
            if !line.contains("update") {
                return None;
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() < 4 {
                return None;
            }
            let (name, new_version) = mdma_name_version(parts[0])?;
            // Try to extract current version from parentheses
            let current = line
                .find('(')
                .and_then(|start| {
                    line[start..]
                        .find(" ->")
                        .map(|end| line[start + 1..start + end].trim().to_string())
                })
                .unwrap_or_else(|| "?".to_string());
            Some(AvailableUpdate {
                name,
                current_version: current,
                new_version: new_version.to_string(),
            })
        })
        .collect()
}

/// What starting the update of all packages came to: exit code 3 means one is already running.
fn update_start_outcome(code: Option<i32>, stderr: &str) -> Result<(), PackageError> {
    if code == Some(EXIT_UPDATE_RUNNING) {
        return Err(PackageError::UpdateRunning);
    }
    require_success("starting the update", code, stderr)
}

/// Start updating all installed MDMA packages in one transaction and return as soon as it is
/// started. The helper takes the list of packages itself; nothing from the caller reaches it.
///
/// The helper runs `xbps-install` detached (own session, output in
/// `/var/log/mdma-update/all.log`, no pipe back to this process, exit code in `all.status`), so
/// the update survives this console being restarted halfway, which is what updating
/// `mdma-console` does.
///
/// Restart owner: the package's INSTALL script restarts its own service on upgrade (every
/// `void-packages/srcpkgs/*/INSTALL` does). This module therefore never restarts a service, and
/// the helper has no `restart` subcommand: a second restart would kill the service again right
/// after the first brought it back. The console has no standalone restart button.
pub async fn update_all() -> Result<(), PackageError> {
    let output = run_helper(&["update-all"]).await?;
    update_start_outcome(
        output.status.code(),
        &String::from_utf8_lossy(&output.stderr),
    )?;
    tracing::info!("Update of all packages started");
    Ok(())
}

/// How the last update-all stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateState {
    Running,
    Ok,
    Failed,
}

/// The last update-all: its state, exit code (once it ended) and the end of its log.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LastUpdate {
    pub state: UpdateState,
    pub code: Option<i32>,
    pub log_tail: Vec<String>,
}

/// The last `n` lines of `log`.
fn tail_lines(log: &str, n: usize) -> Vec<String> {
    let mut lines: Vec<String> = log.lines().rev().take(n).map(str::to_string).collect();
    lines.reverse();
    lines
}

/// The last update from the content of `all.status` (None: no update has run), `all.log` and
/// whether an update still holds the helper's lock. `running` is running, `0` is ok, any other
/// number is a failure with that code, and anything else is a failure without one. `running`
/// with nobody holding the lock is an update that was interrupted (reboot or crash): a failure
/// without a code.
fn last_update_from(status: Option<&str>, log: &str, lock_held: bool) -> Option<LastUpdate> {
    let status = status?.trim();
    let (state, code) = match status {
        "running" if lock_held => (UpdateState::Running, None),
        "running" => (UpdateState::Failed, None),
        s => match s.parse::<i32>() {
            Ok(0) => (UpdateState::Ok, Some(0)),
            Ok(c) => (UpdateState::Failed, Some(c)),
            Err(_) => (UpdateState::Failed, None),
        },
    };
    Some(LastUpdate {
        state,
        code,
        log_tail: tail_lines(log, LOG_TAIL_LINES),
    })
}

/// Whether an update holds the helper's lock. The helper's update (and what it started) keeps an
/// exclusive flock on the lock file; a shared lock that cannot be taken means it is still there.
/// No lock file, or a lock that is free, means no update is running. Any other trouble reading
/// the lock counts as held, so nothing is called interrupted on a guess.
fn update_lock_held() -> bool {
    let Ok(file) = std::fs::File::open(UPDATE_LOCK) else {
        return false;
    };
    file.try_lock_shared().is_err()
}

/// The last update-all, read from the helper's files (readable without sudo).
pub async fn last_update() -> Option<LastUpdate> {
    let status = tokio::fs::read_to_string(format!("{UPDATE_DIR}/all.status"))
        .await
        .ok()?;
    let log = tokio::fs::read_to_string(format!("{UPDATE_DIR}/all.log"))
        .await
        .unwrap_or_default();
    let lock_held = tokio::task::spawn_blocking(update_lock_held)
        .await
        .unwrap_or(true);
    last_update_from(Some(&status), &log, lock_held)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    #[rstest]
    #[case("mdma-console-0.1.3", Some(12))]
    #[case("beacon-0.5.3", Some(6))]
    #[case("mdma-library-0.1.0_1", Some(12))]
    fn version_split(#[case] input: &str, #[case] expected: Option<usize>) {
        assert_eq!(find_version_split(input), expected);
    }

    #[test]
    fn a_failed_sync_is_an_error_not_zero_updates() {
        let err = require_success(
            "syncing the package index",
            Some(1),
            "xbps-install: failed to open /var/db/xbps: Permission denied\n",
        )
        .unwrap_err();
        let said = err.to_string();
        assert!(
            said.contains("syncing the package index failed (exit 1)"),
            "{said}"
        );
        assert!(said.contains("Permission denied"), "{said}");
    }

    #[test]
    fn a_silent_failure_still_says_so() {
        let said = require_success("sync", None, "").unwrap_err().to_string();
        assert!(said.contains("killed by a signal"), "{said}");
        assert!(said.contains("no output"), "{said}");
    }

    #[test]
    fn a_successful_step_is_ok() {
        assert!(require_success("sync", Some(0), "").is_ok());
    }

    #[test]
    fn a_failed_listing_is_an_error_even_with_output() {
        let out = "mdma-library-0.2.0_1 update aarch64 https://x (0.1.0_1 -> 0.2.0_1)\n";
        assert!(list_updates_outcome(Some(1), out, "boom").is_err());
        assert!(list_updates_outcome(None, out, "").is_err());
    }

    #[test]
    fn exit_17_is_nothing_to_do() {
        let updates = list_updates_outcome(Some(17), "", "").unwrap();
        assert!(updates.is_empty());
    }

    #[test]
    fn a_listing_yields_the_mdma_updates_only() {
        let out = "\
mdma-library-0.2.0_1 update aarch64 https://x/y 1MB (0.1.0_1 -> 0.2.0_1)
vim-9.0_1 update aarch64 https://x/y 1MB (8.0_1 -> 9.0_1)
beacon-0.6.0_1 update aarch64 https://x/y 1MB (0.5.3_1 -> 0.6.0_1)
";
        let updates = list_updates_outcome(Some(0), out, "").unwrap();
        let names: Vec<_> = updates.iter().map(|u| u.name.to_string()).collect();
        assert_eq!(names, ["mdma-library", "beacon"]);
        assert_eq!(updates[0].new_version, "0.2.0_1");
        assert_eq!(updates[0].current_version, "0.1.0_1");
    }

    #[test]
    fn installed_packages_are_the_mdma_ones_with_their_versions() {
        let out = "\
ii base-system-0.114_1 Void Linux base system meta package
ii mdma-library-0.43.0_1 MDMA library
ii mdma-909-0.0.9_1 MDMA 909
ii beacon-0.43.0_1 Beacon
ii mdma-Bad-1.0_1 not a valid name
";
        let found: Vec<_> = parse_installed(out)
            .into_iter()
            .map(|p| (p.name.to_string(), p.version))
            .collect();
        assert_eq!(
            found,
            [
                ("mdma-library".to_string(), "0.43.0_1".to_string()),
                ("mdma-909".to_string(), "0.0.9_1".to_string()),
                ("beacon".to_string(), "0.43.0_1".to_string()),
            ]
        );
    }

    #[test]
    fn exit_3_means_an_update_is_already_running() {
        let err =
            update_start_outcome(Some(3), "mdma-pkg: an update is already running\n").unwrap_err();
        assert!(matches!(err, PackageError::UpdateRunning));
        assert_eq!(err.to_string(), "an update is already running");
    }

    #[test]
    fn a_start_that_fails_otherwise_says_what_the_helper_said() {
        let said = update_start_outcome(Some(1), "sudo: a password is required")
            .unwrap_err()
            .to_string();
        assert!(said.contains("a password is required"), "{said}");
        assert!(update_start_outcome(Some(0), "").is_ok());
    }

    #[test]
    fn no_status_file_is_no_update_yet() {
        assert_eq!(last_update_from(None, "old log", true), None);
        assert_eq!(last_update_from(None, "old log", false), None);
    }

    #[test]
    fn running_with_nobody_holding_the_lock_was_interrupted() {
        let last = last_update_from(Some("running\n"), "a\n", false).unwrap();
        assert_eq!((last.state, last.code), (UpdateState::Failed, None));
        assert_eq!(last.log_tail, ["a"]);
    }

    #[test]
    fn running_with_the_lock_held_is_running() {
        let last = last_update_from(Some("running\n"), "", true).unwrap();
        assert_eq!((last.state, last.code), (UpdateState::Running, None));
    }

    #[rstest]
    #[case("0", UpdateState::Ok)]
    #[case("1", UpdateState::Failed)]
    fn an_ended_update_does_not_depend_on_the_lock(
        #[case] status: &str,
        #[case] state: UpdateState,
    ) {
        for held in [true, false] {
            assert_eq!(
                last_update_from(Some(status), "", held).unwrap().state,
                state
            );
        }
    }

    #[test]
    fn only_installed_packages_count_not_half_installed_ones() {
        let out = "\
uu mdma-library-0.43.0_1 unpacked
hi mdma-audio-0.43.0_1 half-installed
ii mdma-gateway-0.43.0_1 MDMA gateway
";
        let found: Vec<_> = parse_installed(out)
            .into_iter()
            .map(|p| p.name.to_string())
            .collect();
        assert_eq!(found, ["mdma-gateway"]);
    }

    #[rstest]
    #[case("running\n", UpdateState::Running, None)]
    #[case("0\n", UpdateState::Ok, Some(0))]
    #[case("1", UpdateState::Failed, Some(1))]
    #[case("99\n", UpdateState::Failed, Some(99))]
    #[case("garbage", UpdateState::Failed, None)]
    #[case("", UpdateState::Failed, None)]
    fn the_status_file_says_how_the_last_update_stands(
        #[case] status: &str,
        #[case] state: UpdateState,
        #[case] code: Option<i32>,
    ) {
        let last = last_update_from(Some(status), "a\nb\n", true).unwrap();
        assert_eq!((last.state, last.code), (state, code));
        assert_eq!(last.log_tail, ["a", "b"]);
    }

    #[test]
    fn the_log_tail_is_the_last_lines_in_order() {
        let log: String = (1..=40).map(|n| format!("line {n}\n")).collect();
        let tail = tail_lines(&log, 15);
        assert_eq!(tail.len(), 15);
        assert_eq!(tail.first().unwrap(), "line 26");
        assert_eq!(tail.last().unwrap(), "line 40");
        assert_eq!(tail_lines("", 15), Vec::<String>::new());
    }

    #[test]
    fn the_last_update_serialises_with_a_lowercase_state() {
        let last = last_update_from(Some("2"), "boom", true).unwrap();
        assert_eq!(
            serde_json::to_value(last).unwrap(),
            serde_json::json!({"state": "failed", "code": 2, "log_tail": ["boom"]})
        );
    }
}
