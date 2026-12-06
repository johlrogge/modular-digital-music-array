//! `mdma self-update`: replace the `mdma` and `mdma-tui` that are installed next to the
//! running executable with the release that matches a node (or the latest, or a given one).
//!
//! The decisions are pure functions (platform to asset, `SHA256SUMS`, which version to
//! install); downloads go through a [`Fetcher`], so tests need no network; the replace step
//! works on any directory.

use std::collections::HashMap;
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use hicli::{Arg, Failure, Outcome};
use sha2::{Digest, Sha256};

use crate::ctx::Ctx;

/// The GitHub repository the releases are published in.
const REPO: &str = "johlrogge/modular-digital-music-array";

/// The binaries a release tarball holds at its root, and that are replaced together.
const BINARIES: [&str; 2] = ["mdma", "mdma-tui"];

/// The release assets by platform: `(os, arch)` as in `std::env::consts`, and the file name.
/// `scripts/install-mdma.sh` and the release workflow use the same names (a test checks).
const ASSETS: [(&str, &str, &str); 2] = [
    ("macos", "aarch64", "mdma-macos-arm64.tar.gz"),
    ("linux", "x86_64", "mdma-linux-x86_64.tar.gz"),
];

/// The most a tarball may be.
const MAX_DOWNLOAD: u64 = 256 * 1024 * 1024;
/// The most a tarball may be once decompressed.
const MAX_TAR: u64 = 512 * 1024 * 1024;
/// The most one binary in the tarball may be.
const MAX_BINARY: u64 = 256 * 1024 * 1024;
/// The most `SHA256SUMS` may be.
const MAX_SUMS: u64 = 64 * 1024;

/// Why an update could not be made. The texts are for the user.
#[derive(Debug, thiserror::Error)]
pub(crate) enum UpdateError {
    #[error("give a version or --latest, not both")]
    VersionAndLatest,
    #[error("this build of mdma is version `{0}`, which is not a release version")]
    OwnVersion(String),
    #[error(
        "no prebuilt binaries for {os}/{arch} (available: macOS arm64, Linux x86_64); \
         build from source instead"
    )]
    UnsupportedPlatform { os: String, arch: String },
    #[error("could not download {url}: {reason}")]
    Download { url: String, reason: String },
    #[error("{url} was not found")]
    NotFound { url: String },
    #[error("release {0} has no prebuilt binaries")]
    NoBinaries(Version),
    #[error("GitHub's answer for the latest release is not a release: {0}")]
    LatestAnswer(String),
    #[error("{0} is not listed in SHA256SUMS")]
    NotListed(String),
    #[error("{0} is listed more than once in SHA256SUMS")]
    DuplicateListing(String),
    #[error("SHA256SUMS lists {asset} in a line that is not `<sha-256 sum>  {asset}`: `{line}`")]
    BadListing { asset: String, line: String },
    #[error("{} is managed by {by}; update it there, or install mdma in another directory", .dir.display())]
    Managed { dir: PathBuf, by: &'static str },
    #[error(
        "checksum mismatch for {asset}: expected {expected}, got {actual}; nothing was changed"
    )]
    ChecksumMismatch {
        asset: String,
        expected: Sha256Sum,
        actual: Sha256Sum,
    },
    #[error("{0} is missing from the release archive")]
    MissingFromArchive(&'static str),
    #[error("the release archive is damaged: {0}")]
    Archive(String),
    #[error("{} is not writable", .0.display())]
    NotWritable(PathBuf),
    #[error("{what}: {source}")]
    Io {
        what: String,
        #[source]
        source: std::io::Error,
    },
}

/// A release version, `MAJOR.MINOR.PATCH`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

impl Version {
    /// The version of this build.
    fn current() -> Result<Self, UpdateError> {
        let own = env!("CARGO_PKG_VERSION");
        own.parse()
            .map_err(|_| UpdateError::OwnVersion(own.to_string()))
    }

    /// The git tag of the release: `v0.55.0`.
    fn tag(self) -> String {
        format!("v{self}")
    }
}

impl FromStr for Version {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        const WHAT: &str = "is not a release version like 0.55.0";
        let number = |part: &str| {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(WHAT);
            }
            part.parse::<u64>().map_err(|_| WHAT)
        };
        let mut parts = s.strip_prefix('v').unwrap_or(s).split('.');
        let (Some(major), Some(minor), Some(patch), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(WHAT);
        };
        Ok(Self {
            major: number(major)?,
            minor: number(minor)?,
            patch: number(patch)?,
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// A SHA-256 sum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sha256Sum([u8; 32]);

impl Sha256Sum {
    fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }
}

impl FromStr for Sha256Sum {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        const WHAT: &str = "is not 64 hexadecimal digits";
        if s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(WHAT);
        }
        let mut sum = [0u8; 32];
        for (byte, pair) in sum.iter_mut().zip(s.as_bytes().chunks(2)) {
            let pair = std::str::from_utf8(pair).map_err(|_| WHAT)?;
            *byte = u8::from_str_radix(pair, 16).map_err(|_| WHAT)?;
        }
        Ok(Self(sum))
    }
}

impl fmt::Display for Sha256Sum {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

/// Release to install, e.g. 0.55.0 (default: the version of the connected node)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(positional = "VERSION")]
pub(crate) struct VersionArg(pub Option<Version>);

/// Install the latest release instead of the node's version
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "latest")]
pub(crate) struct LatestFlag(pub bool);

/// Only report the current and the target version; install nothing
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "check")]
pub(crate) struct CheckFlag(pub bool);

/// Which version the user asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Want {
    /// The version given.
    Exact(Version),
    /// The latest release.
    Latest,
    /// The version of the connected node.
    Node,
}

fn choose_target(version: Option<Version>, latest: bool) -> Result<Want, UpdateError> {
    match (version, latest) {
        (Some(_), true) => Err(UpdateError::VersionAndLatest),
        (Some(version), false) => Ok(Want::Exact(version)),
        (None, true) => Ok(Want::Latest),
        (None, false) => Ok(Want::Node),
    }
}

/// What `want` comes to: the version, and a note when it is not what was asked for.
/// `node` is asked only when the node's version is wanted; when it has none, it says why.
fn resolve_target(
    want: Want,
    node: impl FnOnce() -> Result<Version, String>,
    fetcher: &dyn Fetcher,
) -> Result<(Version, Option<String>), UpdateError> {
    let latest = || latest_from_url(&fetcher.resolve(&latest_url())?);
    match want {
        Want::Exact(version) => Ok((version, None)),
        Want::Latest => Ok((latest()?, None)),
        Want::Node => match node() {
            Ok(version) => Ok((version, None)),
            Err(why) => Ok((
                latest()?,
                Some(format!(
                    "No node version ({why}); using the latest release."
                )),
            )),
        },
    }
}

/// What to do about the current and the target version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plan {
    /// Already there.
    UpToDate,
    /// Say what would change.
    Report,
    /// Replace the binaries.
    Install,
}

fn plan(current: Version, target: Version, check: bool) -> Plan {
    if current == target {
        Plan::UpToDate
    } else if check {
        Plan::Report
    } else {
        Plan::Install
    }
}

/// The asset of the release for the platform `os` and `arch` (as in `std::env::consts`).
fn asset_name(os: &str, arch: &str) -> Result<&'static str, UpdateError> {
    ASSETS
        .iter()
        .find(|(o, a, _)| *o == os && *a == arch)
        .map(|(_, _, asset)| *asset)
        .ok_or_else(|| UpdateError::UnsupportedPlatform {
            os: os.to_string(),
            arch: arch.to_string(),
        })
}

/// What a note on the target says when it is older than this mdma.
fn older_note(current: Version, target: Version) -> &'static str {
    if target < current {
        " (older than this mdma)"
    } else {
        ""
    }
}

/// Refuse a directory some other tool manages: Homebrew's Cellar, or a build directory.
fn refuse_managed(dir: &Path) -> Result<(), UpdateError> {
    let text = format!("{}/", dir.display());
    let by = if text.contains("/Cellar/") {
        "Homebrew"
    } else if text.contains("/target/release/") || text.contains("/target/debug/") {
        "a cargo build"
    } else {
        return Ok(());
    };
    Err(UpdateError::Managed {
        dir: dir.to_path_buf(),
        by,
    })
}

/// The URL of `file`, an asset of the release `version`.
fn release_url(version: Version, file: &str) -> String {
    format!(
        "https://github.com/{REPO}/releases/download/{}/{file}",
        version.tag()
    )
}

/// Where GitHub redirects to the page of the latest release (as `install-mdma.sh` asks; it
/// does not count against the API's rate limit).
fn latest_url() -> String {
    format!("https://github.com/{REPO}/releases/latest")
}

/// The version of the release the latest-release request ended up at: the last part of
/// `url`, a tag like `v0.55.0`. Release candidates (`v0.55.0-rc1`) are not release versions.
fn latest_from_url(url: &str) -> Result<Version, UpdateError> {
    let tag = url.trim_end_matches('/').rsplit('/').next().unwrap_or(url);
    tag.parse()
        .map_err(|why| UpdateError::LatestAnswer(format!("`{url}`: tag `{tag}` {why}")))
}

/// Whether `c` can be part of a file name in a path, so that `asset` is not the end of a
/// longer name.
fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/')
}

/// The sum in `line`, which must be exactly `<64 hex digits>`, two spaces (or a space and
/// `*` for a binary file) and `asset`.
fn strict_listing(line: &str, asset: &str) -> Option<Sha256Sum> {
    let head = line.strip_suffix(asset)?;
    let sum = head
        .strip_suffix("  ")
        .or_else(|| head.strip_suffix(" *"))?;
    sum.parse().ok()
}

/// The sum `SHA256SUMS` lists for `asset`: exactly one line, in the format `sha256sum`
/// writes. A line that names the asset in any other format is an error, not skipped.
fn listed_sum(sums: &str, asset: &str) -> Result<Sha256Sum, UpdateError> {
    let mut found = Vec::new();
    // Split on newline alone: a carriage return stays in the line and fails the format.
    for line in sums.split('\n') {
        let names_asset = line
            .trim_end_matches('\r')
            .strip_suffix(asset)
            .is_some_and(|before| !before.ends_with(is_name_char));
        if !names_asset {
            continue;
        }
        found.push(
            strict_listing(line, asset).ok_or_else(|| UpdateError::BadListing {
                asset: asset.to_string(),
                line: line.to_string(),
            })?,
        );
    }
    match found.as_slice() {
        [] => Err(UpdateError::NotListed(asset.to_string())),
        [sum] => Ok(*sum),
        _ => Err(UpdateError::DuplicateListing(asset.to_string())),
    }
}

/// All of `reader`, which may not be more than `max` bytes.
fn read_capped(reader: impl Read, max: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(std::io::Error::other(format!(
            "it is more than {max} bytes"
        )));
    }
    Ok(bytes)
}

/// What the files of the tarball `tgz` named in [`BINARIES`] hold, in that order.
fn extract(tgz: &[u8]) -> Result<Vec<(&'static str, Vec<u8>)>, UpdateError> {
    extract_within(tgz, MAX_TAR, MAX_BINARY)
}

/// [`extract`] with the limits given: the tar may be `max_tar` bytes and a binary `max_binary`.
///
/// Only a regular file whose whole path is the name of a binary is taken (a leading `./`
/// does not count): not one in a directory, not a link. If the tar holds a name twice, the
/// later one wins, as when the tar is unpacked.
fn extract_within(
    tgz: &[u8],
    max_tar: u64,
    max_binary: u64,
) -> Result<Vec<(&'static str, Vec<u8>)>, UpdateError> {
    let damaged = |e: std::io::Error| UpdateError::Archive(e.to_string());
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tgz).take(max_tar + 1));
    let mut found: HashMap<&'static str, Vec<u8>> = HashMap::new();
    for entry in archive.entries().map_err(damaged)? {
        let mut entry = entry.map_err(damaged)?;
        if entry.header().entry_type() != tar::EntryType::Regular {
            continue;
        }
        let path = entry.path().map_err(damaged)?.into_owned();
        let path = path.strip_prefix("./").unwrap_or(&path);
        let Some(binary) = BINARIES.iter().find(|b| path == Path::new(*b)) else {
            continue;
        };
        found.insert(
            *binary,
            read_capped(&mut entry, max_binary).map_err(damaged)?,
        );
    }
    if archive.into_inner().limit() == 0 {
        return Err(UpdateError::Archive(format!(
            "it is more than {max_tar} bytes when unpacked"
        )));
    }
    BINARIES
        .iter()
        .map(|&binary| {
            found
                .remove(binary)
                .map(|data| (binary, data))
                .ok_or(UpdateError::MissingFromArchive(binary))
        })
        .collect()
}

/// Downloads. The one thing that reaches the network.
pub(crate) trait Fetcher {
    /// What is at `url`, which may not be more than `max` bytes. A missing page is
    /// [`UpdateError::NotFound`].
    fn get(&self, url: &str, max: u64) -> Result<Vec<u8>, UpdateError>;

    /// Where `url` ends up after its redirects.
    fn resolve(&self, url: &str) -> Result<String, UpdateError>;
}

/// Downloads over HTTPS.
struct Http(reqwest::blocking::Client);

impl Http {
    fn new() -> Result<Self, UpdateError> {
        let client = reqwest::blocking::Client::builder()
            .user_agent(concat!("mdma-cli/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(300))
            .https_only(true)
            .build()
            .map_err(|e| UpdateError::Download {
                url: "https://github.com".to_string(),
                reason: e.to_string(),
            })?;
        Ok(Self(client))
    }
}

impl Fetcher for Http {
    fn get(&self, url: &str, max: u64) -> Result<Vec<u8>, UpdateError> {
        let failed = |reason: String| UpdateError::Download {
            url: url.to_string(),
            reason,
        };
        let response = self.0.get(url).send().map_err(|e| failed(e.to_string()))?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(UpdateError::NotFound {
                url: url.to_string(),
            });
        }
        let response = response
            .error_for_status()
            .map_err(|e| failed(e.to_string()))?;
        if response.content_length().is_some_and(|length| length > max) {
            return Err(failed(format!("it is more than {max} bytes")));
        }
        read_capped(response, max).map_err(|e| failed(e.to_string()))
    }

    fn resolve(&self, url: &str) -> Result<String, UpdateError> {
        let response = self
            .0
            .head(url)
            .send()
            .and_then(|response| response.error_for_status())
            .map_err(|e| UpdateError::Download {
                url: url.to_string(),
                reason: e.to_string(),
            })?;
        Ok(response.url().to_string())
    }
}

/// Fail with [`UpdateError::NotWritable`] when files cannot be created in `dir`, before
/// anything is downloaded.
fn check_writable(dir: &Path) -> Result<(), UpdateError> {
    let probe = dir.join(format!(".mdma-update-probe-{}", std::process::id()));
    // `create_new` never opens something that is already there, a link included.
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .map_err(|e| refused(dir, "could not write there", e))?;
    // Only what was just made is removed; a failure to remove it is not the update's.
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

/// `error` from writing in `dir`: [`UpdateError::NotWritable`] when the directory is
/// closed to the user, else `what` failed.
fn refused(dir: &Path, what: &str, error: std::io::Error) -> UpdateError {
    use std::io::ErrorKind::{PermissionDenied, ReadOnlyFilesystem};
    match error.kind() {
        PermissionDenied | ReadOnlyFilesystem => UpdateError::NotWritable(dir.to_path_buf()),
        _ => UpdateError::Io {
            what: format!("{what} in {}", dir.display()),
            source: error,
        },
    }
}

/// Write `bytes` to a new temporary file in `dir`, executable and on disk. The file is
/// deleted when dropped, unless it was persisted.
fn stage(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<tempfile::NamedTempFile> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let mut file = tempfile::Builder::new()
        .prefix(&format!(".{name}.update-"))
        .tempfile_in(dir)?;
    // The file is created private; the umask does not apply to this.
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o755))?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file)
}

/// Replace `files` in `dir`: each is written to a temporary file there, then renamed over
/// its target, so a running binary is never half-written. Nothing is replaced unless every
/// file was written; the temporary files are deleted when this fails.
///
/// The renames are not one step. `mdma-tui` is replaced first and `mdma` last, so a
/// failure in between leaves a new `mdma-tui` with the old `mdma`, and running
/// `mdma self-update` again puts that right. (The other way round, the update command
/// itself would be the new one while the TUI is old.)
fn install(dir: &Path, files: &[(&'static str, Vec<u8>)]) -> Result<(), UpdateError> {
    // Written next to the targets, so the rename never crosses a file system.
    let staged = files
        .iter()
        .map(|(name, bytes)| {
            stage(dir, name, bytes)
                .map(|file| (file, dir.join(name)))
                .map_err(|e| refused(dir, &format!("could not write {name}"), e))
        })
        .collect::<Result<Vec<_>, _>>()?;
    for (file, target) in staged.into_iter().rev() {
        file.persist(&target).map_err(|e| UpdateError::Io {
            what: format!("could not replace {}", target.display()),
            source: e.error,
        })?;
    }
    // The renames are in the directory, which is not on disk until it is synced. The update
    // is done by now, so a failure to sync is a warning, not a failed update.
    if let Err(error) = std::fs::File::open(dir).and_then(|directory| directory.sync_all()) {
        eprintln!("warning: could not sync {}: {error}", dir.display());
    }
    Ok(())
}

/// Download the release `version` for `asset`, verify it against `SHA256SUMS` and replace
/// the binaries in `dir` with the ones in it.
fn download_and_install(
    fetcher: &dyn Fetcher,
    version: Version,
    asset: &str,
    dir: &Path,
) -> Result<(), UpdateError> {
    // A release without these files was made without binaries.
    let get = |file: &str, max| {
        fetcher
            .get(&release_url(version, file), max)
            .map_err(|e| match e {
                UpdateError::NotFound { .. } => UpdateError::NoBinaries(version),
                other => other,
            })
    };
    let sums = get("SHA256SUMS", MAX_SUMS)?;
    let expected = listed_sum(&String::from_utf8_lossy(&sums), asset)?;
    let tgz = get(asset, MAX_DOWNLOAD)?;
    let actual = Sha256Sum::of(&tgz);
    if actual != expected {
        return Err(UpdateError::ChecksumMismatch {
            asset: asset.to_string(),
            expected,
            actual,
        });
    }
    install(dir, &extract(&tgz)?)
}

/// The directory of the running executable, with symlinks resolved: where the binaries
/// are replaced.
fn install_dir() -> Result<PathBuf, UpdateError> {
    let io = |source| UpdateError::Io {
        what: "could not find the running mdma".to_string(),
        source,
    };
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .map_err(io)?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| io(std::io::Error::other("it has no directory")))
}

/// The version of the node the CLI talks to; when there is none, why.
fn node_version(ctx: &Ctx) -> Result<Version, String> {
    use mdma_client::node::Answer;
    ctx.node().gateway().map_err(|e| e.to_string())?;
    match ctx.node().identity() {
        None => Err("no node answered".to_string()),
        Some(Answer::Identity(identity)) => identity
            .version
            .parse()
            .map_err(|why| format!("the node's version `{}` {why}", identity.version)),
        Some(Answer::Unsupported(why)) => Err(format!("the node is too old to say: {why}")),
        Some(Answer::Failed(why)) => Err(format!("the node failed to say: {why}")),
    }
}

/// The failure for `error`: a wrong invocation is a usage error, anything else a refusal.
/// Where the directory is not writable, it says how to update there.
fn failure(error: UpdateError, target: Option<Version>) -> Failure {
    match error {
        UpdateError::VersionAndLatest => Failure::usage(error.to_string()),
        UpdateError::NotWritable(_) => {
            let command = match target {
                Some(version) => format!("sudo mdma self-update {version}"),
                None => "sudo mdma self-update".to_string(),
            };
            Failure::runtime(format!("{error}; run `{command}` to update there"))
        }
        other => Failure::runtime(other),
    }
}

/// Update mdma and mdma-tui to the version of the node
///
/// Replaces the `mdma` and `mdma-tui` next to this one with the same release of a node (by
/// default the connected one), the latest release, or a version you give. The download is
/// checked against the release's SHA256SUMS. Without a node, the latest release is used.
/// Where the directory is not writable, run it with sudo. A node older than this mdma
/// gives a downgrade, which is said. Release candidates (-rc tags) are not supported.
/// Directories managed by Homebrew or a cargo build are refused.
///
/// # Examples
///
/// ```sh
/// mdma self-update
/// mdma self-update --check
/// mdma self-update --latest
/// mdma self-update 0.55.0
/// ```
#[hicli::command]
pub(crate) fn self_update(
    check: CheckFlag,
    latest: LatestFlag,
    version: VersionArg,
    ctx: &Ctx,
) -> Outcome {
    let want = choose_target(version.0, latest.0).map_err(|e| failure(e, None))?;
    // What can be known without the network comes first.
    let asset =
        asset_name(std::env::consts::OS, std::env::consts::ARCH).map_err(|e| failure(e, None))?;
    let dir = install_dir().map_err(|e| failure(e, None))?;
    let current = Version::current().map_err(|e| failure(e, None))?;

    let fetcher = Http::new().map_err(|e| failure(e, None))?;
    let (target, note) =
        resolve_target(want, || node_version(ctx), &fetcher).map_err(|e| failure(e, None))?;
    if let Some(note) = note {
        eprintln!("{note}");
    }
    let fail = |e| failure(e, Some(target));
    let older = older_note(current, target);
    match plan(current, target, check.0) {
        Plan::UpToDate => println!("mdma is already at {current}"),
        Plan::Report => println!("mdma {current} → {target}{older} ({})", dir.display()),
        Plan::Install => {
            refuse_managed(&dir).map_err(fail)?;
            check_writable(&dir).map_err(fail)?;
            download_and_install(&fetcher, target, asset, &dir).map_err(fail)?;
            println!("mdma {current} → {target}{older} ({})", dir.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{help, parses, usage_error};
    use flate2::{write::GzEncoder, Compression};
    use pretty_assertions::assert_eq;
    use std::collections::HashMap;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    fn v(text: &str) -> Version {
        text.parse().unwrap()
    }

    // --- version ---------------------------------------------------------------

    #[test]
    fn a_version_is_three_numbers_with_an_optional_v() {
        assert_eq!(v("0.55.0").to_string(), "0.55.0");
        assert_eq!(v("v0.55.0"), v("0.55.0"));
        assert_eq!(v("0.55.0").tag(), "v0.55.0");
        for bad in [
            "", "0.55", "0.55.0.1", "a.b.c", "0.55.x", "v", "0..1", "-1.0.0", "+1.0.0",
        ] {
            assert!(bad.parse::<Version>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn versions_compare_by_number_not_by_text() {
        assert!(v("0.9.0") < v("0.10.0"));
        assert!(v("0.54.1") < v("0.55.0"));
        assert!(v("1.0.0") > v("0.99.99"));
    }

    // --- target ----------------------------------------------------------------

    #[test]
    fn the_target_is_the_given_version_the_latest_or_the_nodes() {
        assert_eq!(
            choose_target(Some(v("0.55.0")), false).unwrap(),
            Want::Exact(v("0.55.0"))
        );
        assert_eq!(choose_target(None, true).unwrap(), Want::Latest);
        assert_eq!(choose_target(None, false).unwrap(), Want::Node);
        assert!(matches!(
            choose_target(Some(v("0.55.0")), true),
            Err(UpdateError::VersionAndLatest)
        ));
    }

    /// Redirects the latest-release request to the page of a fixed tag, and does nothing else.
    struct Latest(&'static str);

    impl Fetcher for Latest {
        fn get(&self, url: &str, _max: u64) -> Result<Vec<u8>, UpdateError> {
            panic!("nothing is downloaded: {url}")
        }

        fn resolve(&self, url: &str) -> Result<String, UpdateError> {
            assert_eq!(url, latest_url());
            Ok(format!("https://github.com/{REPO}/releases/tag/{}", self.0))
        }
    }

    #[test]
    fn a_given_version_wins_and_asks_nobody() {
        let (version, note) = resolve_target(
            Want::Exact(v("0.50.0")),
            || panic!("the node is not asked"),
            &Latest("v9.9.9"),
        )
        .unwrap();
        assert_eq!((version, note), (v("0.50.0"), None));
    }

    #[test]
    fn the_nodes_version_is_the_target_by_default() {
        let (version, note) =
            resolve_target(Want::Node, || Ok(v("0.54.1")), &Latest("v9.9.9")).unwrap();
        assert_eq!((version, note), (v("0.54.1"), None));
    }

    #[test]
    fn latest_asks_github_and_not_the_node() {
        let (version, note) = resolve_target(
            Want::Latest,
            || panic!("the node is not asked"),
            &Latest("v0.55.0"),
        )
        .unwrap();
        assert_eq!((version, note), (v("0.55.0"), None));
    }

    #[test]
    fn without_a_node_the_latest_is_used_and_the_note_says_why() {
        let (version, note) = resolve_target(
            Want::Node,
            || Err("no node answered".to_string()),
            &Latest("v0.55.0"),
        )
        .unwrap();
        assert_eq!(version, v("0.55.0"));
        let note = note.expect("a note");
        assert!(note.contains("latest"), "{note}");
        assert!(note.contains("no node answered"), "{note}");
    }

    #[test]
    fn the_latest_release_is_the_tag_the_redirect_ends_at() {
        for url in [
            "https://github.com/o/r/releases/tag/v0.55.0",
            "https://github.com/o/r/releases/tag/v0.55.0/",
        ] {
            assert_eq!(latest_from_url(url).unwrap(), v("0.55.0"), "{url}");
        }
        for bad in [
            "https://github.com/o/r/releases",
            "https://github.com/o/r/releases/tag/nightly",
            "https://github.com/o/r/releases/tag/v0.55.0-rc1",
        ] {
            assert!(
                matches!(latest_from_url(bad), Err(UpdateError::LatestAnswer(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_target_older_than_this_mdma_is_said_so() {
        assert_eq!(
            older_note(v("0.55.0"), v("0.54.1")),
            " (older than this mdma)"
        );
        assert_eq!(older_note(v("0.54.1"), v("0.55.0")), "");
        assert_eq!(older_note(v("0.54.1"), v("0.54.1")), "");
    }

    #[test]
    fn homebrew_and_cargo_build_directories_are_refused() {
        for dir in [
            "/opt/homebrew/Cellar/mdma/0.54.1/bin",
            "/home/x/src/mdma/target/release",
            "/home/x/src/mdma/target/debug",
        ] {
            assert!(
                matches!(
                    refuse_managed(Path::new(dir)),
                    Err(UpdateError::Managed { .. })
                ),
                "{dir}"
            );
        }
        for dir in [
            "/usr/local/bin",
            "/Users/x/.local/bin",
            "/opt/homebrew/bin",
            "/home/x/target",
        ] {
            refuse_managed(Path::new(dir)).unwrap();
        }
    }

    #[test]
    fn the_plan_follows_the_versions() {
        assert_eq!(plan(v("0.54.1"), v("0.54.1"), false), Plan::UpToDate);
        assert_eq!(plan(v("0.54.1"), v("0.54.1"), true), Plan::UpToDate);
        assert_eq!(plan(v("0.54.1"), v("0.55.0"), true), Plan::Report);
        assert_eq!(plan(v("0.54.1"), v("0.55.0"), false), Plan::Install);
        // The node may be older: the CLI follows it.
        assert_eq!(plan(v("0.55.0"), v("0.54.1"), false), Plan::Install);
    }

    // --- platform and URLs -----------------------------------------------------

    #[test]
    fn the_platform_picks_the_asset() {
        assert_eq!(
            asset_name("macos", "aarch64").unwrap(),
            "mdma-macos-arm64.tar.gz"
        );
        assert_eq!(
            asset_name("linux", "x86_64").unwrap(),
            "mdma-linux-x86_64.tar.gz"
        );
        for (os, arch) in [
            ("macos", "x86_64"),
            ("linux", "aarch64"),
            ("windows", "x86_64"),
        ] {
            let error = asset_name(os, arch).unwrap_err().to_string();
            assert!(error.contains(&format!("{os}/{arch}")), "{error}");
            assert!(error.contains("macOS arm64, Linux x86_64"), "{error}");
        }
    }

    #[test]
    fn every_asset_is_named_by_the_install_script_and_the_release_workflow() {
        let script = include_str!("../../../scripts/install-mdma.sh");
        let workflow = include_str!("../../../.github/workflows/build-and-package.yml");
        for (_, _, asset) in ASSETS {
            assert!(
                script.contains(asset),
                "install-mdma.sh does not name {asset}"
            );
            assert!(
                workflow.contains(asset),
                "the workflow does not name {asset}"
            );
        }
    }

    #[test]
    fn assets_are_downloaded_from_the_release_of_the_tag() {
        assert_eq!(
            release_url(v("0.55.0"), "SHA256SUMS"),
            "https://github.com/johlrogge/modular-digital-music-array/releases/download/v0.55.0/SHA256SUMS"
        );
    }

    // --- SHA256SUMS ------------------------------------------------------------

    const MAC_SUM: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const LINUX_SUM: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn the_listed_sum_is_the_one_of_the_asset() {
        let sums =
            format!("{MAC_SUM}  mdma-macos-arm64.tar.gz\n{LINUX_SUM} *mdma-linux-x86_64.tar.gz\n");
        assert_eq!(
            listed_sum(&sums, "mdma-macos-arm64.tar.gz")
                .unwrap()
                .to_string(),
            MAC_SUM
        );
        assert_eq!(
            listed_sum(&sums, "mdma-linux-x86_64.tar.gz")
                .unwrap()
                .to_string(),
            LINUX_SUM
        );
        assert!(matches!(
            listed_sum(&sums, "mdma-other.tar.gz"),
            Err(UpdateError::NotListed(_))
        ));
    }

    #[test]
    fn a_line_for_the_asset_that_is_not_in_the_format_is_refused() {
        let asset = "mdma-linux-x86_64.tar.gz";
        let lines = [
            format!("abc  {asset}\n"),
            format!("{}  {asset}\n", "g".repeat(64)),
            format!("{}  {asset}\n", "a".repeat(63)),
            // `*` is a mode of the separator, not part of the name.
            format!("{LINUX_SUM} **{asset}\n"),
            format!("{LINUX_SUM}\t{asset}\n"),
            format!("{LINUX_SUM} {asset}\n"),
            format!("{LINUX_SUM}   {asset}\n"),
            format!(" {LINUX_SUM}  {asset}\n"),
            // A carriage return would be part of the name.
            format!("{LINUX_SUM}  {asset}\r\n"),
        ];
        for sums in lines {
            assert!(
                matches!(
                    listed_sum(&sums, asset),
                    Err(UpdateError::BadListing { .. })
                ),
                "{sums:?}"
            );
        }
    }

    #[test]
    fn an_asset_listed_twice_is_refused_even_with_the_same_sum() {
        let asset = "mdma-linux-x86_64.tar.gz";
        let sums = format!("{LINUX_SUM}  {asset}\n{MAC_SUM} *{asset}\n");
        assert!(matches!(
            listed_sum(&sums, asset),
            Err(UpdateError::DuplicateListing(_))
        ));
        let same = format!("{LINUX_SUM}  {asset}\n{LINUX_SUM}  {asset}\n");
        assert!(matches!(
            listed_sum(&same, asset),
            Err(UpdateError::DuplicateListing(_))
        ));
    }

    #[test]
    fn a_longer_name_that_ends_like_the_asset_is_another_file() {
        let asset = "mdma-linux-x86_64.tar.gz";
        let sums =
            format!("{MAC_SUM}  old-{asset}\n{LINUX_SUM}  {asset}\n{MAC_SUM}  dir/{asset}\n");
        assert_eq!(listed_sum(&sums, asset).unwrap().to_string(), LINUX_SUM);
    }

    #[test]
    fn the_sum_of_known_bytes_is_the_known_sum() {
        assert_eq!(
            Sha256Sum::of(b"abc").to_string(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    // --- archive ---------------------------------------------------------------

    /// Append an entry to `builder` with the header fields written as they are, which the
    /// builder's own `set_path` would not allow (`..`, a prefix).
    fn append_raw(
        builder: &mut tar::Builder<Vec<u8>>,
        (prefix, name): (&str, &str),
        kind: tar::EntryType,
        link: &str,
        data: &[u8],
    ) {
        let mut header = tar::Header::new_ustar();
        let bytes = header.as_mut_bytes();
        bytes[..name.len()].copy_from_slice(name.as_bytes());
        bytes[157..157 + link.len()].copy_from_slice(link.as_bytes());
        bytes[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        header.set_mode(0o755);
        header.set_size(data.len() as u64);
        header.set_entry_type(kind);
        header.set_cksum();
        builder.append(&header, data).unwrap();
    }

    fn append_file(builder: &mut tar::Builder<Vec<u8>>, name: &str, data: &[u8]) {
        append_raw(builder, ("", name), tar::EntryType::Regular, "", data);
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(bytes).unwrap();
        gz.finish().unwrap()
    }

    /// A gzipped tar of `entries` (regular files).
    fn tarball(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (name, data) in entries {
            append_file(&mut builder, name, data);
        }
        gzip(&builder.into_inner().unwrap())
    }

    /// The tarball of a `mdma-tui` and whatever `add` appends: where `mdma` is the question.
    fn tarball_with(add: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        append_file(&mut builder, "mdma-tui", b"the tui");
        add(&mut builder);
        gzip(&builder.into_inner().unwrap())
    }

    #[test]
    fn both_binaries_are_taken_from_the_archive_whatever_else_is_in_it() {
        let big = vec![7u8; 1300];
        let archive = tarball(&[
            ("./README", b"hello"),
            ("mdma-tui", b"the tui"),
            ("mdma", &big),
        ]);
        let files = extract(&archive).unwrap();
        assert_eq!(
            files,
            vec![("mdma", big), ("mdma-tui", b"the tui".to_vec())]
        );
    }

    #[test]
    fn a_binary_missing_from_the_archive_is_named() {
        let archive = tarball(&[("mdma", b"cli")]);
        assert!(matches!(
            extract(&archive),
            Err(UpdateError::MissingFromArchive("mdma-tui"))
        ));
    }

    #[test]
    fn something_that_is_not_a_gzipped_tar_is_a_damaged_archive() {
        assert!(matches!(
            extract(b"definitely not gzip"),
            Err(UpdateError::Archive(_))
        ));
        // A tar cut short in the middle of a file.
        let mut builder = tar::Builder::new(Vec::new());
        append_file(&mut builder, "mdma", &[1u8; 2000]);
        let mut cut = builder.into_inner().unwrap();
        cut.truncate(700);
        assert!(matches!(extract(&gzip(&cut)), Err(UpdateError::Archive(_))));
    }

    #[test]
    fn only_a_regular_file_with_exactly_the_name_of_a_binary_is_taken() {
        use tar::EntryType::{Regular, Symlink};
        type Add = Box<dyn Fn(&mut tar::Builder<Vec<u8>>)>;
        let decoys: [(&str, Add); 5] = [
            (
                "in a directory",
                Box::new(|b| append_raw(b, ("", "dir/mdma"), Regular, "", b"evil")),
            ),
            (
                "outside",
                Box::new(|b| append_raw(b, ("", "../mdma"), Regular, "", b"evil")),
            ),
            (
                "a link",
                Box::new(|b| append_raw(b, ("", "mdma"), Symlink, "/etc/passwd", b"")),
            ),
            (
                "in the prefix field",
                Box::new(|b| append_raw(b, ("dir", "mdma"), Regular, "", b"evil")),
            ),
            (
                "a directory",
                Box::new(|b| append_raw(b, ("", "mdma"), tar::EntryType::Directory, "", b"")),
            ),
        ];
        for (what, add) in decoys {
            let archive = tarball_with(|b| add(b));
            assert!(
                matches!(
                    extract(&archive),
                    Err(UpdateError::MissingFromArchive("mdma"))
                ),
                "{what}"
            );
        }
    }

    #[test]
    fn a_dot_slash_in_front_of_the_name_does_not_matter() {
        let archive = tarball(&[("./mdma", b"cli"), ("./mdma-tui", b"tui")]);
        assert_eq!(
            extract(&archive).unwrap(),
            vec![("mdma", b"cli".to_vec()), ("mdma-tui", b"tui".to_vec())]
        );
    }

    #[test]
    fn a_pax_header_before_a_binary_does_not_hide_it() {
        let archive = tarball_with(|b| {
            b.append_pax_extensions([("comment", &b"made by a test"[..])])
                .unwrap();
            append_file(b, "mdma", b"cli");
        });
        assert_eq!(
            extract(&archive).unwrap(),
            vec![("mdma", b"cli".to_vec()), ("mdma-tui", b"the tui".to_vec())]
        );
    }

    #[test]
    fn a_name_that_is_in_the_archive_twice_is_the_later_one_as_when_unpacked() {
        let archive = tarball(&[
            ("mdma", b"first"),
            ("mdma-tui", b"tui"),
            ("mdma", b"second"),
        ]);
        assert_eq!(
            extract(&archive).unwrap(),
            vec![("mdma", b"second".to_vec()), ("mdma-tui", b"tui".to_vec())]
        );
    }

    #[test]
    fn a_binary_or_a_tar_over_the_limit_is_refused() {
        let archive = tarball(&[("mdma", &[3u8; 1000]), ("mdma-tui", &[4u8; 1000])]);
        assert_eq!(extract_within(&archive, 1 << 20, 1000).unwrap().len(), 2);
        assert!(matches!(
            extract_within(&archive, 1 << 20, 999),
            Err(UpdateError::Archive(_))
        ));
        assert!(matches!(
            extract_within(&archive, 1500, 1000),
            Err(UpdateError::Archive(_))
        ));
    }

    #[test]
    fn what_is_read_may_not_be_more_than_the_limit() {
        assert_eq!(read_capped(&[1u8; 10][..], 10).unwrap(), vec![1u8; 10]);
        assert!(read_capped(&[1u8; 11][..], 10).is_err());
    }

    // --- replacing -------------------------------------------------------------

    /// Serves the files it was given, by URL.
    struct Fake(HashMap<String, Vec<u8>>);

    impl Fetcher for Fake {
        fn get(&self, url: &str, max: u64) -> Result<Vec<u8>, UpdateError> {
            let bytes = self.0.get(url).ok_or_else(|| UpdateError::NotFound {
                url: url.to_string(),
            })?;
            read_capped(&bytes[..], max).map_err(|e| UpdateError::Download {
                url: url.to_string(),
                reason: e.to_string(),
            })
        }

        fn resolve(&self, url: &str) -> Result<String, UpdateError> {
            panic!("nothing is redirected: {url}")
        }
    }

    const ASSET: &str = "mdma-linux-x86_64.tar.gz";

    /// A release of `version` whose tarball holds `mdma` and `mdma-tui`, with `sum` listed
    /// for it (the right one when `None`).
    fn release(version: Version, sum: Option<&str>) -> Fake {
        let archive = tarball(&[("mdma", b"new cli"), ("mdma-tui", b"new tui")]);
        let sums = format!(
            "{}  {ASSET}\n",
            sum.map_or_else(|| Sha256Sum::of(&archive).to_string(), String::from)
        );
        Fake(HashMap::from([
            (release_url(version, ASSET), archive),
            (release_url(version, "SHA256SUMS"), sums.into_bytes()),
        ]))
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn a_verified_release_replaces_both_binaries_and_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("mdma"), b"old cli").unwrap();
        std::fs::write(dir.path().join("mdma-tui"), b"old tui").unwrap();
        std::fs::write(dir.path().join("other"), b"untouched").unwrap();

        download_and_install(&release(v("0.55.0"), None), v("0.55.0"), ASSET, dir.path()).unwrap();

        assert_eq!(std::fs::read(dir.path().join("mdma")).unwrap(), b"new cli");
        assert_eq!(
            std::fs::read(dir.path().join("mdma-tui")).unwrap(),
            b"new tui"
        );
        assert_eq!(
            std::fs::read(dir.path().join("other")).unwrap(),
            b"untouched"
        );
        assert_eq!(mode_of(&dir.path().join("mdma")), 0o755);
        assert_eq!(mode_of(&dir.path().join("mdma-tui")), 0o755);
        assert_eq!(names_in(dir.path()), ["mdma", "mdma-tui", "other"]);
    }

    #[test]
    fn a_missing_tui_is_installed_beside_the_cli() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("mdma"), b"old cli").unwrap();

        download_and_install(&release(v("0.55.0"), None), v("0.55.0"), ASSET, dir.path()).unwrap();

        assert_eq!(
            std::fs::read(dir.path().join("mdma-tui")).unwrap(),
            b"new tui"
        );
        assert_eq!(mode_of(&dir.path().join("mdma-tui")), 0o755);
    }

    #[test]
    fn a_checksum_mismatch_refuses_and_touches_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("mdma"), b"old cli").unwrap();
        std::fs::write(dir.path().join("mdma-tui"), b"old tui").unwrap();
        let wrong = "b".repeat(64);

        let error = download_and_install(
            &release(v("0.55.0"), Some(&wrong)),
            v("0.55.0"),
            ASSET,
            dir.path(),
        )
        .unwrap_err();

        assert!(
            matches!(error, UpdateError::ChecksumMismatch { .. }),
            "{error}"
        );
        assert_eq!(std::fs::read(dir.path().join("mdma")).unwrap(), b"old cli");
        assert_eq!(
            std::fs::read(dir.path().join("mdma-tui")).unwrap(),
            b"old tui"
        );
        assert_eq!(names_in(dir.path()), ["mdma", "mdma-tui"]);
    }

    #[test]
    fn a_release_that_does_not_exist_is_a_download_failure_and_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("mdma"), b"old cli").unwrap();

        let error =
            download_and_install(&Fake(HashMap::new()), v("9.9.9"), ASSET, dir.path()).unwrap_err();

        assert!(matches!(error, UpdateError::NoBinaries(_)), "{error}");
        assert_eq!(error.to_string(), "release 9.9.9 has no prebuilt binaries");
        assert_eq!(names_in(dir.path()), ["mdma"]);
    }

    #[test]
    fn a_sha256sums_over_the_limit_is_refused_before_anything_else_is_downloaded() {
        let dir = tempfile::tempdir().unwrap();
        let mut release = release(v("0.55.0"), None);
        release.0.insert(
            release_url(v("0.55.0"), "SHA256SUMS"),
            vec![b'a'; MAX_SUMS as usize + 1],
        );

        let error = download_and_install(&release, v("0.55.0"), ASSET, dir.path()).unwrap_err();

        assert!(matches!(error, UpdateError::Download { .. }), "{error}");
        assert_eq!(names_in(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn a_directory_that_is_not_writable_is_reported_before_anything_changes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("mdma"), b"old cli").unwrap();
        // Root writes anywhere, so there is nothing to refuse.
        if unsafe { libc::geteuid() } == 0 {
            eprintln!("skipped: running as root, which can write to any directory");
            return;
        }
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();

        let probed = check_writable(dir.path());
        let installed = install(
            dir.path(),
            &[
                ("mdma", b"new cli".to_vec()),
                ("mdma-tui", b"new tui".to_vec()),
            ],
        );
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();

        assert!(matches!(probed, Err(UpdateError::NotWritable(ref d)) if d == dir.path()));
        assert!(matches!(installed, Err(UpdateError::NotWritable(_))));
        assert_eq!(std::fs::read(dir.path().join("mdma")).unwrap(), b"old cli");
        assert_eq!(names_in(dir.path()), ["mdma"]);
    }

    #[test]
    fn a_writable_directory_passes_the_check_and_keeps_no_probe() {
        let dir = tempfile::tempdir().unwrap();
        check_writable(dir.path()).unwrap();
        assert_eq!(names_in(dir.path()), Vec::<String>::new());
    }

    // --- failures --------------------------------------------------------------

    #[test]
    fn an_unwritable_directory_says_to_run_it_with_sudo() {
        let text = failure(
            UpdateError::NotWritable(PathBuf::from("/usr/local/bin")),
            Some(v("0.55.0")),
        )
        .message()
        .to_owned();
        assert!(text.contains("/usr/local/bin is not writable"), "{text}");
        assert!(text.contains("sudo mdma self-update 0.55.0"), "{text}");
    }

    #[test]
    fn version_and_latest_together_is_a_usage_error_and_the_rest_are_refusals() {
        assert!(matches!(
            failure(UpdateError::VersionAndLatest, None),
            Failure::Usage(_)
        ));
        assert!(matches!(
            failure(UpdateError::NotListed("x".into()), None),
            Failure::Runtime(_)
        ));
    }

    // --- command line ----------------------------------------------------------

    #[test]
    fn self_update_takes_an_optional_version_and_two_flags() {
        assert_eq!(parses(&["self-update"]), ["self-update"]);
        assert_eq!(parses(&["self-update", "0.55.0"]), ["self-update"]);
        assert_eq!(
            parses(&["self-update", "v0.55.0", "--check"]),
            ["self-update"]
        );
        assert_eq!(
            parses(&["self-update", "--latest", "--check"]),
            ["self-update"]
        );
        let error = usage_error(&["self-update", "latest"]);
        assert!(error.contains("VERSION"), "{error}");
    }

    #[test]
    fn the_help_says_what_it_does_and_names_the_arguments() {
        let text = help(&["self-update", "--help"]);
        for needed in ["VERSION", "--latest", "--check", "sudo", "Examples:"] {
            assert!(text.contains(needed), "{needed}: {text}");
        }
    }
}
