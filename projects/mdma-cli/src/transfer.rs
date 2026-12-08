use crate::args::{DryRun, ExistingFileArg, OutputDir, StdinDash};
use crate::ctx::Ctx;
use crate::origins::upload_source;
use crate::output::success_unless;
use crate::stdin::{require_stdin_hashes_or_usage, resolve_tracks_or_abort};
use bpaf::{construct, long, Bpaf, Parser};
use color_eyre::eyre::{bail, eyre};
use color_eyre::Result;
use hicli::{Arg, Choice, Success};
use library_ipc_client::TrackInfo;
use music_facts::MusicValue;
use std::path::Path;
use track_formatter::short_hash;

// Stays `#[derive(Bpaf)]`: `--ssh-key`, `--ssh-user` and `--inbox-dir` fall back
// to a default (named in their help text as "(default: X)"), and the key's default is
// checked like a typed value. `ssh_key` and `file` take their help from their `Arg` impls.
#[derive(Debug, Bpaf, Arg)]
pub(crate) struct UploadArgs {
    #[bpaf(external(SshKeyArg::parser))]
    ssh_key: SshKeyArg,

    // Stays a String: no domain rule, the Pi's account name.
    /// SSH user on the Pi (default: mdma)
    #[bpaf(
        long,
        env("MDMA_SSH_USER"),
        argument("SSH_USER"),
        fallback("mdma".to_string())
    )]
    ssh_user: String,

    // Stays a String: no domain rule, a path on the remote Pi (not checked locally).
    /// Remote inbox directory (default: /music/inbox/)
    #[bpaf(
        long,
        env("MDMA_INBOX_DIR"),
        argument("INBOX_DIR"),
        fallback("/music/inbox/".to_string())
    )]
    inbox_dir: String,

    #[bpaf(external(DryRun::parser))]
    dry_run: DryRun,

    #[bpaf(external(ListFiles::parser))]
    list: ListFiles,

    #[bpaf(external(UploadFileArg::parser))]
    file: UploadFileArg,
}

#[cfg(test)]
use inbox_utils::AudioFormat;
use inbox_utils::Upload;

/// With --dry-run, say what would happen to each file, not only how many
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Arg)]
#[arg(long = "list")]
pub(crate) struct ListFiles(pub bool);

/// What an upload takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadInput {
    /// A folder, with every folder in it.
    Folder,
    /// An audio file or a ZIP archive, by its magic bytes.
    File(Upload),
}

/// Folder, audio file or ZIP archive to upload
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "PATH", complete = files)]
pub(crate) struct UploadFileArg {
    pub(crate) path: std::path::PathBuf,
    /// What the path holds.
    pub(crate) kind: UploadInput,
}

impl std::str::FromStr for UploadFileArg {
    type Err = &'static str;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        let as_path = std::path::PathBuf::from(s);
        if as_path.is_dir() {
            return Ok(Self {
                path: as_path,
                kind: UploadInput::Folder,
            });
        }
        let ExistingFileArg(path) = s.parse()?;
        let Some(kind) = inbox_utils::detect_file_type(&path) else {
            return Err("unsupported file type: expected a folder, an audio file or a ZIP archive");
        };
        Ok(Self {
            path,
            kind: UploadInput::File(kind),
        })
    }
}

/// The directory `export` writes to when `--output` is not given.
const DEFAULT_EXPORT_DIR: &str = "./export/";

// `formats` reads the three format options together (and rejects mixing
// `--format` with the per-category options) and takes its help from its `Arg` impl.
#[derive(Debug, PartialEq, Arg)]
pub(crate) struct ExportArgs {
    formats: ExportFormats,
    /// Directory to write to (created if it doesn't exist; default: ./export/)
    output: OutputDir,
}

/// Which export format applies to which tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportFormats {
    /// `--format` (or nothing at all): one format for every track.
    All(ExportFormat),
    /// `--lossless-format` / `--lossy-format`: per source category, `None`
    /// passes that category through unchanged.
    PerCategory {
        lossless: Option<ExportFormat>,
        lossy: Option<ExportFormat>,
    },
}

// The help rows below end in the accepted formats, which hicli appends.

/// Output format for all tracks (default: original; not with --lossless-format or --lossy-format)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "format", metavar = "FORMAT")]
pub(crate) struct AllFormat(Option<ExportFormat>);

/// Output format for lossless sources (lossy ones pass through unchanged)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "lossless-format", metavar = "LOSSLESS_FORMAT")]
pub(crate) struct LosslessFormat(Option<ExportFormat>);

/// Output format for lossy sources (lossless ones pass through unchanged)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "lossy-format", metavar = "LOSSY_FORMAT")]
pub(crate) struct LossyFormat(Option<ExportFormat>);

// Stays hand-written: the three options are read together, and mixing `--format`
// with the other two is a parse error, which a composed struct cannot say.
impl Arg for ExportFormats {
    /// `--format`, or `--lossless-format` / `--lossy-format`; mixing them is an
    /// error, and none at all passes every category through (`PerCategory`).
    fn parser() -> impl Parser<Self> {
        let all = <AllFormat as Arg>::parser();
        let lossless = <LosslessFormat as Arg>::parser();
        let lossy = <LossyFormat as Arg>::parser();
        // Not `construct!([all, per_category])`: when the first alternative
        // fails on a bad name, bpaf would fall through to the second and report
        // "`--format` is not expected" instead of the bad name.
        construct!(all, lossless, lossy).parse(
            |(AllFormat(all), LosslessFormat(lossless), LossyFormat(lossy))| match (
                all, lossless, lossy,
            ) {
                (Some(format), None, None) => Ok(Self::All(format)),
                (None, lossless, lossy) => Ok(Self::PerCategory { lossless, lossy }),
                (Some(_), _, _) => Err(
                    "`--format` cannot be combined with `--lossless-format` or `--lossy-format`",
                ),
            },
        )
    }
}

/// The key `--ssh-key` falls back to.
pub(crate) const DEFAULT_SSH_KEY: &str = "~/.ssh/mdma_pi";

/// Path of an existing SSH key file; a leading `~/` is expanded to the home directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SshKeyArg(pub std::path::PathBuf);

impl std::str::FromStr for SshKeyArg {
    type Err = &'static str;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        Self::parse_with_home(s, std::env::var("HOME").ok().as_deref())
    }
}

impl SshKeyArg {
    /// Parse `s` with the home directory given, so no caller needs the environment.
    fn parse_with_home(s: &str, home: Option<&str>) -> std::result::Result<Self, &'static str> {
        let ExistingFileArg(path) = ExistingFileArg::new(expand_tilde_with(s, home))?;
        Ok(Self(path))
    }

    /// The key, once it is to be used: the default is only a path until then.
    fn require_file(self) -> Result<Self> {
        if !self.0.is_file() {
            bail!("ssh key {}: file does not exist", self.0.display());
        }
        Ok(self)
    }
}

/// `--ssh-key`, from the environment variable `env` or else `default`. A typed
/// value is checked here; the default is not (a dry run needs no key), and
/// [`SshKeyArg::require_file`] checks it when the key is used.
fn ssh_key_option(env: &'static str, default: &'static str) -> impl Parser<SshKeyArg> {
    long("ssh-key")
        .env(env)
        .help(format!("SSH key for SCP transfer (default: {default})").as_str())
        .argument::<String>("SSH_KEY")
        .complete_shell(bpaf::ShellComp::File { mask: None })
        .optional()
        .parse(move |typed| match typed {
            Some(s) => s.parse::<SshKeyArg>().map_err(str::to_string),
            None => Ok(SshKeyArg(expand_tilde_with(
                default,
                std::env::var("HOME").ok().as_deref(),
            ))),
        })
}

impl Arg for SshKeyArg {
    fn parser() -> impl Parser<Self> {
        ssh_key_option("MDMA_SSH_KEY", DEFAULT_SSH_KEY)
    }
}

/// Expand a leading `~/` to the home directory given. An unset or empty home
/// leaves `~/` as typed (it never becomes a path relative to the working
/// directory).
fn expand_tilde_with(path: &str, home: Option<&str>) -> std::path::PathBuf {
    match (path.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) if !home.is_empty() => std::path::PathBuf::from(home).join(rest),
        _ => std::path::PathBuf::from(path),
    }
}

/// SCP a local file to a remote destination.
fn scp_file(
    local_path: &Path,
    remote_user: &str,
    remote_host: &str,
    remote_dir: &str,
    ssh_key: &Path,
) -> Result<()> {
    let dest = format!("{}@{}:{}", remote_user, remote_host, remote_dir);
    let status = std::process::Command::new("scp")
        .args([
            "-i",
            &ssh_key.to_string_lossy(),
            "-o",
            "StrictHostKeyChecking=no",
            "-4",
            &local_path.to_string_lossy(),
            &dest,
        ])
        .status()?;

    if !status.success() {
        bail!(
            "SCP failed for {}",
            local_path.file_name().unwrap_or_default().to_string_lossy()
        );
    }
    Ok(())
}

/// The host to scp to: the resolved node, by IP when known.
fn upload_host(ctx: &Ctx) -> Result<String> {
    ctx.node()
        .remote_host()?
        .map(|(host, ip)| ip.map_or(host, |ip| ip.to_string()))
        .ok_or_else(|| eyre!("Upload requires --node or MDMA_NODE to determine the Pi hostname"))
}

/// Upload a folder, an audio file or a ZIP of audio to the library
///
/// With --dry-run, nothing is sent: every audio file is hashed (the hashes are kept
/// in a cache, never the audio) and the node says which of them it already has. The
/// summary counts the new files, the ones already there (by content, or converted
/// from this original), the ones whose audio is there under other tags, and the ones
/// deleted on the node. Hidden files and folders are skipped. Uploading a folder
/// arrives in the next version; a single file or ZIP still goes by scp.
///
/// # Examples
///
/// ```sh
/// mdma upload ~/Music/new --dry-run
/// mdma upload ~/Music/new --dry-run --list
/// ```
#[hicli::command]
pub(crate) fn upload(args: UploadArgs, ctx: &Ctx) -> Result<Success> {
    use library_ipc_client::InboxPath;

    let UploadArgs {
        ssh_key,
        ssh_user,
        inbox_dir,
        dry_run: DryRun(dry_run),
        list: ListFiles(list),
        file,
    } = args;

    let UploadFileArg {
        path: file,
        kind: input,
    } = file;

    if dry_run {
        return crate::upload_plan::dry_run(ctx, &file, input, list);
    }
    if list {
        bail!("--list goes with --dry-run");
    }
    let UploadInput::File(file_type) = input else {
        bail!("uploading a folder arrives in the next version; add --dry-run to see what it would upload");
    };

    // 1. Host to scp to: the resolved node, by IP when known
    let hostname = upload_host(ctx)?;

    let SshKeyArg(key_path) = ssh_key.require_file()?;

    // 2. Collect audio files to upload
    // (a ZIP of a library is large: unpacked beside the cache, not on a tmpfs)
    let temp_dir =
        crate::upload_plan::scratch_dir(crate::upload_plan::default_scratch_base().as_deref())?;
    let audio_files: Vec<std::path::PathBuf> = match file_type {
        Upload::Zip => {
            println!("Extracting ZIP archive...");
            let extracted = inbox_utils::extract_zip(&file, temp_dir.path())?;
            if extracted.is_empty() {
                bail!("No audio files found in ZIP archive");
            }
            println!("Found {} audio file(s)", extracted.len());
            extracted
        }
        Upload::Audio(_) => vec![file],
    };

    // 3. SCP each file to the Pi's inbox
    for audio_file in &audio_files {
        let filename = audio_file.file_name().unwrap_or_default().to_string_lossy();
        println!("Uploading: {}", filename);
        scp_file(audio_file, &ssh_user, &hostname, &inbox_dir, &key_path)?;
    }

    // 4. Ingest each file via the library service
    let library = ctx.node().library()?;
    let mut success_count = 0;
    let mut fail_count = 0;

    for audio_file in &audio_files {
        let filename = audio_file
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();

        let inbox_path = match InboxPath::new(&filename) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("  FAIL: {} - invalid inbox path: {}", filename, e);
                fail_count += 1;
                continue;
            }
        };

        match library.ingest_file_as(
            &inbox_path,
            &upload_source(),
            vec![MusicValue::Source("upload".to_string())],
        ) {
            Ok(mdma_client::IngestResult::Success { hash, .. }) => {
                let hash_str = hash
                    .as_ref()
                    .map(|h| short_hash(h).to_string())
                    .unwrap_or_default();
                println!("  OK: {} -> {}", filename, hash_str);
                success_count += 1;
            }
            Ok(mdma_client::IngestResult::Pending { message }) => {
                println!("  PENDING: {} - {}", filename, message);
                success_count += 1;
            }
            Ok(mdma_client::IngestResult::Failure { message }) => {
                eprintln!("  FAIL: {} - {}", filename, message);
                fail_count += 1;
            }
            Err(e) => {
                eprintln!("  FAIL: {} - {}", filename, e);
                fail_count += 1;
            }
        }
    }

    println!();
    println!("Done: {} succeeded, {} failed", success_count, fail_count);

    Ok(success_unless(fail_count > 0))
}

/// Build the export URL for a track given an MDMA node hostname.
pub(crate) fn export_url_from_node(node: &str, hash: &str, format: &str) -> String {
    format!("http://{}/export/{}?format={}", node, hash, format)
}

/// Sanitize a single path component by replacing unsafe filesystem characters.
fn sanitize_path_component(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect()
}

/// Budget, in bytes, for the length of the *encoded rekordbox `Location`*
/// (`file://localhost` + percent-encoded, NFD-normalized absolute path) of a
/// NEW export entry.
///
/// rekordbox on macOS rejects paths of about 256 bytes (observed by Joakim:
/// one over-long track name made rekordbox reject the whole XML and halt the
/// import). Two things are unknown, and we are conservative about both:
///
/// 1. Whether the ~256 limit applies to the decoded path or to the
///    percent-encoded Location. We measure the encoded Location, which is
///    never shorter than the decoded path.
/// 2. Whether macOS measures the NFD form (HFS+/APFS-style decomposition) or
///    the NFC form we write. We measure NFD, which is never shorter than NFC.
///
/// The `file://localhost` prefix counts towards the budget too. Existing
/// entries are grandfathered and never shortened (see
/// [`export_dest_path_checked`]), so this only affects new tracks.
pub(crate) const MAX_LOCATION_URI_BYTES: usize = 250;

/// Secondary guard: maximum cost of a directory name (macOS/Windows/Linux
/// limit is 255 bytes; macOS stores names NFD-decomposed, so leave headroom).
const MAX_DIR_NAME_BYTES: usize = 120;

/// Secondary guard: maximum cost of a file name including the extension.
const MAX_FILE_NAME_BYTES: usize = 180;

/// Smallest cost a component is shortened to when spending the path budget.
const MIN_COMPONENT_BYTES: usize = 16;

/// Length of the rekordbox Location URI for `s` taken as an absolute path,
/// measured over its NFD form. Encoding rules come from
/// [`rekordbox_xml::path_to_file_uri`], not duplicated here.
fn location_cost(s: &str) -> usize {
    use unicode_normalization::UnicodeNormalization;
    let nfd: String = s.nfd().collect();
    rekordbox_xml::path_to_file_uri(std::path::Path::new(&nfd)).len()
}

/// Exact byte cost of a path or path component inside the rekordbox Location
/// (NFD, percent-encoded, without the `file://localhost` prefix). Additive
/// over concatenation, so it works per component and per character.
pub(crate) fn path_cost(s: &str) -> usize {
    location_cost(s) - location_cost("")
}

/// File extension of an exported track: fixed for converted formats, derived
/// from the blob path for `Original`.
pub(crate) fn export_extension(format: &ExportFormat, track: &TrackInfo) -> String {
    match format.static_extension() {
        Some(fixed) => fixed.to_string(),
        None => track
            .blob_path
            .as_deref()
            .and_then(|p| std::path::Path::new(p).extension())
            .and_then(|e| e.to_str())
            .unwrap_or("bin")
            .to_lowercase(),
    }
}

/// Normalised key for comparing Location URIs: NFD and lowercase. Existing
/// Locations come from `canonicalize()`, which on HFS+ returns NFD names,
/// while track metadata is NFC; case is folded as in `plan_export`.
fn location_key(uri: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    uri.nfd().collect::<String>().to_lowercase()
}

/// Set of [`location_key`]s of an existing export, for grandfathering.
pub(crate) fn existing_location_set(
    existing: Option<&rekordbox_xml::RekordboxLibrary>,
) -> std::collections::HashSet<String> {
    existing
        .map(|lib| {
            lib.tracks
                .iter()
                .map(|t| location_key(&t.location))
                .collect()
        })
        .unwrap_or_default()
}

/// Stable FNV-1a hash used to disambiguate truncated names.
fn fnv1a(s: &str) -> u32 {
    s.bytes().fold(0x811c_9dc5_u32, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}

/// Shorten `s` so its cost is at most `max_cost` (but never below
/// [`MIN_COMPONENT_BYTES`]). Strings that already fit are returned unchanged.
/// Truncation happens on a char boundary, trailing spaces/dots are trimmed
/// (Windows rejects them) and a `~<hash of the full name>` suffix is appended
/// so that two different long names never collapse onto the same path.
fn shorten_component(s: &str, max_cost: usize) -> String {
    if path_cost(s) <= max_cost {
        return s.to_string();
    }
    let suffix = format!("~{:08x}", fnv1a(s));
    let budget = max_cost
        .max(MIN_COMPONENT_BYTES)
        .saturating_sub(suffix.len());
    let mut used = 0;
    let mut kept = String::new();
    for c in s.chars() {
        let cost = path_cost(c.encode_utf8(&mut [0; 4]));
        if used + cost > budget {
            break;
        }
        used += cost;
        kept.push(c);
    }
    let trimmed = kept.trim_end_matches([' ', '.']);
    format!("{trimmed}{suffix}")
}

/// Build the destination path for an exported track and report whether it
/// fits [`MAX_LOCATION_URI_BYTES`].
///
/// Layout: `<output>/<artist>/<album>/<title>.<ext>`
///
/// Components are sanitized first. If the resulting unshortened path is
/// already an entry of the existing export (`existing_locations`: lowercased
/// Location URIs), it is returned as-is and reported as fitting: renaming a
/// previously exported file would make rekordbox see a new track and lose its
/// cues. Otherwise components are shortened: per-component caps, then (if the
/// whole path is still too long) title first, album, artist.
/// Paths within all limits are returned byte-identical to the unlimited form.
pub(crate) fn export_dest_path_checked(
    output: &std::path::Path,
    track: &TrackInfo,
    ext: &str,
    existing_locations: &std::collections::HashSet<String>,
) -> (std::path::PathBuf, bool) {
    let mut artist = sanitize_path_component(track.artist.as_deref().unwrap_or("Unknown Artist"));
    let mut album = sanitize_path_component(track.album.as_deref().unwrap_or("Unknown Album"));
    let mut title = sanitize_path_component(track.title.as_deref().unwrap_or("Unknown"));
    let dot_ext = format!(".{ext}");
    let ext_cost = path_cost(&dot_ext);

    let unshortened = output
        .join(&artist)
        .join(&album)
        .join(format!("{title}{dot_ext}"));
    let unshortened_location = rekordbox_xml::path_to_file_uri(&unshortened);
    let unshortened_location = location_key(&unshortened_location);
    if existing_locations.contains(&unshortened_location) {
        return (unshortened, true);
    }

    artist = shorten_component(&artist, MAX_DIR_NAME_BYTES);
    album = shorten_component(&album, MAX_DIR_NAME_BYTES);
    title = shorten_component(&title, MAX_FILE_NAME_BYTES.saturating_sub(ext_cost));

    let build = |artist: &str, album: &str, title: &str| {
        output
            .join(artist)
            .join(album)
            .join(format!("{title}{dot_ext}"))
    };
    let total = |p: &std::path::Path| location_cost(&p.to_string_lossy());

    // Spend the whole-path budget: title first, then album, then artist.
    // A name shortened twice is re-hashed from its first shortened form, which
    // embeds the first hash, so distinct originals stay distinct.
    for which in 0..3 {
        let over = total(&build(&artist, &album, &title)).saturating_sub(MAX_LOCATION_URI_BYTES);
        if over == 0 {
            break;
        }
        let field = match which {
            0 => &mut title,
            1 => &mut album,
            _ => &mut artist,
        };
        let cost = path_cost(field);
        let target = cost.saturating_sub(over).max(MIN_COMPONENT_BYTES);
        if target < cost {
            *field = shorten_component(field, target);
        }
    }

    let path = build(&artist, &album, &title);
    let fits = total(&path) <= MAX_LOCATION_URI_BYTES;
    (path, fits)
}

/// Build the destination path for an exported track with no existing export
/// to preserve (see [`export_dest_path_checked`]).
///
/// Missing metadata falls back to `"Unknown Artist"`, `"Unknown Album"`, `"Unknown"`.
fn export_dest_path(output: &std::path::Path, track: &TrackInfo, ext: &str) -> std::path::PathBuf {
    export_dest_path_checked(output, track, ext, &std::collections::HashSet::new()).0
}

/// Build the shared blocking HTTP client used by export handlers.
///
/// Pins the node's known IPv4 address via `resolve_to_addrs`; without one,
/// resolves `node` (using avahi for `.local` hostnames) so the request succeeds
/// even in environments where mDNS is not wired into the system resolver (e.g.
/// Nix-glibc).  HTTP on port 80 is used; the URL hostname is kept as-is so
/// virtual-host routing on the server side is unaffected.
pub(crate) fn build_http_client(
    node: &str,
    known_ip: Option<std::net::Ipv4Addr>,
) -> Result<reqwest::blocking::Client> {
    use std::net::{IpAddr, SocketAddr};

    let ip_str = match known_ip {
        Some(ip) => ip.to_string(),
        None => nng_transport::resolve_hostname_to_ipv4(node).map_err(|e| {
            color_eyre::eyre::eyre!(
                "Failed to resolve '{}' to an IP address: {}. \
                 Try passing an explicit IP with --node <ip>.",
                node,
                e
            )
        })?,
    };
    let ip: IpAddr = ip_str.parse().map_err(|e| {
        color_eyre::eyre::eyre!("Resolved address '{}' is not a valid IP: {}", ip_str, e)
    })?;
    let addr = SocketAddr::new(ip, 80);

    reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        // In blocking reqwest `timeout` bounds the wait for the response headers (which
        // covers a server-side transcode) and each single read (which catches a stalled
        // body). The transfer as a whole is unbounded: a long export streams as long
        // as bytes keep arriving.
        .timeout(std::time::Duration::from_secs(300))
        .resolve_to_addrs(node, &[addr])
        .build()
        .map_err(|e| color_eyre::eyre::eyre!("Failed to build HTTP client: {}", e))
}

/// Outcome of a single track download attempt.
pub(crate) enum DownloadOutcome {
    Success {
        dest: std::path::PathBuf,
        size: u64,
        ext: String,
    },
    Failure {
        error: String,
    },
}

/// Result of a single track download attempt.
///
/// Carries enough information for both the plain export summary and the
/// Rekordbox XML builder.
pub(crate) struct DownloadAttempt {
    pub(crate) track: TrackInfo,
    pub(crate) outcome: DownloadOutcome,
}

/// Download a list of tracks to `output`, resolving each track's format via
/// `resolve_format`.  Progress is printed to stderr.  Returns one
/// `DownloadAttempt` per input track, in order.
///
/// `dest_for(track, ext)` gives the destination path of a track, so callers
/// that planned destinations up front (rekordbox export) download to exactly
/// the planned path.
pub(crate) fn download_tracks(
    node: &str,
    tracks: &[TrackInfo],
    http: &reqwest::blocking::Client,
    resolve_format: impl Fn(&TrackInfo) -> ExportFormat,
    dest_for: impl Fn(&TrackInfo, &str) -> std::path::PathBuf,
) -> Vec<DownloadAttempt> {
    use std::io::Write;

    let total = tracks.len();
    let mut results: Vec<DownloadAttempt> = Vec::with_capacity(total);

    for (idx, track) in tracks.iter().enumerate() {
        let full_hash = track.content_hash.as_str();
        let resolved_format = resolve_format(track);
        let format_param = resolved_format.format_param();
        let url = export_url_from_node(node, full_hash, format_param);

        eprint!("[{}/{}] Downloading {} ... ", idx + 1, total, full_hash);
        let _ = std::io::stderr().flush();

        // Determine extension: fixed for converted formats, derived from blob_path for Original.
        let ext = export_extension(&resolved_format, track);

        let dest = dest_for(track, &ext);

        let outcome = match download_to(http, &url, &dest) {
            Ok(size) => {
                eprintln!("OK  {} ({} bytes)", dest.display(), size);
                DownloadOutcome::Success {
                    dest,
                    size,
                    ext: ext.to_string(),
                }
            }
            Err(e) => {
                eprintln!("FAILED ({})", e);
                DownloadOutcome::Failure {
                    error: e.to_string(),
                }
            }
        };
        results.push(DownloadAttempt {
            track: track.clone(),
            outcome,
        });
    }

    results
}

/// `dest` with `suffix` appended to its file name (`a.flac` -> `a.flac.part`).
fn sibling_path(dest: &Path, suffix: &str) -> std::path::PathBuf {
    let mut name = dest.as_os_str().to_owned();
    name.push(suffix);
    std::path::PathBuf::from(name)
}

/// Download `url` to `dest`, streaming into `dest.part` and renaming it into
/// place once its length matches what the server promised.
///
/// A partial file from an earlier attempt is resumed with `Range` and `If-Range`
/// (the ETag is kept in `dest.part.etag`): a 206 appends, a 200 (the file
/// changed, or the server ignores ranges) restarts from empty. A body that ends
/// short is a failure and keeps `dest.part` for the next attempt.
///
/// A partial file that cannot be resumed (the response carried no ETag) is
/// removed on failure, so no stale bytes are left behind.
pub(crate) fn download_to(
    http: &reqwest::blocking::Client,
    url: &str,
    dest: &Path,
) -> std::result::Result<u64, DownloadError> {
    use reqwest::header::{CONTENT_LENGTH, CONTENT_RANGE, ETAG, IF_RANGE, RANGE};
    use reqwest::StatusCode;

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(DownloadError::Io)?;
    }
    let part = sibling_path(dest, ".part");
    let etag_file = sibling_path(dest, ".part.etag");

    let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    let saved_etag = std::fs::read_to_string(&etag_file)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut request = http.get(url);
    // resume only a partial file whose version we can check
    if let (true, Some(etag)) = (have > 0, &saved_etag) {
        request = request
            .header(RANGE, format!("bytes={}-", have))
            .header(IF_RANGE, etag.as_str());
    }
    let mut response = request
        .send()
        .map_err(|e| DownloadError::Network(e.to_string()))?;

    let discard = |reason: &'static str| {
        let _ = std::fs::remove_file(&part);
        let _ = std::fs::remove_file(&etag_file);
        DownloadError::Discarded(reason)
    };
    // (append to the partial file, the length the server promised, the ETag of a fresh
    // start, written once the partial file is truncated)
    let (append, expected_total, new_etag) = match response.status() {
        StatusCode::PARTIAL_CONTENT => {
            let (start, total) = response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range)
                .ok_or_else(|| discard("206 without a usable Content-Range"))?;
            if start != have {
                return Err(discard("the server resumed at another byte than asked"));
            }
            (true, total, None)
        }
        StatusCode::OK => {
            let length = response
                .headers()
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok());
            let etag = response
                .headers()
                .get(ETAG)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            // The old sidecar describes bytes that are about to be truncated: drop it
            // now, and write the new one only once the file is truncated, so no
            // moment (or crash) leaves old bytes labelled with the new ETag.
            let _ = std::fs::remove_file(&etag_file);
            (false, length, etag)
        }
        // the partial file is not part of what the server has now
        StatusCode::RANGE_NOT_SATISFIABLE => return Err(discard("HTTP 416")),
        other => return Err(DownloadError::Http(other)),
    };

    match receive(
        &mut response,
        &part,
        append,
        expected_total,
        new_etag.as_deref().map(|etag| (etag_file.as_path(), etag)),
    ) {
        Ok(size) => {
            std::fs::rename(&part, dest).map_err(DownloadError::Io)?;
            let _ = std::fs::remove_file(&etag_file);
            Ok(size)
        }
        Err(e) => {
            // without a sidecar the partial file cannot be resumed
            if !etag_file.exists() {
                let _ = std::fs::remove_file(&part);
            }
            Err(e)
        }
    }
}

/// Write the response body to `part` (appending or from empty) and check its
/// length against the promised `expected_total`. `sidecar` (path, ETag) is written
/// right after a truncating open succeeds, before the first body byte.
fn receive(
    response: &mut impl std::io::Read,
    part: &Path,
    append: bool,
    expected_total: Option<u64>,
    sidecar: Option<(&Path, &str)>,
) -> std::result::Result<u64, DownloadError> {
    use std::io::Write;

    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .open(part)
        .map_err(DownloadError::Io)?;
    if let Some((path, etag)) = sidecar {
        std::fs::write(path, etag).map_err(DownloadError::Io)?;
    }
    let mut buf = vec![0u8; 64 * 1024];
    let mut result = Ok(());
    loop {
        match response.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Err(e) = file.write_all(&buf[..n]) {
                    result = Err(DownloadError::Io(e));
                    break;
                }
            }
            Err(e) => {
                result = Err(DownloadError::Network(e.to_string()));
                break;
            }
        }
    }
    result?;
    file.sync_all().map_err(DownloadError::Io)?;
    let have = file.metadata().map_err(DownloadError::Io)?.len();
    match expected_total {
        Some(total) if have != total => Err(DownloadError::Incomplete { have, total }),
        _ => Ok(have),
    }
}

/// Why a download did not finish.
#[derive(Debug)]
pub(crate) enum DownloadError {
    /// The server answered with this status.
    Http(reqwest::StatusCode),
    /// The body ended short; the partial file is kept when it can be resumed.
    Incomplete { have: u64, total: u64 },
    /// The partial file did not fit the server's file and was deleted.
    Discarded(&'static str),
    /// Reading or writing a local file.
    Io(std::io::Error),
    /// Connecting, or reading the response.
    Network(String),
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(status) => write!(f, "HTTP {}", status),
            Self::Incomplete { have, total } => {
                write!(f, "incomplete download: {} of {} bytes", have, total)
            }
            Self::Discarded(why) => write!(f, "{}, the partial file was discarded", why),
            Self::Io(e) => write!(f, "write error: {}", e),
            Self::Network(e) => write!(f, "{}", e),
        }
    }
}

impl std::error::Error for DownloadError {}

/// The first byte and, when stated, the total length of a
/// `Content-Range: bytes <start>-<end>/<total>` value. A total that does not
/// end at `end` is no usable range.
fn parse_content_range(value: &str) -> Option<(u64, Option<u64>)> {
    let range = value.trim().strip_prefix("bytes ")?;
    let (span, total) = range.split_once('/')?;
    let (start, end) = span.split_once('-')?;
    let (start, end): (u64, u64) = (start.parse().ok()?, end.parse().ok()?);
    let total = match total {
        "*" => None,
        n => Some(n.parse::<u64>().ok()?),
    };
    if total.is_some_and(|t| end.checked_add(1) != Some(t)) {
        return None;
    }
    Some((start, total))
}

/// Resolve the export format for a track based on its source extension and CLI flags.
///
/// Priority:
/// 1. `--format` — applies to all tracks unconditionally.
/// 2. `--lossless-format` / `--lossy-format` — applied per source category.
/// 3. No flags — defaults to `ExportFormat::Original` (pass-through).
fn resolve_export_format(blob_path: Option<&str>, formats: &ExportFormats) -> ExportFormat {
    // If --format is given, use it for everything.
    let (lossless_format, lossy_format) = match formats {
        ExportFormats::All(fmt) => return *fmt,
        ExportFormats::PerCategory { lossless, lossy } => (lossless, lossy),
    };

    // If neither category flag is given, default to Original.
    if lossless_format.is_none() && lossy_format.is_none() {
        return ExportFormat::Original;
    }

    // Classify the source file by extension.
    let ext = blob_path
        .and_then(|p| std::path::Path::new(p).extension())
        .and_then(|e| e.to_str())
        .unwrap_or("");

    match audio_transcoder::FormatCategory::from_extension(ext) {
        Some(audio_transcoder::FormatCategory::Lossless) => {
            lossless_format.unwrap_or(ExportFormat::Original)
        }
        Some(audio_transcoder::FormatCategory::Lossy) => {
            lossy_format.unwrap_or(ExportFormat::Original)
        }
        None => ExportFormat::Original,
    }
}

/// Export tracks from the library to local files
///
/// Give `-` to read content hashes from stdin (one per line, pipe-friendly).
/// Compatible with search output: `mdma search --artist CBL | mdma export -`
///
/// # Examples
///
/// ```sh
/// mdma search --artist CBL | mdma export -
/// mdma search --artist CBL | mdma export --format aiff -
/// mdma search --artist CBL | mdma export --format wav --output ./archive/ -
/// mdma search --artist CBL | mdma export --lossless-format aiff --lossy-format wav -
/// ```
#[hicli::command]
pub(crate) fn export(args: ExportArgs, _stdin: StdinDash, ctx: &Ctx) -> Result<Success> {
    let ExportArgs {
        formats,
        output: OutputDir(output),
    } = args;
    let output = output.unwrap_or_else(|| std::path::PathBuf::from(DEFAULT_EXPORT_DIR));
    let library = ctx.node().library()?;

    let (node, node_ip) = ctx.node().require_node()?;

    // Read hashes from stdin
    let raw_hashes =
        require_stdin_hashes_or_usage(&["Usage: mdma search --artist CBL | mdma export -"])?;

    // Resolve each hash (short or full) to a full TrackInfo via the library
    let tracks = resolve_tracks_or_abort(&library, raw_hashes)?;

    let http = build_http_client(&node, node_ip)?;

    let results = download_tracks(
        &node,
        &tracks,
        &http,
        |track| resolve_export_format(track.blob_path.as_deref(), &formats),
        |track, ext| export_dest_path(&output, track, ext),
    );

    // Summary
    let success_count = results
        .iter()
        .filter(|r| matches!(r.outcome, DownloadOutcome::Success { .. }))
        .count();
    let total_bytes: u64 = results
        .iter()
        .filter_map(|r| {
            if let DownloadOutcome::Success { size, .. } = &r.outcome {
                Some(*size)
            } else {
                None
            }
        })
        .sum();
    let fail_count = results
        .iter()
        .filter(|r| matches!(r.outcome, DownloadOutcome::Failure { .. }))
        .count();
    eprintln!();
    eprintln!(
        "Done: {} exported ({} bytes), {} failed",
        success_count, total_bytes, fail_count
    );

    if fail_count > 0 {
        eprintln!();
        eprintln!("Failed tracks:");
        for (r, error) in results.iter().filter_map(|r| {
            if let DownloadOutcome::Failure { error } = &r.outcome {
                Some((r, error.as_str()))
            } else {
                None
            }
        }) {
            eprintln!("  {} — {}", r.track.content_hash, error);
        }
    }

    Ok(success_unless(fail_count > 0))
}

/// Audio format (default: original)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Choice, Arg)]
#[arg(long = "format", metavar = "FORMAT")]
pub(crate) enum ExportFormat {
    /// Transfer the file without conversion (default)
    Original,
    /// Convert to AIFF
    Aiff,
    /// Convert to WAV
    Wav,
}

impl ExportFormat {
    /// Return the fixed file extension for converted formats, or `None` for `Original`.
    pub(crate) fn static_extension(&self) -> Option<&'static str> {
        self.to_transcoder_format().map(|format| format.extension())
    }

    /// What the node's console converts to for this choice (CDJ-safe), or `None`
    /// for `Original`.
    pub(crate) fn to_transcoder_format(self) -> Option<audio_transcoder::ExportFormat> {
        match self {
            Self::Original => None,
            Self::Aiff => Some(audio_transcoder::ExportFormat::Aiff(
                audio_transcoder::PcmQuality::CDJ,
            )),
            Self::Wav => Some(audio_transcoder::ExportFormat::Wav(
                audio_transcoder::PcmQuality::CDJ,
            )),
        }
    }

    /// Format string to pass in the `?format=` query parameter.
    pub(crate) fn format_param(&self) -> &'static str {
        self.name()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{failure_text, local_ctx, run_arg, track, usage_error};

    #[test]
    fn upload_needs_a_remote_node() {
        assert_eq!(
            failure_text(upload_host(&local_ctx())),
            "Upload requires --node or MDMA_NODE to determine the Pi hostname"
        );
    }

    use pretty_assertions::assert_eq;

    #[test]
    fn upload_file_arg_parser_checks_the_file() {
        use std::io::Write;
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(b"fLaC").unwrap();
        let path = file.path().to_str().unwrap();
        let arg = run_arg::<UploadFileArg>(&[path]).unwrap();
        assert_eq!(
            arg.kind,
            UploadInput::File(Upload::Audio(AudioFormat::Flac))
        );
        assert_eq!(arg.path, file.path());

        let err = run_arg::<UploadFileArg>(&["/definitely/not/here.flac"]).unwrap_err();
        assert!(err.ends_with("`PATH`: file does not exist"), "{err}");
        assert!(run_arg::<UploadFileArg>(&[]).is_err());
    }

    #[test]
    fn upload_takes_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        let arg = run_arg::<UploadFileArg>(&[path]).unwrap();
        assert_eq!(arg.kind, UploadInput::Folder);
        assert_eq!(arg.path, dir.path());
    }

    #[test]
    fn upload_dry_run_and_list_are_switches_and_need_no_key() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_str().unwrap();
        // An explicit key: MDMA_SSH_KEY may be set (CI) to a path that does not exist, and a
        // typed or environment key is checked at parse time. That a missing *default* key
        // parses is covered by `a_missing_default_ssh_key_fails_when_it_is_used_not_when_parsed`.
        let args = run_arg::<UploadArgs>(&["--ssh-key", KEY, "--dry-run", "--list", path]).unwrap();
        assert_eq!((args.dry_run, args.list), (DryRun(true), ListFiles(true)));
        assert_eq!(args.file.kind, UploadInput::Folder);

        let args = run_arg::<UploadArgs>(&["--ssh-key", KEY, path]).unwrap();
        assert_eq!((args.dry_run, args.list), (DryRun(false), ListFiles(false)));
    }

    #[test]
    fn upload_help_names_dry_run_list_and_path() {
        let help = crate::test_support::help(&["upload", "--help"]);
        let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
        for wanted in ["--dry-run", "--list", "PATH", "Folder, audio file or ZIP"] {
            assert!(help.contains(wanted), "{wanted}: {help}");
        }
    }

    #[test]
    fn a_folder_is_not_uploaded_without_dry_run_yet() {
        let dir = tempfile::tempdir().unwrap();
        let args =
            run_arg::<UploadArgs>(&["--ssh-key", KEY, dir.path().to_str().unwrap()]).unwrap();
        let text = failure_text(upload(args, &local_ctx()));
        assert!(text.contains("arrives in the next version"), "{text}");
    }

    #[test]
    fn list_needs_dry_run() {
        let dir = tempfile::tempdir().unwrap();
        let args =
            run_arg::<UploadArgs>(&["--ssh-key", KEY, "--list", dir.path().to_str().unwrap()])
                .unwrap();
        let text = failure_text(upload(args, &local_ctx()));
        assert!(text.contains("--list goes with --dry-run"), "{text}");
    }

    #[test]
    fn ssh_key_arg_parser_checks_the_key_file() {
        let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        assert_eq!(
            run_arg::<SshKeyArg>(&["--ssh-key", manifest]),
            Ok(SshKeyArg(std::path::PathBuf::from(manifest)))
        );
        let err = run_arg::<SshKeyArg>(&["--ssh-key", "/definitely/not/here"]).unwrap_err();
        assert!(err.contains("file does not exist"), "{err}");
        assert!(!err.contains("'/definitely"), "{err}");
    }

    #[test]
    fn a_missing_default_ssh_key_fails_when_it_is_used_not_when_parsed() {
        let Ok(parsed) = ssh_key_option(
            "MDMA_TEST_SSH_KEY_NEVER_SET",
            "/definitely/not/a/default/key",
        )
        .to_options()
        .run_inner(&[] as &[&str]) else {
            panic!("a missing default parses");
        };
        let text = failure_text(parsed.require_file());
        assert!(
            text.contains("ssh key /definitely/not/a/default/key: file does not exist"),
            "{text}"
        );
    }

    #[test]
    fn ssh_key_option_falls_back_to_an_existing_default() {
        let parsed = ssh_key_option("MDMA_TEST_SSH_KEY_NEVER_SET", KEY)
            .to_options()
            .run_inner(&[] as &[&str])
            .ok();
        assert_eq!(parsed, Some(SshKeyArg(std::path::PathBuf::from(KEY))));
    }

    #[test]
    fn export_args_read_formats_and_output() {
        assert_eq!(
            run_arg::<ExportArgs>(&["--format", "wav", "--output", "out"]).unwrap(),
            ExportArgs {
                formats: ExportFormats::All(ExportFormat::Wav),
                output: OutputDir(Some(std::path::PathBuf::from("out"))),
            }
        );
        assert_eq!(
            run_arg::<ExportArgs>(&[]).unwrap(),
            ExportArgs {
                formats: ExportFormats::PerCategory {
                    lossless: None,
                    lossy: None
                },
                output: OutputDir(None),
            }
        );
        assert_eq!(DEFAULT_EXPORT_DIR, "./export/");
    }

    #[test]
    fn export_formats_parser_reads_one_format_for_all() {
        assert_eq!(
            run_arg::<ExportFormats>(&["--format", "wav"]),
            Ok(ExportFormats::All(ExportFormat::Wav))
        );
    }

    #[test]
    fn export_formats_parser_reads_per_category_formats() {
        assert_eq!(
            run_arg::<ExportFormats>(&[]),
            Ok(ExportFormats::PerCategory {
                lossless: None,
                lossy: None
            })
        );
        assert_eq!(
            run_arg::<ExportFormats>(&["--lossy-format", "aiff"]),
            Ok(ExportFormats::PerCategory {
                lossless: None,
                lossy: Some(ExportFormat::Aiff)
            })
        );
        assert_eq!(
            run_arg::<ExportFormats>(&["--lossless-format", "wav", "--lossy-format", "aiff"]),
            Ok(ExportFormats::PerCategory {
                lossless: Some(ExportFormat::Wav),
                lossy: Some(ExportFormat::Aiff)
            })
        );
    }

    #[test]
    fn export_formats_parser_rejects_mixing_and_unknown_names() {
        for args in [
            ["--format", "wav", "--lossy-format", "wav"],
            ["--lossy-format", "wav", "--format", "wav"],
            ["--format", "wav", "--lossless-format", "wav"],
        ] {
            let err = run_arg::<ExportFormats>(&args).unwrap_err();
            assert!(
                err.contains(
                    "`--format` cannot be combined with `--lossless-format` or `--lossy-format`"
                ),
                "{err}"
            );
        }
        let err = run_arg::<ExportFormats>(&["--format", "flac"]).unwrap_err();
        assert!(err.contains("`--format`"), "{err}");
        assert!(
            err.contains("expected `original`, `aiff` or `wav`"),
            "{err}"
        );
    }

    #[test]
    fn upload_help_names_its_defaults_in_the_row_text() {
        let help = crate::test_support::help(&["upload", "--help"]);
        let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
        for row in [
            "SSH key for SCP transfer (default: ~/.ssh/mdma_pi)",
            "SSH user on the Pi (default: mdma)",
            "Remote inbox directory (default: /music/inbox/)",
        ] {
            assert!(help.contains(row), "{row}: {help}");
        }
        assert!(!help.contains("[default:"), "{help}");
    }

    #[test]
    fn export_help_lists_the_formats_that_are_accepted() {
        let help = crate::test_support::help(&["export", "--help"]);
        // (the help wraps long rows)
        let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(help.contains("[original, aiff, wav]"), "{help}");
        for wrong in ["flac, wav, aiff", "mp3, ogg, opus"] {
            assert!(!help.contains(wrong), "{wrong}: {help}");
        }
        // The appended formats follow a closed remark, so they do not read as
        // part of the "conflicts" sentence.
        assert!(
            help.contains("not with --lossless-format or --lossy-format)"),
            "{help}"
        );
    }

    // ── upload file argument ─────────────────────────────────────────────────

    /// An existing key file, so the default key location does not matter.
    const KEY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");

    fn upload_file(file: &str) -> UploadFileArg {
        run_arg::<UploadArgs>(&["--ssh-key", KEY, file])
            .unwrap_or_else(|e| panic!("upload {file}: {e}"))
            .file
    }

    fn upload_usage_error(file: &str) -> String {
        usage_error(&["upload", "--ssh-key", KEY, file])
    }

    #[test]
    fn ssh_key_must_be_an_existing_file() {
        assert_eq!(
            KEY.parse::<SshKeyArg>(),
            Ok(SshKeyArg(std::path::PathBuf::from(KEY)))
        );
        assert!("/definitely/not/a/key".parse::<SshKeyArg>().is_err());
        assert!(env!("CARGO_MANIFEST_DIR").parse::<SshKeyArg>().is_err());
    }

    #[test]
    fn tilde_expands_only_against_a_non_empty_home() {
        use std::path::PathBuf;
        assert_eq!(
            expand_tilde_with("~/.ssh/k", Some("/h")),
            PathBuf::from("/h/.ssh/k")
        );
        for home in [None, Some("")] {
            assert_eq!(
                expand_tilde_with("~/.ssh/k", home),
                PathBuf::from("~/.ssh/k")
            );
        }
        assert_eq!(expand_tilde_with("/k", Some("/h")), PathBuf::from("/k"));
    }

    #[test]
    fn ssh_key_expands_a_leading_tilde() {
        let home = tempfile::tempdir().expect("temp dir");
        let key = home.path().join("key");
        std::fs::write(&key, b"key").expect("write key");
        let parsed = SshKeyArg::parse_with_home("~/key", home.path().to_str());
        assert_eq!(parsed, Ok(SshKeyArg(key)));
    }

    fn file_with(bytes: &[u8]) -> tempfile::NamedTempFile {
        use std::io::Write;
        let mut f = tempfile::NamedTempFile::new().unwrap();
        f.write_all(bytes).unwrap();
        f
    }

    #[test]
    fn upload_rejects_a_missing_file() {
        let err = upload_usage_error("/definitely/not/here.flac");
        assert!(
            err.contains("`/definitely/not/here.flac`: `PATH`: file does not exist"),
            "message: {err}"
        );
    }

    #[test]
    fn upload_rejects_unsupported_file_types() {
        let file = file_with(b"just some text");
        let err = upload_usage_error(file.path().to_str().unwrap());
        assert!(err.contains("unsupported file type"), "{err}");
    }

    #[test]
    fn upload_rejects_iff_and_riff_files_that_are_not_audio() {
        for magic in [&b"FORM\0\0\0\x048SVXVHDR"[..], b"RIFF\x04\0\0\0AVI LIST"] {
            let file = file_with(magic);
            let err = upload_usage_error(file.path().to_str().unwrap());
            assert!(err.contains("unsupported file type"), "{magic:?}: {err}");
        }
    }

    #[test]
    fn upload_accepts_audio_and_zip_by_magic_bytes() {
        for (magic, kind) in [
            (&b"fLaC"[..], Upload::Audio(AudioFormat::Flac)),
            (&[0xFF, 0xFB, 0x90, 0x00], Upload::Audio(AudioFormat::Mp3)),
            (b"RIFF\x04\0\0\0WAVEfmt ", Upload::Audio(AudioFormat::Wav)),
            (b"FORM\0\0\0\x04AIFF", Upload::Audio(AudioFormat::Aiff)),
            (
                b"\0\0\0\x18ftypM4A \0\0\0\0",
                Upload::Audio(AudioFormat::M4a),
            ),
            (b"PK\x03\x04", Upload::Zip),
        ] {
            let file = file_with(magic);
            let arg = upload_file(file.path().to_str().unwrap());
            assert_eq!(arg.kind, UploadInput::File(kind), "{magic:?}");
            assert_eq!(arg.path, file.path());
        }
    }

    // ── Export helpers ────────────────────────────────────────────────────────

    #[test]
    fn export_url_builds_from_node_aiff() {
        let url = export_url_from_node("mdma-909.local", "sha256:abcd1234", "aiff");
        assert_eq!(
            url,
            "http://mdma-909.local/export/sha256:abcd1234?format=aiff"
        );
    }

    #[test]
    fn export_url_builds_from_node_wav() {
        let url = export_url_from_node("mdma-909.local", "sha256:abcd1234", "wav");
        assert_eq!(
            url,
            "http://mdma-909.local/export/sha256:abcd1234?format=wav"
        );
    }

    #[test]
    fn export_url_builds_with_original_format() {
        // Original passes format=original in the query string
        let url = export_url_from_node("mdma-909.local", "sha256:abcd1234", "original");
        assert_eq!(
            url,
            "http://mdma-909.local/export/sha256:abcd1234?format=original"
        );
    }

    // ── export_dest_path builds artist/album/title hierarchy ─────────────────

    fn make_track_full(artist: &str, album: &str, title: &str, blob_path: &str) -> TrackInfo {
        use library_ipc_client::DurationSeconds;
        TrackInfo {
            title: Some(title.to_string()),
            artist: Some(artist.to_string()),
            album: Some(album.to_string()),
            duration: Some(DurationSeconds::new(300)),
            blob_path: Some(blob_path.to_string()),
            ..track("sha256:aa000001")
        }
    }

    #[test]
    fn export_dest_path_uses_artist_album_title() {
        let track = make_track_full(
            "Carbon Based Lifeforms",
            "Twentythree",
            "Polyrytmi",
            "ab/abc123.flac",
        );
        let output = std::path::Path::new("/tmp/export");
        let path = export_dest_path(output, &track, "flac");
        assert_eq!(
            path,
            std::path::PathBuf::from(
                "/tmp/export/Carbon Based Lifeforms/Twentythree/Polyrytmi.flac"
            )
        );
    }

    #[test]
    fn export_dest_path_sanitizes_slash_in_artist() {
        let track = make_track_full("AC/DC", "Back in Black", "Thunderstruck", "ab/abc123.mp3");
        let output = std::path::Path::new("/tmp/export");
        let path = export_dest_path(output, &track, "mp3");
        assert_eq!(
            path,
            std::path::PathBuf::from("/tmp/export/AC_DC/Back in Black/Thunderstruck.mp3")
        );
    }

    #[test]
    fn export_dest_path_uses_fallbacks_for_missing_metadata() {
        use library_ipc_client::DurationSeconds;
        let track = TrackInfo {
            duration: Some(DurationSeconds::new(120)),
            blob_path: Some("ab/abc123.flac".to_string()),
            ..track("sha256:deadbeef")
        };
        let output = std::path::Path::new("/tmp/export");
        let path = export_dest_path(output, &track, "flac");
        assert_eq!(
            path,
            std::path::PathBuf::from("/tmp/export/Unknown Artist/Unknown Album/Unknown.flac")
        );
    }

    #[test]
    fn export_dest_path_sanitizes_all_unsafe_chars() {
        let track = make_track_full(
            "Art:ist*Name",
            "Album?<>|Name",
            r#"Track "Remix""#,
            "ab/abc123.aiff",
        );
        let output = std::path::Path::new("/out");
        let path = export_dest_path(output, &track, "aiff");
        assert_eq!(
            path,
            std::path::PathBuf::from("/out/Art_ist_Name/Album____Name/Track _Remix_.aiff")
        );
    }

    // ── export_dest_path length limits ───────────────────────────────────────

    fn rel_components(output: &std::path::Path, path: &std::path::Path) -> Vec<String> {
        path.strip_prefix(output)
            .unwrap()
            .components()
            .map(|c| c.as_os_str().to_str().unwrap().to_string())
            .collect()
    }

    fn assert_clean_name(name: &str) {
        assert!(!name.ends_with('.'), "trailing dot in {name:?}");
        assert!(!name.ends_with(' '), "trailing space in {name:?}");
    }

    #[test]
    fn export_dest_path_caps_long_ascii_title_and_keeps_extension() {
        let title = "a".repeat(300);
        let track = make_track_full("Artist", "Album", &title, "x.flac");
        let out = std::path::Path::new("/out");
        let path = export_dest_path(out, &track, "flac");
        let comps = rel_components(out, &path);
        assert_eq!(comps.len(), 3);
        assert!(comps[2].len() <= 180, "file name {} bytes", comps[2].len());
        assert!(comps[2].ends_with(".flac"));
        assert_clean_name(&comps[2]);
    }

    #[test]
    fn export_dest_path_truncates_multibyte_on_char_boundary() {
        for ch in ["å", "ä", "漢"] {
            let title = ch.repeat(300);
            let track = make_track_full("Artist", "Album", &title, "x.mp3");
            let out = std::path::Path::new("/out");
            let path = export_dest_path(out, &track, "mp3");
            let comps = rel_components(out, &path);
            assert!(comps[2].len() <= 180);
            assert!(comps[2].ends_with(".mp3"));
            assert!(comps[2].starts_with(ch));
        }
    }

    #[test]
    fn export_dest_path_caps_long_directories() {
        let long = "b".repeat(300);
        let track = make_track_full(&long, &long, "T", "x.flac");
        let out = std::path::Path::new("/out");
        let path = export_dest_path(out, &track, "flac");
        let comps = rel_components(out, &path);
        assert!(comps[0].len() <= 120);
        assert!(comps[1].len() <= 120);
        assert_eq!(comps[2], "T.flac");
    }

    #[test]
    fn export_dest_path_total_relative_length_is_bounded() {
        let long = "c".repeat(300);
        let track = make_track_full(&long, &long, &long, "x.flac");
        let out = std::path::Path::new("/out");
        let path = export_dest_path(out, &track, "flac");
        let full = path.to_str().unwrap();
        assert!(
            location_cost(full) <= MAX_LOCATION_URI_BYTES,
            "path {} bytes",
            location_cost(full)
        );
        assert!(full.ends_with(".flac"));
    }

    #[test]
    fn export_dest_path_long_output_dir_shrinks_title_first() {
        let out_dir = format!("/{}", "o".repeat(150));
        let out = std::path::Path::new(&out_dir);
        let track = make_track_full("Artist Name", "Album Name", &"t".repeat(100), "x");
        let (path, fits) = export_dest_path_checked(out, &track, "flac", &no_existing());
        assert!(fits);
        let full = path.to_str().unwrap();
        assert!(location_cost(full) <= MAX_LOCATION_URI_BYTES);
        let comps = rel_components(out, &path);
        assert_eq!(comps[0], "Artist Name");
        assert_eq!(comps[1], "Album Name");
        assert!(comps[2].len() < 100 && comps[2].ends_with(".flac"));
    }

    #[test]
    fn export_dest_path_reports_when_output_dir_leaves_no_room() {
        let out_dir = format!("/{}", "o".repeat(240));
        let out = std::path::Path::new(&out_dir);
        let track = make_track_full("Artist", "Album", "Title", "x");
        let (_, fits) = export_dest_path_checked(out, &track, "flac", &no_existing());
        assert!(!fits);
    }

    fn no_existing() -> std::collections::HashSet<String> {
        std::collections::HashSet::new()
    }

    #[test]
    fn export_dest_path_counts_non_ascii_by_utf8_bytes() {
        // 60 CJK chars = 180 UTF-8 bytes (CJK does not decompose); with
        // ".flac" that exceeds the 180-byte file name cap, so it is shortened.
        let title = "漢".repeat(60);
        let track = make_track_full("A", "B", &title, "x");
        let out = std::path::Path::new("/out");
        let path = export_dest_path(out, &track, "flac");
        assert_ne!(path, out.join("A").join("B").join(format!("{title}.flac")));
        assert!(location_cost(path.to_str().unwrap()) <= MAX_LOCATION_URI_BYTES);
    }

    #[test]
    fn path_cost_measures_nfd_exactly() {
        // é (precomposed) is 2 bytes in NFC but 3 in NFD (e + U+0301).
        assert_eq!(path_cost("é"), 3);
        // Hangul syllable: 3 bytes NFC, 3 jamo x 3 bytes = 9 in NFD.
        assert_eq!(path_cost("한"), 9);
        assert_eq!(path_cost("abc"), 3);
    }

    #[test]
    fn export_dest_path_latin_accents_under_nfd_budget_are_not_shortened() {
        // 35 x é = 105 bytes NFD per component. Whole Location is
        // 16 + 4 + 2 + 1 + 105 + 1 + 105 + 5 = 239 <= 250. The old 3x rule
        // (210 bytes per component) would have renamed this.
        let accented = "é".repeat(35);
        let track = make_track_full("A", &accented, &accented, "x");
        let out = std::path::Path::new("/out");
        let (path, fits) = export_dest_path_checked(out, &track, "flac", &no_existing());
        assert!(fits);
        assert_eq!(
            path,
            out.join("A")
                .join(&accented)
                .join(format!("{accented}.flac"))
        );
    }

    #[test]
    fn export_dest_path_counts_spaces_as_encoded_bytes() {
        // Each component: 20 x "x " + "y" = 41 raw bytes, 81 encoded (space is
        // %20). Raw path is ~135 bytes, but the encoded Location is 271 > 250.
        let part = format!("{}y", "x ".repeat(20));
        let track = make_track_full(&part, &part, &part, "x");
        let out = std::path::Path::new("/out");
        let unshortened = out.join(&part).join(&part).join(format!("{part}.flac"));
        let (path, fits) = export_dest_path_checked(out, &track, "flac", &no_existing());
        assert_ne!(path, unshortened);
        assert!(fits);
        assert!(
            rekordbox_xml::path_to_file_uri(&path).len() <= MAX_LOCATION_URI_BYTES,
            "encoded location too long"
        );
    }

    #[test]
    fn export_dest_path_grandfathers_nfd_location_for_nfc_metadata() {
        use unicode_normalization::UnicodeNormalization;
        // Over-budget accented path; the existing Location was written from an
        // HFS+ realpath, i.e. NFD, while the track metadata is NFC.
        let title = "é".repeat(100);
        let track = make_track_full("Artist", "Album", &title, "x");
        let out = std::path::Path::new("/out");
        let unshortened = out
            .join("Artist")
            .join("Album")
            .join(format!("{title}.flac"));
        let nfd_uri: String = rekordbox_xml::path_to_file_uri(&unshortened)
            .nfd()
            .collect();
        assert_ne!(nfd_uri, rekordbox_xml::path_to_file_uri(&unshortened));
        let existing: std::collections::HashSet<String> =
            [location_key(&nfd_uri)].into_iter().collect();
        let (kept, fits) = export_dest_path_checked(out, &track, "flac", &existing);
        assert_eq!(kept, unshortened);
        assert!(fits);
    }

    #[test]
    fn export_dest_path_grandfathers_existing_export_entry() {
        let title = "a".repeat(300);
        let track = make_track_full("Artist", "Album", &title, "x");
        let out = std::path::Path::new("/out");
        let unshortened = out
            .join("Artist")
            .join("Album")
            .join(format!("{title}.flac"));
        // Without an existing entry the path is shortened.
        let (shortened, _) = export_dest_path_checked(out, &track, "flac", &no_existing());
        assert_ne!(shortened, unshortened);
        // With an existing entry (any case) the unshortened path is kept.
        let existing: std::collections::HashSet<String> = [location_key(
            &rekordbox_xml::path_to_file_uri(&unshortened).to_uppercase(),
        )]
        .into_iter()
        .collect();
        let (kept, fits) = export_dest_path_checked(out, &track, "flac", &existing);
        assert_eq!(kept, unshortened);
        assert!(fits);
        // Another track is unaffected by that entry.
        let other = make_track_full("Artist", "Album", &"b".repeat(300), "x");
        let (other_path, _) = export_dest_path_checked(out, &other, "flac", &existing);
        assert_ne!(
            other_path,
            out.join("Artist")
                .join("Album")
                .join(format!("{}.flac", "b".repeat(300)))
        );
    }

    #[test]
    fn export_dest_path_trims_trailing_dots_and_spaces_after_truncation() {
        // Place a space/dot exactly at the truncation point.
        let out = std::path::Path::new("/out");
        for n in 30..60 {
            let t = format!("{}{}{}", "d".repeat(100 + n), ". ".repeat(40), "e");
            let track2 = make_track_full(&format!("{}. ", "f".repeat(100 + n)), "Album", &t, "x");
            let comps = rel_components(out, &export_dest_path(out, &track2, "flac"));
            assert_clean_name(&comps[0]);
            let stem = comps[2].strip_suffix(".flac").unwrap();
            assert_clean_name(stem);
        }
    }

    #[test]
    fn export_dest_path_truncated_collisions_are_disambiguated() {
        let base = "g".repeat(400);
        let t1 = make_track_full("Artist", "Album", &format!("{base}one"), "x");
        let t2 = make_track_full("Artist", "Album", &format!("{base}two"), "x");
        let out = std::path::Path::new("/out");
        let p1 = export_dest_path(out, &t1, "flac");
        let p2 = export_dest_path(out, &t2, "flac");
        assert_ne!(p1, p2);
        // Deterministic across calls.
        assert_eq!(p1, export_dest_path(out, &t1, "flac"));
    }

    #[test]
    fn export_dest_path_short_paths_are_unchanged() {
        let track = make_track_full("Björk", "Homogenic", "Jóga ", "x.flac");
        let out = std::path::Path::new("/out");
        assert_eq!(
            export_dest_path(out, &track, "flac"),
            std::path::PathBuf::from("/out/Björk/Homogenic/Jóga .flac")
        );
        // Exactly at the file-name limit stays untouched.
        let title = "h".repeat(180 - ".flac".len());
        let track = make_track_full("A", "B", &title, "x");
        let p = export_dest_path(out, &track, "flac");
        assert_eq!(p, out.join("A").join("B").join(format!("{title}.flac")));
    }

    // ── resolve_export_format ────────────────────────────────────────────────

    fn per_category(lossless: Option<ExportFormat>, lossy: Option<ExportFormat>) -> ExportFormats {
        ExportFormats::PerCategory { lossless, lossy }
    }

    #[test]
    fn resolve_format_with_format_flag_overrides_everything() {
        let result = resolve_export_format(
            Some("ab/abc123.flac"),
            &ExportFormats::All(ExportFormat::Wav),
        );
        assert_eq!(result, ExportFormat::Wav);
    }

    #[test]
    fn resolve_format_no_flags_defaults_to_original() {
        let result = resolve_export_format(Some("ab/abc123.flac"), &per_category(None, None));
        assert_eq!(result, ExportFormat::Original);
    }

    #[test]
    fn resolve_format_lossless_flag_converts_flac() {
        let result = resolve_export_format(
            Some("ab/abc123.flac"),
            &per_category(Some(ExportFormat::Aiff), None),
        );
        assert_eq!(result, ExportFormat::Aiff);
    }

    #[test]
    fn resolve_format_lossless_flag_passes_through_mp3() {
        let result = resolve_export_format(
            Some("ab/abc123.mp3"),
            &per_category(Some(ExportFormat::Aiff), None),
        );
        assert_eq!(result, ExportFormat::Original);
    }

    #[test]
    fn resolve_format_lossy_flag_converts_mp3() {
        let result = resolve_export_format(
            Some("ab/abc123.mp3"),
            &per_category(None, Some(ExportFormat::Wav)),
        );
        assert_eq!(result, ExportFormat::Wav);
    }

    #[test]
    fn resolve_format_lossy_flag_passes_through_flac() {
        let result = resolve_export_format(
            Some("ab/abc123.flac"),
            &per_category(None, Some(ExportFormat::Wav)),
        );
        assert_eq!(result, ExportFormat::Original);
    }

    #[test]
    fn resolve_format_both_category_flags() {
        // lossless → aiff, lossy → wav
        let both = per_category(Some(ExportFormat::Aiff), Some(ExportFormat::Wav));
        let lossless = resolve_export_format(Some("ab/abc123.flac"), &both);
        assert_eq!(lossless, ExportFormat::Aiff);

        let lossy = resolve_export_format(Some("ab/abc123.mp3"), &both);
        assert_eq!(lossy, ExportFormat::Wav);
    }

    #[test]
    fn resolve_format_unknown_extension_passes_through() {
        let result = resolve_export_format(
            Some("ab/abc123.txt"),
            &per_category(Some(ExportFormat::Aiff), Some(ExportFormat::Wav)),
        );
        assert_eq!(result, ExportFormat::Original);
    }

    #[test]
    fn resolve_format_no_blob_path_with_category_flags_passes_through() {
        let result = resolve_export_format(
            None,
            &per_category(Some(ExportFormat::Aiff), Some(ExportFormat::Wav)),
        );
        assert_eq!(result, ExportFormat::Original);
    }

    // ── ExportFormat ──
    #[test]
    fn export_format_original_extension_returns_none() {
        // Original has no fixed extension — caller derives it from blob_path
        assert!(ExportFormat::Original.static_extension().is_none());
    }

    #[test]
    fn export_format_aiff_extension_is_aiff() {
        assert_eq!(ExportFormat::Aiff.static_extension(), Some("aiff"));
    }

    #[test]
    fn export_format_wav_extension_is_wav() {
        assert_eq!(ExportFormat::Wav.static_extension(), Some("wav"));
    }

    #[test]
    fn export_format_names_round_trip() {
        for v in ExportFormat::VARIANTS {
            assert_eq!(v.name().parse::<ExportFormat>(), Ok(*v));
            assert_eq!(v.to_string(), v.name());
            // The word the user types is the word sent to the service.
            assert_eq!(v.format_param(), v.name());
        }
    }

    #[test]
    fn export_format_rejects_unknown_name() {
        assert!("flac".parse::<ExportFormat>().is_err());
    }
}

#[cfg(test)]
mod download_tests {
    use super::*;
    use crate::test_support::track;
    use pretty_assertions::assert_eq;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// A canned HTTP response; `declared_len` may exceed the body to cut it short.
    fn response(
        status: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        declared_len: usize,
    ) -> Vec<u8> {
        let mut head =
            format!("HTTP/1.1 {status}\r\nContent-Length: {declared_len}\r\nConnection: close\r\n");
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        let mut bytes = head.into_bytes();
        bytes.extend_from_slice(body);
        bytes
    }

    fn ok(etag: &str, body: &[u8]) -> Vec<u8> {
        response("200 OK", &[("ETag", etag)], body, body.len())
    }

    /// Answers one connection per canned response, in order, on a local port.
    struct TestServer {
        addr: String,
        expected: usize,
        served: Arc<AtomicUsize>,
        handle: std::thread::JoinHandle<Vec<String>>,
    }

    fn read_head(stream: &mut std::net::TcpStream) -> String {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if stream.read(&mut byte).unwrap() == 0 {
                break;
            }
            head.push(byte[0]);
        }
        String::from_utf8_lossy(&head).to_lowercase()
    }

    fn serve(responses: Vec<Vec<u8>>) -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let expected = responses.len();
        let served = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&served);
        let handle = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for canned in responses {
                let (mut stream, _) = listener.accept().unwrap();
                requests.push(read_head(&mut stream));
                stream.write_all(&canned).unwrap();
                counter.fetch_add(1, Ordering::SeqCst);
            }
            requests
        });
        TestServer {
            addr,
            expected,
            served,
            handle,
        }
    }

    impl TestServer {
        /// The (lowercased) request heads it saw. Connections the client never made
        /// are made here, so the server thread always ends and a test that failed
        /// early cannot hang the suite.
        fn finish(self) -> Vec<String> {
            while self.served.load(Ordering::SeqCst) < self.expected {
                let mut dummy = std::net::TcpStream::connect(&self.addr).unwrap();
                dummy.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
                // the server closes after answering, so this returns once it has
                let _ = dummy.read_to_end(&mut Vec::new());
            }
            self.handle.join().unwrap()
        }
    }

    fn client() -> reqwest::blocking::Client {
        reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
    }

    fn url(server: &TestServer) -> String {
        format!("http://{}/file", server.addr)
    }

    #[test]
    fn a_full_download_lands_at_dest_without_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("sub/a.flac");
        let server = serve(vec![ok("\"v1\"", b"0123456789")]);

        let outcome = download_to(&client(), &url(&server), &dest);

        assert!(matches!(outcome, Ok(10)));
        assert_eq!(std::fs::read(&dest).unwrap(), b"0123456789");
        assert!(!sibling_path(&dest, ".part").exists());
        assert!(!sibling_path(&dest, ".part.etag").exists());
        let requests = server.finish();
        assert!(!requests[0].contains("range:"), "{}", requests[0]);
    }

    #[test]
    fn a_partial_file_resumes_with_range_and_appends_a_206() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.flac");
        std::fs::write(sibling_path(&dest, ".part"), b"01234").unwrap();
        std::fs::write(sibling_path(&dest, ".part.etag"), "\"v1\"").unwrap();
        let server = serve(vec![response(
            "206 Partial Content",
            &[("Content-Range", "bytes 5-9/10"), ("ETag", "\"v1\"")],
            b"56789",
            5,
        )]);

        let outcome = download_to(&client(), &url(&server), &dest);

        assert!(matches!(outcome, Ok(10)));
        assert_eq!(std::fs::read(&dest).unwrap(), b"0123456789");
        assert!(!sibling_path(&dest, ".part").exists());
        assert!(!sibling_path(&dest, ".part.etag").exists());
        let requests = server.finish();
        assert!(
            requests[0].contains("range: bytes=5-\r\n"),
            "{}",
            requests[0]
        );
        assert!(
            requests[0].contains("if-range: \"v1\"\r\n"),
            "{}",
            requests[0]
        );
    }

    #[test]
    fn a_changed_etag_restarts_from_empty_on_a_200() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.flac");
        std::fs::write(sibling_path(&dest, ".part"), b"01234").unwrap();
        std::fs::write(sibling_path(&dest, ".part.etag"), "\"v1\"").unwrap();
        let server = serve(vec![ok("\"v2\"", b"abcdefghij")]);

        let outcome = download_to(&client(), &url(&server), &dest);

        assert!(matches!(outcome, Ok(10)));
        assert_eq!(std::fs::read(&dest).unwrap(), b"abcdefghij");
        let requests = server.finish();
        assert!(
            requests[0].contains("if-range: \"v1\"\r\n"),
            "{}",
            requests[0]
        );
    }

    #[test]
    fn a_partial_file_without_an_etag_is_not_resumed() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.flac");
        std::fs::write(sibling_path(&dest, ".part"), b"01234").unwrap();
        let server = serve(vec![ok("\"v1\"", b"0123456789")]);

        let outcome = download_to(&client(), &url(&server), &dest);

        assert!(matches!(outcome, Ok(10)));
        assert_eq!(std::fs::read(&dest).unwrap(), b"0123456789");
        let requests = server.finish();
        assert!(!requests[0].contains("range:"), "{}", requests[0]);
    }

    #[test]
    fn a_200_without_an_etag_clears_a_stale_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.flac");
        std::fs::write(sibling_path(&dest, ".part"), b"01234").unwrap();
        std::fs::write(sibling_path(&dest, ".part.etag"), "\"old\"").unwrap();
        let server = serve(vec![response("200 OK", &[], b"0123456789", 10)]);

        let outcome = download_to(&client(), &url(&server), &dest);

        assert!(matches!(outcome, Ok(10)));
        assert!(!sibling_path(&dest, ".part.etag").exists());
        server.finish();
    }

    #[test]
    fn a_206_starting_elsewhere_discards_the_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.flac");
        std::fs::write(sibling_path(&dest, ".part"), b"01234").unwrap();
        std::fs::write(sibling_path(&dest, ".part.etag"), "\"v1\"").unwrap();
        let server = serve(vec![response(
            "206 Partial Content",
            &[("Content-Range", "bytes 3-9/10")],
            b"3456789",
            7,
        )]);

        let outcome = download_to(&client(), &url(&server), &dest);

        assert!(matches!(outcome, Err(DownloadError::Discarded(_))));
        assert!(!dest.exists());
        assert!(!sibling_path(&dest, ".part").exists());
        assert!(!sibling_path(&dest, ".part.etag").exists());
        server.finish();
    }

    #[test]
    fn a_short_body_without_an_etag_leaves_nothing_to_resume() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.flac");
        let server = serve(vec![response("200 OK", &[], b"01234", 10)]);

        let outcome = download_to(&client(), &url(&server), &dest);

        assert!(outcome.is_err());
        assert!(!sibling_path(&dest, ".part").exists());
        assert!(!sibling_path(&dest, ".part.etag").exists());
        server.finish();
    }

    #[test]
    fn a_server_that_never_answers_times_out_leaving_no_files() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.flac");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let (release, blocked) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            read_head(&mut stream);
            // no answer at all, until the test lets go
            let _ = blocked.recv();
        });
        let impatient = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_millis(100))
            .build()
            .unwrap();

        let outcome = download_to(&impatient, &url, &dest);

        assert!(
            matches!(outcome, Err(DownloadError::Network(_))),
            "{outcome:?}"
        );
        assert!(!dest.exists());
        assert!(!sibling_path(&dest, ".part").exists());
        drop(release);
        server.join().unwrap();
    }

    #[test]
    fn a_new_etag_is_never_written_before_the_partial_file_is_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.flac");
        // the partial file cannot be opened (it is a directory), so the restart fails
        // between the 200 and the truncation
        std::fs::create_dir(sibling_path(&dest, ".part")).unwrap();
        std::fs::write(sibling_path(&dest, ".part.etag"), "\"old\"").unwrap();
        let server = serve(vec![ok("\"new\"", b"0123456789")]);

        let outcome = download_to(&client(), &url(&server), &dest);

        assert!(matches!(outcome, Err(DownloadError::Io(_))), "{outcome:?}");
        assert!(!sibling_path(&dest, ".part.etag").exists());
        server.finish();
    }

    #[test]
    fn a_short_body_fails_and_keeps_the_partial_file_for_resuming() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.flac");
        let server = serve(vec![response(
            "200 OK",
            &[("ETag", "\"v1\"")],
            b"01234",
            10,
        )]);

        let outcome = download_to(&client(), &url(&server), &dest);

        assert!(matches!(
            outcome,
            Err(DownloadError::Incomplete { have: 5, total: 10 }) | Err(DownloadError::Network(_))
        ));
        assert!(!dest.exists());
        assert_eq!(
            std::fs::read(sibling_path(&dest, ".part")).unwrap(),
            b"01234"
        );
        assert_eq!(
            std::fs::read_to_string(sibling_path(&dest, ".part.etag")).unwrap(),
            "\"v1\""
        );
        server.finish();
    }

    #[test]
    fn an_unsatisfiable_range_discards_the_stale_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.flac");
        std::fs::write(sibling_path(&dest, ".part"), b"0123456789ab").unwrap();
        std::fs::write(sibling_path(&dest, ".part.etag"), "\"v1\"").unwrap();
        let server = serve(vec![response(
            "416 Range Not Satisfiable",
            &[("Content-Range", "bytes */10")],
            b"",
            0,
        )]);

        let outcome = download_to(&client(), &url(&server), &dest);

        assert!(matches!(outcome, Err(DownloadError::Discarded(_))));
        assert!(!sibling_path(&dest, ".part").exists());
        assert!(!sibling_path(&dest, ".part.etag").exists());
        server.finish();
    }

    #[test]
    fn an_http_error_is_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.flac");
        let server = serve(vec![response("404 Not Found", &[], b"", 0)]);

        let outcome = download_to(&client(), &url(&server), &dest);

        assert!(matches!(
            outcome,
            Err(DownloadError::Http(reqwest::StatusCode::NOT_FOUND))
        ));
        assert_eq!(outcome.unwrap_err().to_string(), "HTTP 404 Not Found");
        assert!(!dest.exists());
        server.finish();
    }

    #[test]
    fn content_range_values_parse() {
        assert_eq!(parse_content_range("bytes 5-9/10"), Some((5, Some(10))));
        assert_eq!(parse_content_range("bytes 5-9/*"), Some((5, None)));
        assert_eq!(parse_content_range("bytes 5-9/12"), None);
        assert_eq!(parse_content_range("bytes */10"), None);
        assert_eq!(parse_content_range("items 5-9/10"), None);
    }

    #[test]
    fn track_export_downloads_through_download_to() {
        let dir = tempfile::tempdir().unwrap();
        let server = serve(vec![ok("\"v1\"", b"audio-bytes")]);
        let tracks = [track("abcdef0123456789")];
        let wanted = dir.path().join("exported.flac");

        let results = download_tracks(
            &server.addr,
            &tracks,
            &client(),
            |_| ExportFormat::Original,
            |_, _| wanted.clone(),
        );

        assert_eq!(results.len(), 1);
        assert!(matches!(
            results[0].outcome,
            DownloadOutcome::Success { size: 11, .. }
        ));
        assert_eq!(std::fs::read(&wanted).unwrap(), b"audio-bytes");
        let requests = server.finish();
        let expected = format!(
            "get /export/abcdef0123456789?format={} ",
            ExportFormat::Original.format_param()
        );
        assert!(requests[0].starts_with(&expected), "{}", requests[0]);
    }
}
