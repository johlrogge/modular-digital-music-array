// bases/beacon/src/update.rs
//! Beacon self-update functionality
//!
//! Provides the ability for beacon to update itself from the package repository
//! and restart the service. This enables rapid iteration during development.
//!
//! The update covers `beacon` and every installed package that ships a node profile
//! (ADR-071): a profile changes with its project, not with the beacon, and the unversioned
//! dependency alone would never pull a newer one. Those packages are found from the files
//! they own in the profiles directory, so the beacon names none of them.

use crate::error::{BeaconError, Result};
use crate::network_fallback::{CmdOutput, Host, SystemHost};
use node_profile::PackageName;
use std::path::{Path, PathBuf};
use tracing::{error, info};

/// The beacon's own package.
const BEACON_PACKAGE: &str = "beacon";

/// Update beacon and the installed node profiles from the package repository, then restart
/// the beacon service.
///
/// All output is emitted via tracing; svlogd writes it to disk and the SSE
/// `/stream` endpoint tails the file.
pub async fn update_beacon_from_repo(profiles_dir: PathBuf) -> Result<()> {
    tokio::task::spawn_blocking(move || update_with(&SystemHost, &profiles_dir))
        .await
        .map_err(|e| BeaconError::Installation(format!("update task failed: {e}")))?
}

/// Run one xbps (or sv) command; a command that cannot be started is an error.
fn run(host: &impl Host, program: &str, args: &[&str]) -> Result<CmdOutput> {
    host.run(program, args)
        .map_err(|e| BeaconError::Installation(format!("Failed to run {program}: {e}")))
}

/// The update, with every command going through `host`.
pub(crate) fn update_with(host: &impl Host, profiles_dir: &Path) -> Result<()> {
    info!("Starting beacon update...");

    // Step 1: Sync repository
    info!("Syncing package repository...");
    let sync = run(host, "xbps-install", &["-S"])?;
    if !sync.success() {
        error!(
            "Repository sync failed. stdout: {}, stderr: {}",
            sync.stdout, sync.stderr
        );
        return Err(BeaconError::Installation(format!(
            "Repo sync failed: {}",
            sync.stderr
        )));
    }
    info!("Repository synced");

    // Step 2: Update xbps itself first (required before other updates)
    info!("Updating xbps package manager...");
    let xbps_update = run(host, "xbps-install", &["-uy", "xbps"])?;
    if !xbps_update.success()
        && !xbps_update.stderr.contains("up to date")
        && !xbps_update.stdout.contains("up to date")
    {
        error!("xbps update issue: {}", xbps_update.stderr);
    }
    info!("xbps updated");

    // Step 3: What to update: beacon and the packages owning a node profile
    let targets = update_targets(host, profiles_dir)?;
    let names: Vec<&str> = targets.iter().map(PackageName::as_str).collect();
    info!("Checking for updates of {}...", names.join(", "));

    // Step 4: Check what would be updated (dry run)
    let check_args: Vec<&str> = ["-n", "-u"]
        .into_iter()
        .chain(names.iter().copied())
        .collect();
    let check = run(host, "xbps-install", &check_args)?;
    info!("Update check output: {}", check.stdout);
    match classify_dry_run(check.success(), &check.stdout, &check.stderr, &targets) {
        DryRunOutcome::UpdateAvailable(lines) => {
            for line in lines {
                info!("Update available: {}", line);
            }
        }
        DryRunOutcome::UpToDate => {
            info!("Already at latest version");
            return Ok(());
        }
        DryRunOutcome::Failed(stderr) => {
            error!("Update check failed: {}", stderr);
            return Err(BeaconError::Installation(format!(
                "Update check failed: {}",
                stderr
            )));
        }
    }

    // Step 5: Update the packages
    info!("Updating {}...", names.join(", "));
    let update_args: Vec<&str> = ["-uy"].into_iter().chain(names.iter().copied()).collect();
    let update = run(host, "xbps-install", &update_args)?;
    info!("Update stdout: {}", update.stdout);
    if !update.stderr.is_empty() {
        info!("Update stderr: {}", update.stderr);
    }
    if !update.success() {
        error!("Update failed: {}", update.stderr);
        return Err(BeaconError::Installation(format!(
            "Update failed: {}",
            update.stderr
        )));
    }
    info!("Packages updated");

    // Step 6: Restart beacon service
    info!("Restarting beacon service...");
    // Note: This will kill our own process, so we might not see the response
    let restart = run(host, "sv", &["restart", BEACON_PACKAGE])?;
    if !restart.success() {
        info!(
            "Restart command returned non-zero: stdout: {}, stderr: {}",
            restart.stdout, restart.stderr
        );
    }

    info!("Beacon updated successfully!");
    info!("Service is restarting...");
    info!("Page will reload automatically in 3 seconds");
    Ok(())
}

/// `beacon`, then every installed package that owns a file in `profiles_dir` (by name).
fn update_targets(host: &impl Host, profiles_dir: &Path) -> Result<Vec<PackageName>> {
    let pattern = format!("{}/*", profiles_dir.display());
    let owners = run(host, "xbps-query", &["-o", &pattern])?;
    if !owners.success() {
        return Err(BeaconError::Installation(format!(
            "Cannot find the packages of the node profiles in {}: {}",
            profiles_dir.display(),
            owners.stderr.trim()
        )));
    }
    let mut targets = vec![PackageName::new(BEACON_PACKAGE).expect("a valid package name")];
    for owner in profile_owners(&owners.stdout).map_err(BeaconError::Installation)? {
        if !targets.contains(&owner) {
            targets.push(owner);
        }
    }
    Ok(targets)
}

/// The packages named in `xbps-query -o` output, `<pkgver>: <file> (<type>)` per line, sorted
/// and without repeats. A line that is not of that shape is an error, never skipped.
fn profile_owners(stdout: &str) -> std::result::Result<Vec<PackageName>, String> {
    let mut owners = Vec::new();
    for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
        let name = line
            .split_once(": ")
            .and_then(|(pkgver, _)| pkgname_of(pkgver))
            .ok_or_else(|| format!("unexpected xbps-query -o line: {line}"))?;
        let name = PackageName::new(name).map_err(|e| e.to_string())?;
        if !owners.contains(&name) {
            owners.push(name);
        }
    }
    owners.sort();
    Ok(owners)
}

/// The package name of a pkgver: `home-profile-1.0.2_1` -> `home-profile`.
fn pkgname_of(pkgver: &str) -> Option<&str> {
    let (name, version) = pkgver.rsplit_once('-')?;
    let has_revision = version.rsplit_once('_').is_some_and(|(v, rev)| {
        !v.is_empty() && !rev.is_empty() && rev.chars().all(|c| c.is_ascii_digit())
    });
    (!name.is_empty() && has_revision).then_some(name)
}

/// Get current beacon version from Cargo package metadata
pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Get git commit hash (with -dirty suffix if uncommitted changes)
pub fn git_hash() -> &'static str {
    env!("BUILD_GIT_HASH")
}

/// Get build timestamp
pub fn build_timestamp() -> &'static str {
    env!("BUILD_TIMESTAMP")
}

/// Get full version string including git hash
/// Format: "0.3.1 (abc1234)" or "0.3.1 (abc1234-dirty)"
pub fn full_version() -> String {
    format!("{} ({})", current_version(), git_hash())
}

/// Result of interpreting a `xbps-install -n -u <targets>` dry run
#[derive(Debug, PartialEq, Eq)]
pub enum DryRunOutcome {
    /// xbps wants to update one or more of the targets; carries their output lines
    UpdateAvailable(Vec<String>),
    /// xbps succeeded and has nothing to do for the targets
    UpToDate,
    /// xbps failed (non-zero exit, package not found, unresolved deps); carries stderr
    Failed(String),
}

/// Classify the result of a `xbps-install -n -u <targets>` dry run.
pub fn classify_dry_run(
    status_success: bool,
    stdout: &str,
    stderr: &str,
    targets: &[PackageName],
) -> DryRunOutcome {
    if !status_success || stderr.contains("not found") || stderr.contains("MISSING:") {
        let message = if !stderr.trim().is_empty() {
            stderr.to_string()
        } else if !stdout.trim().is_empty() {
            stdout.trim().to_string()
        } else {
            "xbps-install exited with an error".to_string()
        };
        return DryRunOutcome::Failed(message);
    }

    let lines: Vec<String> = stdout
        .lines()
        .filter(|line| is_target_transaction_line(line, targets))
        .map(|line| line.trim().to_string())
        .collect();
    if lines.is_empty() {
        DryRunOutcome::UpToDate
    } else {
        DryRunOutcome::UpdateAvailable(lines)
    }
}

/// True for a transaction line like `beacon-0.27.1_1 update aarch64 <url> 1 2`: the first
/// field is the pkgver of one of the targets and the second is `update` or `install`.
fn is_target_transaction_line(line: &str, targets: &[PackageName]) -> bool {
    let mut fields = line.split_whitespace();
    let is_target = fields
        .next()
        .and_then(pkgname_of)
        .is_some_and(|name| targets.iter().any(|t| t.as_str() == name));
    is_target && matches!(fields.next(), Some("update" | "install"))
}

#[cfg(test)]
mod tests {
    use super::{classify_dry_run, pkgname_of, profile_owners, update_with, DryRunOutcome};
    use crate::block_devices::ScannedDrive;
    use crate::network_fallback::{CmdOutput, Host};
    use node_profile::PackageName;
    use rstest::rstest;
    use std::cell::RefCell;
    use std::path::Path;

    fn targets() -> Vec<PackageName> {
        ["beacon", "mdma-node-profile"]
            .map(|p| PackageName::new(p).unwrap())
            .to_vec()
    }

    #[rstest]
    #[case::update_available(
        true,
        "beacon-0.27.0_1 update aarch64 https://example.org/aarch64 123 456\n",
        "",
        DryRunOutcome::UpdateAvailable(vec![
            "beacon-0.27.0_1 update aarch64 https://example.org/aarch64 123 456".to_string()
        ])
    )]
    #[case::profile_only(
        true,
        "mdma-node-profile-0.68.0_1 update noarch https://example.org/aarch64 1 2\n",
        "",
        DryRunOutcome::UpdateAvailable(vec![
            "mdma-node-profile-0.68.0_1 update noarch https://example.org/aarch64 1 2".to_string()
        ])
    )]
    #[case::both(
        true,
        "beacon-0.68.0_1 update aarch64 u 1 2\nmdma-node-profile-0.68.0_1 update aarch64 u 1 2\n",
        "",
        DryRunOutcome::UpdateAvailable(vec![
            "beacon-0.68.0_1 update aarch64 u 1 2".to_string(),
            "mdma-node-profile-0.68.0_1 update aarch64 u 1 2".to_string()
        ])
    )]
    #[case::up_to_date_message(
        true,
        "Package 'mdma-node-profile' is up to date.\n",
        "",
        DryRunOutcome::UpToDate
    )]
    #[case::other_package_with_a_target_prefix(
        true,
        "beacon-extra-1.0_1 update aarch64 u 1 2\n",
        "",
        DryRunOutcome::UpToDate
    )]
    #[case::empty_success(true, "", "", DryRunOutcome::UpToDate)]
    #[case::not_found(
        false,
        "",
        "ERROR: Package 'beacon' not found in repository pool.\n",
        DryRunOutcome::Failed("ERROR: Package 'beacon' not found in repository pool.\n".to_string())
    )]
    #[case::not_found_exit_zero(
        true,
        "",
        "ERROR: Package 'beacon' not found in repository pool.\n",
        DryRunOutcome::Failed("ERROR: Package 'beacon' not found in repository pool.\n".to_string())
    )]
    #[case::missing_dependency(
        false,
        "",
        "MISSING: avahi-daemon>=0\nERROR: Transaction aborted due to unresolved dependencies.\n",
        DryRunOutcome::Failed(
            "MISSING: avahi-daemon>=0\nERROR: Transaction aborted due to unresolved dependencies.\n"
                .to_string()
        )
    )]
    #[case::multi_line_beacon_after_other(
        true,
        "avahi-0.8_2 install aarch64 https://example.org/aarch64 1 2\nbeacon-0.27.1_1 update aarch64 https://johlrogge.github.io/modular-digital-music-array/aarch64 1 2\n",
        "",
        DryRunOutcome::UpdateAvailable(vec![
            "beacon-0.27.1_1 update aarch64 https://johlrogge.github.io/modular-digital-music-array/aarch64 1 2".to_string()
        ])
    )]
    #[case::other_package_with_beacon_in_url(
        true,
        "avahi-0.8_2 update aarch64 https://example.org/beacon/aarch64 1 2\n",
        "",
        DryRunOutcome::UpToDate
    )]
    #[case::failure_message_from_stdout(
        false,
        "ERROR: something went wrong\n",
        "",
        DryRunOutcome::Failed("ERROR: something went wrong".to_string())
    )]
    #[case::failure_without_any_output(
        false,
        "",
        "  \n",
        DryRunOutcome::Failed("xbps-install exited with an error".to_string())
    )]
    fn classifies_dry_run(
        #[case] success: bool,
        #[case] stdout: &str,
        #[case] stderr: &str,
        #[case] expected: DryRunOutcome,
    ) {
        assert_eq!(
            classify_dry_run(success, stdout, stderr, &targets()),
            expected
        );
    }

    #[test]
    fn current_version() {
        let version = super::current_version();
        assert!(!version.is_empty());
        println!("Current beacon version: {}", version);
    }

    #[test]
    fn pkgname_of_strips_version_and_revision() {
        assert_eq!(
            pkgname_of("mdma-node-profile-0.67.1_1"),
            Some("mdma-node-profile")
        );
        assert_eq!(pkgname_of("beacon-0.27.1_12"), Some("beacon"));
        assert_eq!(pkgname_of("beacon"), None);
        assert_eq!(pkgname_of("beacon-0.27.1"), None);
        assert_eq!(pkgname_of("beacon-0.27.1_"), None);
    }

    #[test]
    fn profile_owners_come_from_the_xbps_query_lines() {
        let stdout = "mdma-node-profile-0.67.1_1: /usr/share/beacon/profiles.d/mdma.toml (regular file)\n\
                      home-profile-1.0_2: /usr/share/beacon/profiles.d/home.toml (regular file)\n\
                      mdma-node-profile-0.67.1_1: /usr/share/beacon/profiles.d/extra.toml (regular file)\n";
        assert_eq!(
            profile_owners(stdout).unwrap(),
            ["home-profile", "mdma-node-profile"].map(|p| PackageName::new(p).unwrap())
        );
        assert_eq!(profile_owners("").unwrap(), []);
        assert!(profile_owners("garbage\n").is_err());
    }

    /// xbps and sv as the update sees them: answers by command line, and every call recorded.
    struct FakeXbps {
        answers: Vec<(&'static str, CmdOutput)>,
        calls: RefCell<Vec<String>>,
    }

    fn ok(stdout: &str) -> CmdOutput {
        CmdOutput {
            code: Some(0),
            stdout: stdout.to_string(),
            stderr: String::new(),
        }
    }

    impl FakeXbps {
        fn new(answers: Vec<(&'static str, CmdOutput)>) -> Self {
            FakeXbps {
                answers,
                calls: RefCell::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.borrow().clone()
        }
    }

    impl Host for FakeXbps {
        fn sleep(&self, _: std::time::Duration) {}

        fn scan_nvme_drives(&self) -> Result<Vec<ScannedDrive>, String> {
            Err("the update scans no drives".into())
        }

        fn run(&self, program: &str, args: &[&str]) -> std::io::Result<CmdOutput> {
            let call = std::iter::once(program)
                .chain(args.iter().copied())
                .collect::<Vec<_>>()
                .join(" ");
            self.calls.borrow_mut().push(call.clone());
            Ok(self
                .answers
                .iter()
                .find(|(line, _)| *line == call)
                .map(|(_, out)| out.clone())
                .unwrap_or_else(|| ok("")))
        }
    }

    const OWNERS: &str = "xbps-query -o /usr/share/beacon/profiles.d/*";
    const OWNED: &str =
        "mdma-node-profile-0.67.1_1: /usr/share/beacon/profiles.d/mdma.toml (regular file)\n";
    const DIR: &str = "/usr/share/beacon/profiles.d";

    #[test]
    fn a_profile_only_update_is_noticed_and_installed() {
        let xbps = FakeXbps::new(vec![
            (OWNERS, ok(OWNED)),
            (
                "xbps-install -n -u beacon mdma-node-profile",
                ok("mdma-node-profile-0.68.0_1 update aarch64 u 1 2\n"),
            ),
        ]);
        update_with(&xbps, Path::new(DIR)).expect("update");
        let calls = xbps.calls();
        assert!(
            calls.contains(&"xbps-install -uy beacon mdma-node-profile".to_string()),
            "{calls:?}"
        );
        assert_eq!(calls.last().map(String::as_str), Some("sv restart beacon"));
    }

    #[test]
    fn nothing_to_update_installs_nothing() {
        let xbps = FakeXbps::new(vec![(OWNERS, ok(OWNED))]);
        update_with(&xbps, Path::new(DIR)).expect("update");
        let calls = xbps.calls();
        assert!(
            calls.contains(&"xbps-install -n -u beacon mdma-node-profile".to_string()),
            "{calls:?}"
        );
        assert!(
            !calls
                .iter()
                .any(|c| c.starts_with("xbps-install -uy beacon")),
            "{calls:?}"
        );
        assert!(!calls.iter().any(|c| c.starts_with("sv ")), "{calls:?}");
    }

    #[test]
    fn without_a_profile_package_only_beacon_is_updated() {
        let xbps = FakeXbps::new(vec![(
            "xbps-install -n -u beacon",
            ok("beacon-0.68.0_1 update aarch64 u 1 2\n"),
        )]);
        update_with(&xbps, Path::new(DIR)).expect("update");
        assert!(xbps
            .calls()
            .contains(&"xbps-install -uy beacon".to_string()));
    }

    #[test]
    fn a_failed_owner_query_stops_the_update() {
        let xbps = FakeXbps::new(vec![(
            OWNERS,
            CmdOutput {
                code: Some(1),
                stdout: String::new(),
                stderr: "pkgdb unreadable".into(),
            },
        )]);
        let err = update_with(&xbps, Path::new(DIR)).unwrap_err();
        assert!(err.to_string().contains("pkgdb unreadable"), "{err}");
        assert!(!xbps.calls().iter().any(|c| c.contains("-uy beacon")));
    }
}
