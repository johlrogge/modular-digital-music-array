//! Package management via xbps

use crate::types::PackageName;
use std::collections::HashMap;
use std::process::Stdio;
use thiserror::Error;
use tokio::process::Command;

#[derive(Debug, Error)]
pub enum PackageError {
    #[error("command failed: {0}")]
    CommandFailed(String),

    #[error("an update is already running")]
    UpdateRunning,

    /// The helper refused the request (exit 2), saying why.
    #[error("{0}")]
    Refused(String),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

/// Information about an installed package
#[derive(Debug, Clone, serde::Serialize)]
pub struct InstalledPackage {
    pub name: PackageName,
    pub version: String,
    /// Tagged `mdma-plugin` (see `is_optional`); only `list_installed` marks it.
    pub optional: bool,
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

/// The MDMA packages in the output of `xbps-query -l`; `optional` decides, per package name,
/// whether it is an optional one.
fn parse_installed(stdout: &str, optional: impl Fn(&PackageName) -> bool) -> Vec<InstalledPackage> {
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
                optional: optional(&name),
                name,
                version: version.to_string(),
            })
        })
        .collect()
}

/// Run `program args` with no stdin; its exit code, stdout and stderr come back as they are.
async fn output(program: &str, args: &[&str]) -> Result<std::process::Output, PackageError> {
    Ok(Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .await?)
}

/// The installed MDMA packages; `optional` decides, per package name, which are optional.
async fn read_installed(
    optional: impl Fn(&PackageName) -> bool,
) -> Result<Vec<InstalledPackage>, PackageError> {
    let output = output("xbps-query", &["-l"]).await?;
    require_success(
        "xbps-query -l",
        output.status.code(),
        &String::from_utf8_lossy(&output.stderr),
    )?;
    Ok(parse_installed(
        &String::from_utf8_lossy(&output.stdout),
        optional,
    ))
}

/// List all installed MDMA packages, the optional ones marked. Two tag searches in all (installed
/// metadata and the synced index); one that fails leaves no package marked from it, the list is
/// still the list.
pub async fn list_installed() -> Result<Vec<InstalledPackage>, PackageError> {
    let installed = tagged_or_none(false).await;
    let index = tagged_or_none(true).await;
    read_installed(|name| {
        is_optional(
            installed.get(name).map(String::as_str),
            index.get(name).map(String::as_str),
        )
    })
    .await
}

/// The installed MDMA packages by name and version only, without the optional marking.
async fn list_installed_names() -> Result<Vec<InstalledPackage>, PackageError> {
    read_installed(|_| false).await
}

async fn tagged_or_none(indexed: bool) -> HashMap<PackageName, String> {
    tagged(indexed).await.unwrap_or_else(|e| {
        tracing::warn!(error = %e, indexed, "Failed to read package tags");
        HashMap::new()
    })
}

/// The tags of the MDMA packages that mention `mdma-plugin`, from the installed metadata or
/// (`indexed`) the repository index, with one `xbps-query` run. The search is a substring match,
/// so a value is raw: the whole-word rule is `has_plugin_tag`'s. A package missing from the map has
/// no (matching) tags.
async fn tagged(indexed: bool) -> Result<HashMap<PackageName, String>, PackageError> {
    let mut args = vec!["-p", "tags", "-s", PLUGIN_TAG];
    if indexed {
        args.insert(0, "-R");
    }
    let out = output("xbps-query", &args).await?;
    // A search that finds nothing may end with a failing code but says nothing: no tags, no error.
    if out.stdout.is_empty() && out.stderr.is_empty() {
        return Ok(HashMap::new());
    }
    require_success(
        "searching package tags",
        out.status.code(),
        &String::from_utf8_lossy(&out.stderr),
    )?;
    Ok(parse_tagged(&String::from_utf8_lossy(&out.stdout)))
}

/// The lines of `xbps-query -p tags -s ...`: `name-version: value`, with ` (repository-url)` after
/// the value when searching the index. Several versions of one package merge, their values joined
/// by a space, so any tagged version counts. Other lines, non-MDMA names and blank values are left
/// out.
fn parse_tagged(stdout: &str) -> HashMap<PackageName, String> {
    let mut map: HashMap<PackageName, String> = HashMap::new();
    for line in stdout.lines() {
        let Some((name_version, value)) = line.split_once(": ") else {
            continue;
        };
        let Some((name, _)) = mdma_name_version(name_version) else {
            continue;
        };
        let value = value.trim();
        let value = match (value.strip_suffix(')'), value.rfind(" (")) {
            (Some(_), Some(at)) => value[..at].trim_end(),
            _ => value,
        };
        if value.is_empty() {
            continue;
        }
        let merged = map.entry(name).or_default();
        if !merged.is_empty() {
            merged.push(' ');
        }
        merged.push_str(value);
    }
    map
}

fn has_tags(tags: Option<&str>) -> bool {
    tags.is_some_and(|t| !t.trim().is_empty())
}

/// Whether a package is optional: its installed metadata's tags say so, or, when that has no tags
/// at all, the synced index entry's do.
fn is_optional(installed_tags: Option<&str>, index_tags: Option<&str>) -> bool {
    let tags = if has_tags(installed_tags) {
        installed_tags
    } else {
        index_tags
    };
    tags.is_some_and(has_plugin_tag)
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

/// Where the helper keeps the status, the log and the job of the last update or plugin install.
/// World-readable, so the console reads them without sudo.
const UPDATE_DIR: &str = "/var/log/mdma-update";

/// The helper's lock file: held (flock) for as long as an update or install runs.
const UPDATE_LOCK: &str = "/run/mdma-pkg.lock";

/// How many lines of the log go to the page.
const LOG_TAIL_LINES: usize = 15;

/// The helper's exit code for "an update is already running".
const EXIT_UPDATE_RUNNING: i32 = 3;

/// Run `sudo -n HELPER <args>`; the helper's exit code, stdout and stderr come back as they are.
async fn run_helper(args: &[&str]) -> Result<std::process::Output, PackageError> {
    let mut all = vec!["-n", HELPER];
    all.extend_from_slice(args);
    output("sudo", &all).await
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
    helper_outcome(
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

/// The helper's exit code for "refused": a name or package it will not act on.
const EXIT_REFUSED: i32 = 2;

/// What a helper call (`what`, as in "starting the update") that must succeed came to: exit code 3
/// means an update or install is running (the helper's lock is held), exit code 2 that the helper
/// refused, with its reason.
fn helper_outcome(what: &str, code: Option<i32>, stderr: &str) -> Result<(), PackageError> {
    match code {
        Some(EXIT_UPDATE_RUNNING) => Err(PackageError::UpdateRunning),
        Some(EXIT_REFUSED) => {
            let said = stderr.trim();
            let said = said.strip_prefix("mdma-pkg:").unwrap_or(said).trim();
            Err(PackageError::Refused(if said.is_empty() {
                "the helper refused that".to_string()
            } else {
                said.to_string()
            }))
        }
        _ => require_success(what, code, stderr),
    }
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
    helper_outcome(
        "starting the update",
        output.status.code(),
        &String::from_utf8_lossy(&output.stderr),
    )?;
    tracing::info!("Update of all packages started");
    Ok(())
}

/// The tag that marks an optional package (ADR-038): `tags` is one space-joined string in the
/// repository index, and the tag must be a whole word of it, `(^| )mdma-plugin( |$)`.
const PLUGIN_TAG: &str = "mdma-plugin";

fn has_plugin_tag(tags: &str) -> bool {
    tags.trim().split(' ').any(|tag| tag == PLUGIN_TAG)
}

/// The MDMA package repository: the only one a plugin may come from. The helper's `MDMA_REPO`,
/// the beacon's `10-mdma.conf` and MDMA's node profile say the same (a test keeps them equal).
const MDMA_REPOSITORY: &str = "https://johlrogge.github.io/modular-digital-music-array/aarch64";

/// A package of the repository index that is not installed on this node: found by a search, and a
/// plugin once the index says it is tagged as one (`plugins_from`). Offered on the Updates page.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AvailablePlugin {
    pub name: PackageName,
    pub version: String,
    pub description: String,
}

/// What the repository index says about a package, besides what a search shows.
#[derive(Debug, Clone, PartialEq, Eq)]
struct IndexEntry {
    tags: String,
    repository: String,
}

/// The package lines in the output of `xbps-query -Rs`: `[-] mdma-usb-0.44.0_1  A short
/// description`, where the marker says whether it is installed (not relied on: the installed list
/// decides).
fn parse_search(stdout: &str) -> Vec<AvailablePlugin> {
    stdout
        .lines()
        .filter_map(|line| {
            let (_marker, rest) = line.trim_start().strip_prefix('[')?.split_once(']')?;
            let rest = rest.trim_start();
            let (pkgver, description) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            let (name, version) = mdma_name_version(pkgver)?;
            Some(AvailablePlugin {
                name,
                version: version.to_string(),
                description: description.trim().to_string(),
            })
        })
        .collect()
}

/// The hits not installed on this node, each package once, in the order found.
fn plugin_candidates(
    hits: Vec<AvailablePlugin>,
    installed: &[InstalledPackage],
) -> Vec<AvailablePlugin> {
    let mut seen: Vec<PackageName> = Vec::new();
    hits.into_iter()
        .filter(|hit| {
            let new = !seen.contains(&hit.name) && !installed.iter().any(|p| p.name == hit.name);
            seen.push(hit.name.clone());
            new
        })
        .collect()
}

/// The candidates that are plugins: tagged `mdma-plugin`, from the MDMA repository (as the
/// helper insists on before it installs one).
fn plugins_from(indexed: Vec<(AvailablePlugin, IndexEntry)>) -> Vec<AvailablePlugin> {
    indexed
        .into_iter()
        .filter(|(_, entry)| has_plugin_tag(&entry.tags) && entry.repository == MDMA_REPOSITORY)
        .map(|(plugin, _)| plugin)
        .collect()
}

/// The repository a package comes from, from the index (read-only; the index is world-readable, so
/// no helper is needed). `None`: the index has no such package or property.
async fn index_repository(name: &PackageName) -> Result<Option<String>, PackageError> {
    let out = output(
        "xbps-query",
        &["-R", "--property", "repository", &name.to_string()],
    )
    .await?;
    Ok(out
        .status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()))
}

/// The optional plugins the synced repository index offers that are not installed. The index is
/// the one the last check synced; this never syncs. A package whose tags or repository cannot be
/// read is not a plugin.
pub async fn list_plugins() -> Result<Vec<AvailablePlugin>, PackageError> {
    let installed = list_installed_names().await?;
    let found = output("xbps-query", &["-R", "-s", "mdma-"]).await?;
    require_success(
        "searching the repository index",
        found.status.code(),
        &String::from_utf8_lossy(&found.stderr),
    )?;
    let candidates = plugin_candidates(
        parse_search(&String::from_utf8_lossy(&found.stdout)),
        &installed,
    );
    let mut tags = tagged(true).await?;
    let mut indexed = Vec::new();
    for candidate in candidates {
        // Only a candidate the tag search found can be a plugin: no more lookups for the rest.
        let Some(tags) = tags.remove(&candidate.name) else {
            continue;
        };
        if let Some(repository) = index_repository(&candidate.name).await? {
            indexed.push((candidate, IndexEntry { tags, repository }));
        }
    }
    Ok(plugins_from(indexed))
}

/// Start installing the optional plugin `name` and return as soon as it is started. It runs
/// exactly like `update_all` (detached, same lock, status and log). The helper checks the name and
/// the `mdma-plugin` tag itself and refuses anything else.
pub async fn install_plugin(name: &PackageName) -> Result<(), PackageError> {
    let output = run_helper(&["install-plugin", &name.to_string()]).await?;
    helper_outcome(
        "starting the install",
        output.status.code(),
        &String::from_utf8_lossy(&output.stderr),
    )?;
    tracing::info!(plugin = %name, "Install of plugin started");
    Ok(())
}

/// How the last update or plugin install stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateState {
    Running,
    Ok,
    Failed,
}

/// What the helper ran: all installed packages updated, or one plugin installed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Job {
    Update,
    Install { package: PackageName },
}

/// The job from the content of `all.job` (`update`, or `install <package>`). A missing file (a
/// helper from before the file existed, 0.44) or anything unreadable, including an invalid
/// package name, is an update.
fn job_from(content: Option<&str>) -> Job {
    content
        .and_then(|job| job.trim().strip_prefix("install "))
        .and_then(|package| PackageName::new(package.trim()).ok())
        .map_or(Job::Update, |package| Job::Install { package })
}

/// The last update or install: what it was, its state, exit code (once it ended) and the end of
/// its log.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LastUpdate {
    pub job: Job,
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

/// The last update from the content of `all.status` (None: nothing has run), `all.job`,
/// `all.log` and whether a job still holds the helper's lock. `running` is running, `0` is ok,
/// any other number is a failure with that code, and anything else is a failure without one.
/// `running` with nobody holding the lock is a job that was interrupted (reboot or crash): a
/// failure without a code.
fn last_update_from(
    status: Option<&str>,
    job: Option<&str>,
    log: &str,
    lock_held: bool,
) -> Option<LastUpdate> {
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
        job: job_from(job),
        state,
        code,
        log_tail: tail_lines(log, LOG_TAIL_LINES),
    })
}

/// Whether an update or install holds the helper's lock. The helper's job (and what it started)
/// keeps an exclusive flock on the lock file; a shared lock that cannot be taken means it is still
/// there. No lock file, or a lock that is free, means nothing is running. Any other trouble
/// reading the lock counts as held, so nothing is called interrupted on a guess.
fn update_lock_held() -> bool {
    let Ok(file) = std::fs::File::open(UPDATE_LOCK) else {
        return false;
    };
    file.try_lock_shared().is_err()
}

/// The last update or install, read from the helper's files (readable without sudo).
pub async fn last_update() -> Option<LastUpdate> {
    let status = tokio::fs::read_to_string(format!("{UPDATE_DIR}/all.status"))
        .await
        .ok()?;
    let job = tokio::fs::read_to_string(format!("{UPDATE_DIR}/all.job"))
        .await
        .ok();
    let log = tokio::fs::read_to_string(format!("{UPDATE_DIR}/all.log"))
        .await
        .unwrap_or_default();
    let lock_held = tokio::task::spawn_blocking(update_lock_held)
        .await
        .unwrap_or(true);
    last_update_from(Some(&status), job.as_deref(), &log, lock_held)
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
        let found: Vec<_> = parse_installed(out, |_| false)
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
        let err = helper_outcome(
            "starting the update",
            Some(3),
            "mdma-pkg: an update is already running\n",
        )
        .unwrap_err();
        assert!(matches!(err, PackageError::UpdateRunning));
        assert_eq!(err.to_string(), "an update is already running");
    }

    #[test]
    fn a_start_that_fails_otherwise_says_what_the_helper_said() {
        let said = helper_outcome(
            "starting the update",
            Some(1),
            "sudo: a password is required",
        )
        .unwrap_err()
        .to_string();
        assert!(said.contains("a password is required"), "{said}");
        assert!(helper_outcome("starting the update", Some(0), "").is_ok());
    }

    #[test]
    fn a_refusal_carries_the_helpers_reason_without_its_prefix() {
        let err = helper_outcome(
            "starting the install",
            Some(2),
            "mdma-pkg: mdma-usb is not in the MDMA repository\n",
        )
        .unwrap_err();
        assert!(
            matches!(&err, PackageError::Refused(said) if said == "mdma-usb is not in the MDMA repository"),
            "{err:?}"
        );
        assert_eq!(err.to_string(), "mdma-usb is not in the MDMA repository");
    }

    #[test]
    fn a_refusal_without_a_reason_still_says_so() {
        let err = helper_outcome("starting the install", Some(2), "").unwrap_err();
        assert!(matches!(err, PackageError::Refused(said) if !said.is_empty()));
    }

    #[rstest]
    #[case("starting the install")]
    #[case("starting the update")]
    #[case("syncing the package index")]
    fn a_job_running_is_told_for_a_sync_an_update_and_an_install_alike(#[case] what: &str) {
        let err =
            helper_outcome(what, Some(3), "mdma-pkg: an update is already running\n").unwrap_err();
        assert!(matches!(err, PackageError::UpdateRunning));
    }

    #[rstest]
    #[case("mdma-plugin", true)]
    #[case("mdma-plugin\n", true)]
    #[case("foo mdma-plugin", true)]
    #[case("mdma-plugin bar", true)]
    #[case("foo mdma-plugin bar", true)]
    #[case("", false)]
    #[case("foo bar", false)]
    #[case("mdma-plugins", false)]
    #[case("not-mdma-plugin", false)]
    #[case("mdma-plugin-x", false)]
    #[case("mdma", false)]
    fn the_plugin_tag_is_a_whole_word_of_the_tags(#[case] tags: &str, #[case] expected: bool) {
        assert_eq!(has_plugin_tag(tags), expected, "{tags:?}");
    }

    const SEARCH: &str = "\
[*] mdma-console-0.44.0_1      MDMA web management console
[-] mdma-usb-0.44.0_1          MDMA USB sources and recordings (optional plugin)
[-] mdma-usb-0.43.0_1          MDMA USB sources and recordings (optional plugin)
[-] mdma-909-0.0.9_1
[-] vim-9.0_1                  Vi IMproved, mdma- flavoured
[-] mdma-Bad-1.0_1             not a valid name
not a package line
";

    #[test]
    fn a_search_yields_the_mdma_package_lines_with_version_and_description() {
        let hits: Vec<_> = parse_search(SEARCH)
            .into_iter()
            .map(|h| (h.name.to_string(), h.version, h.description))
            .collect();
        assert_eq!(
            hits,
            [
                (
                    "mdma-console".to_string(),
                    "0.44.0_1".to_string(),
                    "MDMA web management console".to_string()
                ),
                (
                    "mdma-usb".to_string(),
                    "0.44.0_1".to_string(),
                    "MDMA USB sources and recordings (optional plugin)".to_string()
                ),
                (
                    "mdma-usb".to_string(),
                    "0.43.0_1".to_string(),
                    "MDMA USB sources and recordings (optional plugin)".to_string()
                ),
                ("mdma-909".to_string(), "0.0.9_1".to_string(), String::new()),
            ]
        );
    }

    #[rstest]
    #[case::installed_tag(Some("mdma-plugin"), None, true)]
    #[case::installed_tag_wins_over_index(Some("mdma-plugin"), Some("other"), true)]
    #[case::installed_tags_without_it_do_not_fall_back(Some("other"), Some("mdma-plugin"), false)]
    #[case::index_fallback_when_installed_has_none(None, Some("mdma-plugin"), true)]
    #[case::index_fallback_when_installed_is_blank(Some(" \n"), Some("a mdma-plugin"), true)]
    #[case::neither(None, None, false)]
    #[case::blank_and_no_index(Some(""), None, false)]
    #[case::substring_installed(Some("mdma-plugins"), None, false)]
    #[case::substring_index(None, Some("mdma-plugins"), false)]
    fn a_package_is_optional_by_installed_tags_then_the_index(
        #[case] installed_tags: Option<&str>,
        #[case] index_tags: Option<&str>,
        #[case] expected: bool,
    ) {
        assert_eq!(is_optional(installed_tags, index_tags), expected);
    }

    fn tags_of(map: &std::collections::HashMap<PackageName, String>, name: &str) -> Option<String> {
        map.get(&PackageName::new(name).unwrap()).cloned()
    }

    #[test]
    fn a_tag_search_is_read_per_package_with_the_url_suffix_stripped() {
        let map = parse_tagged(
            "mdma-capture-0.55.0_1: mdma-plugin (https://example.org/aarch64)\n\
             mdma-usb-0.55.0_1: mdma-plugin\n",
        );
        assert_eq!(
            tags_of(&map, "mdma-capture").as_deref(),
            Some("mdma-plugin")
        );
        assert_eq!(tags_of(&map, "mdma-usb").as_deref(), Some("mdma-plugin"));
        assert_eq!(map.len(), 2);
    }

    #[test]
    fn several_versions_of_a_package_merge_so_that_any_tagged_version_counts() {
        let map = parse_tagged(
            "mdma-usb-0.54.0_1: other (https://example.org/aarch64)\n\
             mdma-usb-0.55.0_1: mdma-plugin (https://example.org/aarch64)\n",
        );
        assert!(has_plugin_tag(&tags_of(&map, "mdma-usb").unwrap()));
        assert_eq!(map.len(), 1);
    }

    #[test]
    fn a_substring_match_is_kept_raw_and_rejected_by_the_whole_word_rule() {
        let map = parse_tagged("mdma-x-1.0_1: mdma-plugins\n");
        let tags = tags_of(&map, "mdma-x").unwrap();
        assert_eq!(tags, "mdma-plugins");
        assert!(!has_plugin_tag(&tags));
    }

    #[test]
    fn non_mdma_blank_and_garbage_lines_are_ignored() {
        let map = parse_tagged(
            "vim-9.0_1: mdma-plugin\n\
             mdma-blank-1.0_1: \n\
             mdma-blank2-1.0_1:\n\
             no separator here\n\
             : mdma-plugin\n\
             mdma-Bad-1.0_1: mdma-plugin\n\
             \n",
        );
        assert!(map.is_empty(), "{map:?}");
    }

    #[test]
    fn installed_packages_take_their_optional_decision_from_the_caller() {
        let list = parse_installed(
            "ii mdma-usb-0.44.0_1 USB\nii mdma-console-0.44.0_1 Console\nhi vim-9.0_1 Vi\n",
            |name| name.to_string() == "mdma-usb",
        );
        let got: Vec<_> = list
            .iter()
            .map(|p| (p.name.to_string(), p.optional))
            .collect();
        assert_eq!(
            got,
            [
                ("mdma-usb".to_string(), true),
                ("mdma-console".to_string(), false)
            ]
        );
    }

    fn installed(names: &[&str]) -> Vec<InstalledPackage> {
        names
            .iter()
            .map(|n| InstalledPackage {
                name: PackageName::new(n).unwrap(),
                version: "0.44.0_1".to_string(),
                optional: false,
            })
            .collect()
    }

    #[test]
    fn candidates_are_the_packages_not_installed_each_once() {
        let names: Vec<_> = plugin_candidates(parse_search(SEARCH), &installed(&["mdma-console"]))
            .into_iter()
            .map(|h| (h.name.to_string(), h.version))
            .collect();
        assert_eq!(
            names,
            [
                ("mdma-usb".to_string(), "0.44.0_1".to_string()),
                ("mdma-909".to_string(), "0.0.9_1".to_string()),
            ]
        );
    }

    #[test]
    fn only_candidates_tagged_as_plugins_are_offered() {
        let hits = parse_search(SEARCH);
        let tagged = |tags: &[&str]| -> Vec<AvailablePlugin> {
            let candidates = plugin_candidates(hits.clone(), &installed(&["mdma-console"]));
            assert_eq!(candidates.len(), tags.len());
            plugins_from(
                candidates
                    .into_iter()
                    .zip(tags)
                    .map(|(plugin, tags)| {
                        let entry = IndexEntry {
                            tags: tags.to_string(),
                            repository: MDMA_REPOSITORY.to_string(),
                        };
                        (plugin, entry)
                    })
                    .collect(),
            )
        };

        let plugins = tagged(&["mdma-plugin", ""]);
        assert_eq!(
            serde_json::to_value(&plugins).unwrap(),
            serde_json::json!([{
                "name": "mdma-usb",
                "version": "0.44.0_1",
                "description": "MDMA USB sources and recordings (optional plugin)"
            }])
        );
        assert!(tagged(&["", "other"]).is_empty());
        assert!(tagged(&["mdma-plugins", "xmdma-plugin"]).is_empty());
    }

    #[test]
    fn a_plugin_from_another_repository_is_not_offered() {
        let plugin = parse_search(SEARCH).remove(1);
        let from = |repository: &str| {
            let entry = IndexEntry {
                tags: "mdma-plugin".to_string(),
                repository: repository.to_string(),
            };
            plugins_from(vec![(plugin.clone(), entry)])
        };
        assert_eq!(from(MDMA_REPOSITORY), std::slice::from_ref(&plugin));
        assert!(from("https://example.org/aarch64").is_empty());
        assert!(from(&format!("{MDMA_REPOSITORY}/")).is_empty());
        assert!(from("").is_empty());
    }

    /// The MDMA repository is written in four places: here, the helper that refuses a plugin from
    /// any other, the xbps.d drop-in the beacon ships, and MDMA's node profile (what provisioning
    /// writes on a node).
    #[test]
    fn the_mdma_repository_is_the_one_the_helper_and_the_beacon_use() {
        let helper = include_str!(
            "../../../void-packages/srcpkgs/mdma-console/files/rootfs/usr/libexec/mdma/mdma-pkg"
        );
        let helper_repo = helper
            .lines()
            .find_map(|line| line.strip_prefix("MDMA_REPO="));
        assert_eq!(helper_repo, Some(MDMA_REPOSITORY));
        let conf = include_str!(
            "../../../void-packages/srcpkgs/beacon/files/rootfs/etc/xbps.d/10-mdma.conf"
        );
        assert_eq!(
            conf.trim().strip_prefix("repository="),
            Some(MDMA_REPOSITORY)
        );
        // Provisioning writes the repository of MDMA's node profile (ADR-071).
        let profile = include_str!(
            "../../../void-packages/srcpkgs/mdma-node-profile/files/rootfs/usr/share/beacon/profiles.d/mdma.toml"
        );
        assert!(
            profile
                .lines()
                .any(|line| line == format!("repository = \"{MDMA_REPOSITORY}\"")),
            "mdma.toml names another repository"
        );
    }

    #[rstest]
    #[case(Some("update\n"), Job::Update)]
    #[case(Some("install mdma-usb\n"), Job::Install { package: PackageName::new("mdma-usb").unwrap() })]
    #[case(None, Job::Update)]
    #[case(Some("garbage"), Job::Update)]
    #[case(Some(""), Job::Update)]
    #[case(Some("install"), Job::Update)]
    #[case(Some("install vim"), Job::Update)]
    #[case(Some("install mdma-A;id"), Job::Update)]
    fn the_job_file_says_what_ran_and_anything_unreadable_is_an_update(
        #[case] content: Option<&str>,
        #[case] expected: Job,
    ) {
        assert_eq!(job_from(content), expected);
    }

    #[test]
    fn no_status_file_is_no_update_yet() {
        assert_eq!(last_update_from(None, None, "old log", true), None);
        assert_eq!(last_update_from(None, None, "old log", false), None);
    }

    #[test]
    fn running_with_nobody_holding_the_lock_was_interrupted() {
        let last = last_update_from(Some("running\n"), None, "a\n", false).unwrap();
        assert_eq!((last.state, last.code), (UpdateState::Failed, None));
        assert_eq!(last.log_tail, ["a"]);
    }

    #[test]
    fn running_with_the_lock_held_is_running() {
        let last = last_update_from(Some("running\n"), None, "", true).unwrap();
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
                last_update_from(Some(status), None, "", held)
                    .unwrap()
                    .state,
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
        let found: Vec<_> = parse_installed(out, |_| false)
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
        let last = last_update_from(Some(status), None, "a\nb\n", true).unwrap();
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
    fn the_last_update_serialises_with_its_job_and_a_lowercase_state() {
        let last = last_update_from(Some("2"), Some("install mdma-usb"), "boom", true).unwrap();
        assert_eq!(
            serde_json::to_value(last).unwrap(),
            serde_json::json!({
                "job": {"kind": "install", "package": "mdma-usb"},
                "state": "failed",
                "code": 2,
                "log_tail": ["boom"]
            })
        );
        let last = last_update_from(Some("0"), None, "", true).unwrap();
        assert_eq!(
            serde_json::to_value(last).unwrap()["job"],
            serde_json::json!({"kind": "update"})
        );
    }
}
