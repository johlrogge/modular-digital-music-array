//! What `mdma upload --dry-run` does (ADR-046 S2): scan a folder, a file or a ZIP, hash
//! every audio file, ask the node which of them it already has (`KnownFiles`), and say what
//! an upload would do.
//!
//! The scanning, hashing, hash cache and planning are the `library_scan` component's, shared
//! with the node's USB import. What is left here is the input (a ZIP is unpacked first), the
//! node connection and the words: the cache lives in the OS cache directory, keyed by
//! (path, size, modification time), and what is said while hashing is the shared
//! `recordings_view` words (speed, time left) on the terminal the import uses.

use crate::ctx::Ctx;
use crate::import_view::{LiveKey, LiveLine};
use crate::output::success_unless;
use crate::transfer::UploadInput;
use crate::upload_send::{follow_ingests, send_all, HttpPutter, Reporter, ToSend};
use color_eyre::eyre::{bail, eyre};
use color_eyre::Result;
use hicli::Success;
use library_ipc_client::{CanonicalHash, ContentHash, FileIdentity, MatchTier};
use library_scan::{
    ask_known, hash_all, hash_file, plan, scan_folder, scan_single_file, summary_lines, HashCache,
    HashProgress, Hashed, KeyScheme, Label, Links, Outcome, Planned, Scan, ScanFile, Summary,
};
use mdma_client::LibraryBackend;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use storage_primitives::{bytes_progress_text, ByteSize};
use track_formatter::short_hash;
use usb_view::files_text;

/// Hashing is bound by the disk, so a few readers are enough.
const HASH_WORKERS: usize = 4;

// ---------------------------------------------------------------------------------------------
// Scanning

/// What a scan of an input found, and what keeps it in place while it is hashed.
pub(crate) struct Scanned {
    pub(crate) scan: Scan,
    /// Whether the files are the user's own, and so worth keeping hashes for: those a ZIP
    /// unpacked to are temporary.
    pub(crate) cacheable: bool,
    /// The folder a ZIP was unpacked into, removed when this is dropped.
    _scratch: Option<tempfile::TempDir>,
}

/// A folder for unpacking a ZIP into: inside `base` when there is one (a ZIP of a whole
/// library does not fit in a temp dir on tmpfs), else wherever the system puts temp files.
pub(crate) fn scratch_dir(base: Option<&Path>) -> std::io::Result<tempfile::TempDir> {
    match base {
        Some(base) => {
            std::fs::create_dir_all(base)?;
            tempfile::Builder::new().prefix("unzip-").tempdir_in(base)
        }
        None => tempfile::tempdir(),
    }
}

/// Where a ZIP is unpacked: `<cache dir>/mdma`.
pub(crate) fn default_scratch_base() -> Option<PathBuf> {
    dirs::cache_dir().map(|dir| dir.join("mdma"))
}

/// `<cache dir>/mdma/upload-hashes.json`, if the system has a cache directory: the OS hash
/// cache, never a place on the media that is read (ADR-048 §8).
pub(crate) fn default_cache_file() -> Option<PathBuf> {
    dirs::cache_dir().map(|dir| dir.join("mdma").join("upload-hashes.json"))
}

/// What `input` at `path` holds. A ZIP is unpacked first, into a folder inside
/// `scratch_base`, flat (as the console does: only the audio, by file name, in the folder
/// named for the ZIP).
pub(crate) fn scan_input(
    path: &Path,
    input: UploadInput,
    scratch_base: Option<&Path>,
) -> Result<Scanned> {
    use inbox_utils::Upload;
    let path = path.canonicalize()?;
    // what the files are called in the report: the folder's name
    let label_of = |name: Option<&std::ffi::OsStr>| {
        let name = name.map(|n| n.to_string_lossy().into_owned());
        Label::new(name.as_deref().unwrap_or_default())
            .map_err(|e| eyre!("{}: {e}", path.display()))
    };
    match input {
        UploadInput::Folder => Ok(Scanned {
            scan: scan_folder(&path, &label_of(path.file_name())?, Links::FollowFiles),
            cacheable: true,
            _scratch: None,
        }),
        UploadInput::File(Upload::Audio(_)) => Ok(Scanned {
            scan: scan_single_file(&path)?,
            cacheable: true,
            _scratch: None,
        }),
        UploadInput::File(Upload::Zip) => {
            // (the folder a ZIP's files go into, as the node's inbox names it)
            let label = label_of(inbox_utils::zip_folder_name(&path))?;
            let scratch = scratch_dir(scratch_base)?;
            inbox_utils::extract_zip(&path, scratch.path())?;
            Ok(Scanned {
                scan: scan_folder(scratch.path(), &label, Links::FollowFiles),
                cacheable: false,
                _scratch: Some(scratch),
            })
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Words

/// `hashing 12/450 files  1.2 GB / 45.6 GB  85 MB/s  ~7m12s left  (31 from the cache)`.
///
/// The speed is the average since the start over the bytes actually read (a cache hit costs no
/// time, so it is no part of a speed). The upload's is a moving window instead
/// (`upload_send::RateWindow`): over wifi the speed changes during a run, and a person wants
/// to see what it is now, not what it was on average.
pub(crate) fn progress_text(progress: &HashProgress, elapsed: Duration) -> String {
    let seconds = elapsed.as_secs_f64();
    // (no speed is said before there is a measure of one)
    let rate = if progress.bytes_read > 0 && seconds >= 1.0 {
        progress.bytes_read as f64 / seconds
    } else {
        0.0
    };
    let mut text = format!(
        "hashing {}/{} files  {}",
        progress.files_done,
        progress.files_total,
        bytes_progress_text(progress.bytes_done, progress.bytes_total, rate),
    );
    if progress.cache_hits > 0 {
        text.push_str(&format!("  ({} from the cache)", progress.cache_hits));
    }
    text
}

/// One line of `--list`: what would happen to the file.
pub(crate) fn list_line(planned: &Planned) -> String {
    let name = &planned.file.name;
    match &planned.outcome {
        Outcome::New { .. } => format!("new       {name}  ({})", ByteSize::new(planned.file.size)),
        Outcome::Have {
            converted: false,
            entity,
        } => format!("there     {name}  (same file as {})", short_hash(entity)),
        Outcome::Have {
            converted: true,
            entity,
        } => format!("there     {name}  (converted to {})", short_hash(entity)),
        // (the same samples, maybe in another container: a FLAC of an AIFF is found so)
        Outcome::Retagged {
            by: MatchTier::Pcm,
            entity,
        } => format!(
            "retagged  {name}  (same audio (pcm) as {})",
            short_hash(entity)
        ),
        Outcome::Retagged {
            by: MatchTier::Exported,
            entity,
        } => format!(
            "retagged  {name}  (MDMA's export of {})",
            short_hash(entity)
        ),
        Outcome::Retagged { entity, .. } => {
            format!("retagged  {name}  (same audio as {})", short_hash(entity))
        }
        Outcome::Deleted { entity } => {
            format!(
                "deleted   {name}  (deleted on the node: {})",
                short_hash(entity)
            )
        }
        Outcome::Restore { entity, .. } => {
            format!(
                "restore   {name}  (purged on the node: {}; sending it brings the track back, {})",
                short_hash(entity),
                ByteSize::new(planned.file.size)
            )
        }
        Outcome::Purged { entity } => {
            format!(
                "purged    {name}  (purged on the node: {}; skipped, re-adding this original does not restore a converted track yet)",
                short_hash(entity)
            )
        }
        Outcome::KnownByNewer { entity } => format!(
            "skipped   {name}  (known by a newer node as {}; update this client)",
            short_hash(entity)
        ),
        Outcome::SameAsEarlier { first } => {
            format!("twin      {name}  (the same file as {first})")
        }
        Outcome::Unreadable(failure) => format!("skipped   {name}  ({})", failure.reason),
        Outcome::Cancelled => format!("skipped   {name}  (cancelled)"),
    }
}

// ---------------------------------------------------------------------------------------------
// The command

/// Hash with the progress said on stderr: a line rewritten on a terminal, and elsewhere
/// now and then and once more, as a line, at the end.
fn hash_with_progress(files: Vec<ScanFile>, cache: &mut HashCache) -> Result<Hashed> {
    use std::io::IsTerminal;

    let tty = std::io::stderr().is_terminal();
    let mut live = LiveLine::new(
        Box::new(std::io::stderr()),
        tty,
        true,
        LiveKey::new(0, "hashing"),
    );
    let mut last = HashProgress::default();
    let results = hash_all(
        files,
        cache,
        HASH_WORKERS,
        &AtomicBool::new(false),
        &hash_file,
        |progress: &HashProgress| {
            last = *progress;
            let finished = progress.files_done == progress.files_total;
            live.show(finished, |elapsed| progress_text(progress, elapsed));
        },
    )?;
    if !tty {
        // a pipe or a log shows how it ended, whatever was said on the way
        let elapsed = live.elapsed();
        live.line(&progress_text(&last, elapsed));
    }
    live.finish();
    Ok(results)
}

/// Ask the node about a file that no hash of can match, before any hashing: a node that
/// does not know `KnownFiles` fails here, with the words for it, not after an hour.
pub(crate) fn require_known_files(library: &LibraryBackend) -> Result<()> {
    let probe = FileIdentity {
        content: ContentHash::from(CanonicalHash::from_sha256([0; 32])),
        audio: None,
        pcm: None,
    };
    ask_known(&[probe], |batch| {
        library.known_files(batch).map_err(Into::into)
    })?;
    Ok(())
}

/// Hash `files` (keeping hashes in `cache_file`), ask `library` about them and plan what an
/// import does with each. With `forget_under`, hashes kept for files under that folder that
/// are not among `files` are dropped.
pub(crate) fn plan_files(
    library: &LibraryBackend,
    files: Vec<ScanFile>,
    cache_file: Option<PathBuf>,
    forget_under: Option<&Path>,
) -> Result<Vec<Planned>> {
    let mut cache = HashCache::load(cache_file, KeyScheme::path());
    if let Some(problem) = cache.problem() {
        eprintln!("warning: {problem}");
    }
    let hashed = hash_with_progress(files.clone(), &mut cache)?;
    if let Some(root) = forget_under {
        cache.forget_unseen_under(root, &files);
    }
    if let Err(e) = cache.save() {
        eprintln!("Could not keep the hashes for next time: {e}");
    }

    let matches = ask_known(&hashed.identities(), |batch| {
        library.known_files(batch).map_err(Into::into)
    })?;
    Ok(plan(hashed, matches)?)
}

/// `mdma upload PATH --dry-run`: say what an upload would do, and send nothing.
pub(crate) fn dry_run(ctx: &Ctx, path: &Path, input: UploadInput, list: bool) -> Result<Success> {
    // Fail before the scan and the hashing when the node is not there.
    let library = ctx.node().library()?;
    dry_run_on(
        &library,
        path,
        input,
        list,
        default_cache_file(),
        default_scratch_base().as_deref(),
        &mut std::io::stdout(),
    )?;
    Ok(Success::OK)
}

/// The names the scan left out, one line each.
fn say_skipped(scan: &Scan, out: &mut dyn Write) -> std::io::Result<()> {
    for (name, reason) in scan.unsupported.iter().chain(&scan.unreadable) {
        writeln!(out, "skipped   {name}  ({reason})")?;
    }
    Ok(())
}

/// What scanning, hashing and asking the node made of an input.
struct Plan {
    /// Kept whole until the end: it holds the folder a ZIP was unpacked into.
    scanned: Scanned,
    planned: Vec<Planned>,
}

/// Scan `path`, hash what is in it (keeping hashes in `cache_file`, not for what a ZIP
/// unpacks to) and ask `library` about it. Nothing to upload says what was skipped to `out`
/// and fails.
fn make_plan(
    library: &LibraryBackend,
    path: &Path,
    input: UploadInput,
    cache_file: Option<PathBuf>,
    scratch_base: Option<&Path>,
    out: &mut dyn Write,
) -> Result<Plan> {
    // An old node fails now, with the words for it.
    require_known_files(library)?;

    let scanned = scan_input(path, input, scratch_base)?;
    let (scan, cacheable) = (&scanned.scan, scanned.cacheable);
    if scan.files.is_empty() {
        say_skipped(scan, out)?;
        for line in summary_lines(&Summary::of(&[], scan)) {
            writeln!(out, "{line}")?;
        }
        bail!("no audio files to upload in {}", path.display());
    }
    eprintln!(
        "Found {} ({})",
        files_text(scan.files.len()),
        ByteSize::new(scan.bytes())
    );

    let planned = plan_files(
        library,
        scan.files.clone(),
        cache_file.filter(|_| cacheable),
        Some(&scan.root),
    )?;
    Ok(Plan { scanned, planned })
}

/// [`dry_run`] against `library`, keeping hashes in `cache_file` (not for what a ZIP
/// unpacks to), unpacking ZIPs under `scratch_base`, and writing the plan to `out`.
pub(crate) fn dry_run_on(
    library: &LibraryBackend,
    path: &Path,
    input: UploadInput,
    list: bool,
    cache_file: Option<PathBuf>,
    scratch_base: Option<&Path>,
    out: &mut dyn Write,
) -> Result<()> {
    let Plan { scanned, planned } = make_plan(library, path, input, cache_file, scratch_base, out)?;
    if list {
        for planned in &planned {
            writeln!(out, "{}", list_line(planned))?;
        }
        say_skipped(&scanned.scan, out)?;
    }
    for line in summary_lines(&Summary::of(&planned, &scanned.scan)) {
        writeln!(out, "{line}")?;
    }
    Ok(())
}

/// How long to wait before the nth try again of a transfer: 2 s, then 4 s.
fn retry_pause(retry: u32) {
    std::thread::sleep(Duration::from_secs(2 * u64::from(retry)));
}

/// `mdma upload PATH`: send the new files to the node's console and ingest each as it lands.
pub(crate) fn upload(ctx: &Ctx, path: &Path, input: UploadInput) -> Result<Success> {
    // Fail before the scan and the hashing when the node is not there.
    let library = ctx.node().library()?;
    let (node, ip) = ctx.node().require_node()?;
    // (no default timeout: each PUT is given one by the size of its file)
    let client = crate::transfer::build_http_client_with(&node, ip, None)?;
    let putter = HttpPutter::new(client, &format!("http://{node}/"))?;
    let failed = upload_on(
        &library,
        &putter,
        path,
        input,
        default_cache_file(),
        default_scratch_base().as_deref(),
        &mut std::io::stdout(),
        &Reporter::stderr,
        &retry_pause,
    )?;
    Ok(success_unless(failed))
}

/// [`upload`] against `library` and `putter`: the plan and the summary go to `out`, and the
/// progress to the reporter `reporter(files, bytes)` makes. Whether any file failed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_on(
    library: &LibraryBackend,
    putter: &HttpPutter,
    path: &Path,
    input: UploadInput,
    cache_file: Option<PathBuf>,
    scratch_base: Option<&Path>,
    out: &mut dyn Write,
    reporter: &dyn Fn(usize, u64) -> Reporter,
    pause: &dyn Fn(u32),
) -> Result<bool> {
    let Plan { scanned, planned } = make_plan(library, path, input, cache_file, scratch_base, out)?;
    for line in summary_lines(&Summary::of(&planned, &scanned.scan)) {
        writeln!(out, "{line}")?;
    }
    // A file that could not be read is not uploaded, and is a failure (exit status 1).
    let unreadable = planned
        .iter()
        .any(|planned| matches!(planned.outcome, Outcome::Unreadable(_)));
    let mut files = Vec::new();
    for planned in planned {
        // a purged track's own file is sent again: the ingest brings the track back
        if let Outcome::New { hashes } | Outcome::Restore { hashes, .. } = planned.outcome {
            let content = CanonicalHash::try_from(hashes.content)
                .map_err(|e| eyre!("{}: {e}", planned.file.name))?;
            files.push(ToSend {
                file: planned.file,
                content,
            });
        }
    }
    if files.is_empty() {
        writeln!(out, "Nothing new to upload.")?;
        return Ok(unreadable);
    }
    let bytes = files.iter().map(|f| f.file.size).sum();
    let reporter = reporter(files.len(), bytes);
    let mut sent = send_all(&files, putter, library, &reporter, pause);
    // A file the node took for the background is not ingested until its worker says so:
    // follow each to its end, so a file that fails there is a failure of the upload.
    follow_ingests(
        &mut sent,
        &|| {
            library
                .status()
                .map(|status| status.conversions)
                .map_err(|e| e.to_string())
        },
        &|content| {
            let identity = library_ipc_client::FileIdentity {
                content: library_ipc_client::ContentHash::from(content.clone()),
                audio: None,
                pcm: None,
            };
            library
                .known_files(&[identity])
                .map(|found| {
                    matches!(
                        found.first(),
                        Some(library_ipc_client::FileMatch::Known { .. })
                    )
                })
                .map_err(|e| e.to_string())
        },
        &reporter,
        pause,
    );
    for line in sent.lines() {
        writeln!(out, "{line}")?;
    }
    Ok(unreadable || sent.any_failed())
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_utils::{AudioFormat, Upload};
    use library_ipc_client::{FileMatch, MatchTier, TrackState};
    use library_scan::test_support::write;
    use library_scan::HashFailure;
    use pretty_assertions::assert_eq;
    use std::io::{ErrorKind, Write};

    fn names(scan: &Scan) -> Vec<&str> {
        scan.files.iter().map(|f| f.name.as_str()).collect()
    }

    // ---- the input ----------------------------------------------------------------------

    #[test]
    fn a_single_file_is_a_folder_of_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("song.flac");
        write(&file, b"fLaC data");
        let scanned = scan_input(
            &file,
            UploadInput::File(Upload::Audio(AudioFormat::Flac)),
            None,
        )
        .unwrap();
        assert_eq!(names(&scanned.scan), vec!["song.flac"]);
        assert_eq!(scanned.scan.root, file.canonicalize().unwrap());
        assert!(scanned.cacheable, "a file of the user's own is cached");
    }

    #[test]
    fn a_zip_is_unpacked_and_its_files_are_not_cached() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("Album.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in [
            ("one.flac", &b"fLaC 1"[..]),
            ("cover.jpg", b"jpg"),
            ("d/two.mp3", b"ID3 2"),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();

        // flat: the folder in the ZIP is gone, as the console unpacks it
        let base = dir.path().join("scratch-base");
        let scanned = scan_input(&zip_path, UploadInput::File(Upload::Zip), Some(&base)).unwrap();
        assert_eq!(
            names(&scanned.scan),
            vec!["Album/one.flac", "Album/two.mp3"]
        );
        assert!(!scanned.cacheable, "what a ZIP unpacks to is temporary");
        // unpacked under the base given, not in the system's temp dir
        assert!(
            scanned.scan.files[0].path.starts_with(&base),
            "{:?}",
            scanned.scan.files[0].path
        );
        let unpacked = scanned.scan.files[0].path.clone();
        drop(scanned);
        assert!(!unpacked.exists(), "the unpacked files go with the scan");
        assert!(base.exists());
    }

    #[test]
    fn the_scratch_dir_is_inside_the_base_and_made_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("a").join("b");
        let scratch = scratch_dir(Some(&base)).unwrap();
        assert!(scratch.path().starts_with(&base));
        assert!(scratch.path().is_dir());
        // without a base the system's temp dir is used
        assert!(scratch_dir(None).unwrap().path().is_dir());
    }

    #[test]
    fn a_folder_is_called_by_its_own_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Friday");
        write(&root.join("a.flac"), b"x");
        let scanned = scan_input(&root, UploadInput::Folder, None).unwrap();
        assert_eq!(names(&scanned.scan), vec!["Friday/a.flac"]);
        assert_eq!(scanned.scan.root, root.canonicalize().unwrap());
        assert!(scanned.cacheable);
    }

    // ---- the words ----------------------------------------------------------------------

    #[test]
    fn progress_says_files_bytes_speed_time_left_and_cache_hits() {
        let progress = HashProgress {
            files_done: 12,
            files_total: 450,
            bytes_done: 1_200_000_000,
            bytes_total: 45_600_000_000,
            bytes_read: 1_000_000_000,
            cache_hits: 31,
        };
        // 1 GB read in 10 s is 100 MB/s; 44.4 GB left is 444 s.
        assert_eq!(
            progress_text(&progress, Duration::from_secs(10)),
            "hashing 12/450 files  1.2 GB / 45.6 GB  100 MB/s  ~7m24s left  (31 from the cache)"
        );
    }

    #[test]
    fn progress_gives_no_speed_before_there_is_one() {
        let progress = HashProgress {
            files_done: 0,
            files_total: 3,
            bytes_done: 0,
            bytes_total: 3_000_000,
            bytes_read: 0,
            cache_hits: 0,
        };
        assert_eq!(
            progress_text(&progress, Duration::from_millis(100)),
            "hashing 0/3 files  0 bytes / 3 MB"
        );
    }

    fn planned_file(name: &str, size: u64) -> ScanFile {
        ScanFile {
            path: PathBuf::from(format!("/m/{name}")),
            name: name.to_string(),
            size,
            mtime_ns: Some(1),
            dev: 0,
            ino: 0,
        }
    }

    fn entity(n: u8) -> ContentHash {
        ContentHash::from(CanonicalHash::from_sha256([n; 32]))
    }

    fn known(by: MatchTier, state: TrackState) -> FileMatch {
        FileMatch::Known {
            entity: entity(7),
            by: by.into(),
            state,
            others: 0,
        }
    }

    fn new_outcome() -> Outcome {
        Outcome::New {
            hashes: library_scan::test_support::hashes(0),
        }
    }

    fn planned(name: &str, size: u64, outcome: Outcome) -> Planned {
        Planned {
            file: planned_file(name, size),
            outcome,
        }
    }

    // (the words of the summary are tested where they live, in `library_scan`)

    #[test]
    fn the_summary_counts_twins_before_the_skipped_line() {
        let planned = [
            planned("a.flac", 10, new_outcome()),
            planned("b.flac", 20, new_outcome()),
            planned(
                "copy-of-a.flac",
                10,
                Outcome::SameAsEarlier {
                    first: "a.flac".to_string(),
                },
            ),
        ];
        let lines = summary_lines(&Summary::of(&planned, &Scan::default()));
        assert_eq!(
            lines.last().unwrap(),
            "0 unreadable or unsupported (skipped)"
        );
        assert!(
            lines
                .iter()
                .any(|l| l == "1 the same file as an earlier one here (counted once; see --list)"),
            "{lines:?}"
        );
        assert_eq!(
            list_line(&planned[2]),
            "twin      copy-of-a.flac  (the same file as a.flac)"
        );
    }

    #[test]
    fn list_lines_say_what_happens_to_each_file() {
        let outcomes = [
            (2_000_000, new_outcome()),
            (
                1,
                Outcome::Have {
                    converted: false,
                    entity: entity(7),
                },
            ),
            (
                1,
                Outcome::Have {
                    converted: true,
                    entity: entity(7),
                },
            ),
            (
                1,
                Outcome::Retagged {
                    by: MatchTier::Audio,
                    entity: entity(7),
                },
            ),
            (1, Outcome::Deleted { entity: entity(7) }),
            (
                1,
                Outcome::Unreadable(HashFailure {
                    kind: ErrorKind::PermissionDenied,
                    reason: "permission denied".to_string(),
                }),
            ),
            (1, Outcome::Cancelled),
        ];
        let short = short_hash(&entity(7)).to_string();
        let lines: Vec<String> = outcomes
            .into_iter()
            .enumerate()
            .map(|(i, (size, outcome))| list_line(&planned(&format!("f{i}.flac"), size, outcome)))
            .collect();
        assert_eq!(
            lines,
            vec![
                "new       f0.flac  (2 MB)".to_string(),
                format!("there     f1.flac  (same file as {short})"),
                format!("there     f2.flac  (converted to {short})"),
                format!("retagged  f3.flac  (same audio as {short})"),
                format!("deleted   f4.flac  (deleted on the node: {short})"),
                "skipped   f5.flac  (permission denied)".to_string(),
                "skipped   f6.flac  (cancelled)".to_string(),
            ]
        );
    }

    // ---- the command, against a fake node -----------------------------------------------

    use crate::test_support::{failure_text, local_ctx, FakeServices, Setup};
    use library_ipc_client::{LibraryRequest, LibraryResponse};
    use std::sync::{Arc, Mutex};

    /// A fake node that says `answers` (one per file, in order) to the first request that
    /// is no probe, and answers a probe (one file) with `New`. It keeps how many files each
    /// request asked about.
    fn fake_node(answers: Vec<FileMatch>) -> (FakeServices, Arc<Mutex<Vec<usize>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        let answers = Mutex::new(Some(answers));
        let node = FakeServices::start(Setup {
            library: Some(Box::new(move |request| match request {
                LibraryRequest::KnownFiles { files } => {
                    log.lock().unwrap().push(files.len());
                    if files.len() == 1 && log.lock().unwrap().len() == 1 {
                        return LibraryResponse::KnownFilesResult(vec![FileMatch::New]);
                    }
                    LibraryResponse::KnownFilesResult(
                        answers.lock().unwrap().take().expect("one ask"),
                    )
                }
                other => panic!("unexpected {other:?}"),
            })),
            ..Setup::default()
        });
        (node, asked)
    }

    fn lines_of(out: Vec<u8>) -> Vec<String> {
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn a_dry_run_probes_the_node_hashes_asks_once_and_says_the_plan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Friday");
        // five audio files (no real audio: they are matched by content), one hidden, one text
        for (name, bytes) in [
            ("a-new.flac", &b"new one"[..]),
            ("b-there.flac", b"there one"),
            ("c-retagged.mp3", b"retagged one"),
            ("d-deleted.wav", b"deleted one"),
            ("e-twin.flac", b"new one"),
            (".hidden.flac", b"hidden"),
            ("notes.txt", b"text"),
        ] {
            write(&root.join(name), bytes);
        }
        let (node, asked) = fake_node(vec![
            FileMatch::New,
            known(MatchTier::Content, TrackState::Live),
            known(MatchTier::Audio, TrackState::Live),
            known(MatchTier::Content, TrackState::Deleted),
        ]);
        let cache_file = dir.path().join("cache").join("upload-hashes.json");
        let mut out = Vec::new();
        dry_run_on(
            &node.library,
            &root,
            UploadInput::Folder,
            true,
            Some(cache_file.clone()),
            None,
            &mut out,
        )
        .unwrap();

        // the probe first, then the identities of the four distinct files
        assert_eq!(*asked.lock().unwrap(), vec![1, 4]);
        let short = short_hash(&entity(7)).to_string();
        assert_eq!(
            lines_of(out),
            vec![
                "new       Friday/a-new.flac  (7 bytes)".to_string(),
                format!("there     Friday/b-there.flac  (same file as {short})"),
                format!("retagged  Friday/c-retagged.mp3  (same audio as {short})"),
                format!("deleted   Friday/d-deleted.wav  (deleted on the node: {short})"),
                "twin      Friday/e-twin.flac  (the same file as Friday/a-new.flac)".to_string(),
                "1 new (7 bytes)".to_string(),
                "1 already there (1 by content, 0 converted from this original)".to_string(),
                "1 retagged (the audio is there under other tags; tags will be compared and sent as facts in a later version)".to_string(),
                "1 deleted on the node (skipped; `mdma library track restore` brings one back)".to_string(),
                "1 the same file as an earlier one here (counted once; see --list)".to_string(),
                "0 unreadable or unsupported (skipped)".to_string(),
            ]
        );
        // the hashes are kept, for the next run
        assert!(cache_file.is_file());
    }

    #[test]
    fn an_aiff_of_audio_the_library_holds_as_another_file_is_found_by_its_samples_and_not_sent() {
        use audio_fixtures::testkit::{AiffBuilder, WavBuilder};
        let samples: Vec<i32> = (0..1200).map(|i| (i * 37) % 20_000 - 10_000).collect();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Friday");
        write(
            &root.join("track.aiff"),
            &AiffBuilder::new().pcm(samples.clone()).build(),
        );
        write(
            &root.join("other.aiff"),
            &AiffBuilder::new().frames(500).build(),
        );
        // what the library holds of the track: the PcmHash of the same samples (as a FLAC
        // of them has it, `audio_hash` tests that), and no byte of the AIFF
        let held = library_scan::hash_file(&library_scan::test_support::scan_file(
            &dir.path().join("held"),
            "track.wav",
            &WavBuilder::new()
                .frames(600)
                .data_bytes(audio_fixtures::le_samples(&samples, 2))
                .build(),
        ))
        .unwrap()
        .pcm
        .expect("a WAV has a PcmHash");

        let node = FakeServices::start(Setup {
            library: Some(Box::new(move |request| match request {
                LibraryRequest::KnownFiles { files } => LibraryResponse::KnownFilesResult(
                    files
                        .iter()
                        .map(|f| {
                            if f.pcm.as_ref() == Some(&held) {
                                known(MatchTier::Pcm, TrackState::Live)
                            } else {
                                FileMatch::New
                            }
                        })
                        .collect(),
                ),
                other => panic!("unexpected {other:?}"),
            })),
            ..Setup::default()
        });
        let mut out = Vec::new();
        dry_run_on(
            &node.library,
            &root,
            UploadInput::Folder,
            true,
            None,
            None,
            &mut out,
        )
        .unwrap();
        let short = short_hash(&entity(7)).to_string();
        let lines = lines_of(out);
        // (the files are listed in name order: other.aiff, track.aiff)
        assert!(
            lines[0].starts_with("new       Friday/other.aiff"),
            "{lines:?}"
        );
        assert_eq!(
            lines[1],
            format!("retagged  Friday/track.aiff  (same audio (pcm) as {short})")
        );
        assert!(
            lines.iter().any(|l| l.starts_with("1 new (")),
            "only the other one is sent: {lines:?}"
        );
    }

    #[test]
    fn a_dry_run_without_list_says_only_the_summary() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Friday");
        write(&root.join("a.flac"), b"one");
        let (node, _) = fake_node(vec![FileMatch::New]);
        let mut out = Vec::new();
        dry_run_on(
            &node.library,
            &root,
            UploadInput::Folder,
            false,
            None,
            None,
            &mut out,
        )
        .unwrap();
        let lines = lines_of(out);
        assert_eq!(lines.len(), 5, "{lines:?}");
        assert_eq!(lines[0], "1 new (3 bytes)");
    }

    #[test]
    fn a_dry_run_of_nothing_to_upload_says_what_was_skipped_before_it_fails() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Empty");
        write(&root.join("notes.txt"), b"text");
        write(&root.join(".hidden.flac"), b"x");
        // (the probe is the only request)
        let (node, asked) = fake_node(vec![]);
        let mut out = Vec::new();
        let err = dry_run_on(
            &node.library,
            &root,
            UploadInput::Folder,
            false,
            None,
            None,
            &mut out,
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("no audio files to upload"),
            "{err}"
        );
        assert_eq!(*asked.lock().unwrap(), vec![1]);
        let lines = lines_of(out);
        assert_eq!(
            lines.last().unwrap(),
            "0 unreadable or unsupported (skipped)"
        );
    }

    #[test]
    fn a_dry_run_of_a_zip_unpacks_it_under_the_scratch_base() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("Album.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("d/one.flac", options).unwrap();
        zip.write_all(b"fLaC 1").unwrap();
        zip.finish().unwrap();
        let (node, _) = fake_node(vec![FileMatch::New]);
        let base = dir.path().join("base");
        let cache_file = dir.path().join("cache.json");
        let mut out = Vec::new();
        dry_run_on(
            &node.library,
            &zip_path,
            UploadInput::File(Upload::Zip),
            true,
            Some(cache_file.clone()),
            Some(&base),
            &mut out,
        )
        .unwrap();
        assert_eq!(lines_of(out)[0], "new       Album/one.flac  (6 bytes)");
        assert!(!cache_file.exists(), "what a ZIP unpacks to is not cached");
        // nothing is left behind in the base
        assert_eq!(std::fs::read_dir(&base).unwrap().count(), 0);
    }

    #[test]
    fn a_node_that_cannot_be_asked_fails_the_dry_run_before_any_scan() {
        let dir = tempfile::tempdir().unwrap();
        // an empty folder: a scan first would say there is nothing to upload
        let err = dry_run(&local_ctx(), dir.path(), UploadInput::Folder, false);
        let text = failure_text(err);
        assert!(!text.contains("no audio files"), "{text}");
    }
}
