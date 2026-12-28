//! The host side of a stick import that the CLI (`mdma rekordbox import <stick>`) and the node
//! (`mdma-usb`, a stick plugged into it) share (ADR-057): reading the stick's audio files for a
//! plan, identifying one file for the per-track [`job`](crate::job) (stat, hash through the
//! host's hash cache, the library's conversions and `KnownFiles`, the metadata ladder, the one
//! classifier), naming it in the inbox, handing it over, following its conversion, applying a
//! library track's facts and writing a playlist.
//!
//! What differs between the hosts is passed in:
//!
//! - the **transport** ([`Transport`]): how a stick file is read once to be identified (the node:
//!   copied into a hidden staging place of its inbox and hashed there, on its own fast disk; the
//!   CLI: hashed where it is, since its expensive step is the upload), how it gets into the
//!   node's inbox (the node: the staged copy put in place, or a copy from the read-only mount;
//!   the CLI: an HTTP PUT), how a staged copy that is not kept is let go, and how a file is
//!   ingested (each host ingests as its own writer);
//! - the **library connection** (a [`LibraryBackend`]: the gateway or the local IPC socket);
//! - the **hash cache** (the CLI: the OS cache, keyed by path; the node: its own, keyed by the
//!   drive's file system);
//! - the **metadata ladder** ([`ByMetadata`]: a search of the node's library).
//!
//! The stick is only ever read through `stick-files` (read-only, confined to the stick).
//!
//! **Three tiers** (ADR-057 amendment 2026-12-15). Identify reads no file: a file the hash cache
//! knows (by drive, path, size and modification time) is judged from its cached hashes; a file
//! whose metadata names exactly one library track and whose size is what that track's audio
//! would weigh ([`crate::ladder::probably_the_same`]) is [`Bucket::Probable`]; any other is
//! [`Identified::Unread`], and the job fetches it: one read through the transport, its hashes
//! kept in the cache (saved as the run goes, so a run cut short keeps what it read), then the
//! library is asked and the file judged. A fetched copy the library lacks is kept for the send;
//! any other is let go at once, and what is left at the end of a run (a cancel) is let go then.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use audio_format::AudioFormat;
use library_ipc_client::{
    ClientError, ContentHash, ConversionState, FileIdentity, FileMatch, InboxConversion, InboxPath,
    IngestResult, TrackInfo,
};
use library_scan::{
    ask_known, hash_file_cancellable, open_strict, plan, scan_single_file, FileHash, HashCache,
    HashFailure, Hashed, Hashes, Outcome, Planned, ScanFile,
};
use library_search::TrackQuery;
use mdma_client::LibraryBackend;
use pioneer_import::{StickCollection, StickTrack};
use playlist_import::{write_playlist_lines, LibraryTrackLookup, SanitizedPlaylistName};
use rekordbox_import_report::{GridRow, GridVerdict, MissingReason, Mode, TrackRef};
use rekordbox_xml::RekordboxTrack;
use stick_files::StickFiles;
use tracing::debug;
use track_formatter::short_hash;
use track_matcher::MatchResult;

use crate::energy::{Bases, EnergyReport, EnergySync};
use crate::job::{
    self, Conversion, Event, Failure, Identified, Job, Keep, PlaylistWrite, Ports, SendError,
    Summary, Ticket, TicketId,
};
use crate::ladder::{
    classify, definitive_entity, probably_the_same, Bucket, L0Facts, Measured, Miss, Stat,
};
use crate::stick::{states_of, stick_path};
use crate::{apply_entity, playlist_lines, with_metadata_matcher, ImportInput, Origin};
use crate::{pcm_header, tag_size};

// ---------------------------------------------------------------------------------------------
// Naming

/// The label of a stick for its inbox folder and its `# missing:` lines: `name` made a name the
/// library can hold (the playlist names' rules), or `stick` when nothing of it is left.
pub fn stick_label(name: &str) -> String {
    SanitizedPlaylistName::new(name).map_or_else(
        |_| "stick".to_string(),
        |name| name.name().as_str().to_string(),
    )
}

/// The label of the stick mounted at `root`: the name of that folder ([`stick_label`]).
pub fn stick_label_of(root: &Path) -> String {
    stick_label(
        &root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
    )
}

/// Where the file at `pdb_path` with this `content` goes in the node's inbox:
/// `rekordbox-<label>/<content short hash>/<pdb path>`. A run that follows finds its own file
/// there, and two files never share a path.
pub fn inbox_path(
    label: &str,
    content: &ContentHash,
    pdb_path: &str,
) -> Result<InboxPath, MissingReason> {
    InboxPath::new(&format!(
        "rekordbox-{label}/{}/{}",
        short_hash(content),
        pdb_path.trim_start_matches('/')
    ))
    .map_err(|_| MissingReason::Refused("inbox path".to_string()))
}

// ---------------------------------------------------------------------------------------------
// Failures

/// An error reading a file that a second read will not mend.
pub fn unreadable_for_good(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::NotFound
            | ErrorKind::PermissionDenied
            | ErrorKind::InvalidData
            | ErrorKind::InvalidInput
            | ErrorKind::UnexpectedEof
            | ErrorKind::Unsupported
    )
}

/// A file that could not be read: broken when a second read will not mend it, else tried again.
pub fn read_failure(kind: ErrorKind, said: &str) -> Failure {
    if unreadable_for_good(kind) {
        Failure::Broken(MissingReason::Unreadable)
    } else {
        Failure::Transient(said.to_string())
    }
}

/// A failed request to the library: transient when it could not be reached, else `broken`.
pub fn library_failure<E>(error: &ClientError, broken: E) -> Failure<E> {
    if error.is_unreachable() {
        Failure::Transient(error.to_string())
    } else {
        Failure::Broken(broken)
    }
}

/// What `KnownFiles` is asked of a file with these hashes.
pub fn identity_of(hashes: &Hashes) -> FileIdentity {
    FileIdentity {
        content: hashes.content.clone(),
        audio: hashes.audio.clone(),
        pcm: hashes.pcm.clone(),
    }
}

// ---------------------------------------------------------------------------------------------
// Reading the stick's audio for a plan

/// What the probable tier compares of `file` in `format`, from what its format lets be told
/// without reading the audio: a FLAC's size (not opened), a lossy file's audio without its tags,
/// a PCM file's header. A container that cannot be made out is told by its measure being left
/// out, and the tier will not call the file probable; a file that cannot be opened is a miss.
fn measure(format: AudioFormat, file: &ScanFile) -> Result<Measured, Miss> {
    let opened = || open_strict(file).map_err(|e| Miss::Unopenable(e.kind()));
    Ok(match format {
        AudioFormat::Flac => Measured::Whole(file.size),
        AudioFormat::Mp3 => Measured::Lossy {
            format,
            audio: tag_size::mp3_audio(file.size, &mut opened()?),
        },
        AudioFormat::M4a => Measured::Lossy {
            format,
            audio: tag_size::mp4_audio(file.size, &mut opened()?),
        },
        AudioFormat::Aiff => Measured::Pcm(pcm_header::aiff_header(file.size, &mut opened()?)),
        AudioFormat::Wav => Measured::Pcm(pcm_header::wav_header(file.size, &mut opened()?)),
    })
}

/// The audio file at `pdb_path` on `stick`, as the walk of an upload would find it; or why not,
/// with the kind of the error (whether a second read may mend it).
///
/// The shared scan hashes by file-system path, so the file is named below the stick's root once
/// `stick` has confirmed it is a file on the stick (links that lead out are refused). The file is
/// called by its pdb path: unique, and what a plan is keyed by.
pub fn scanned(stick: &StickFiles, pdb_path: &str) -> Result<ScanFile, (ErrorKind, String)> {
    let path = stick_path(pdb_path)
        .filter(|path| stick.exists(path))
        .map(|path| stick.root().join(path.as_path()))
        .ok_or_else(|| {
            (
                ErrorKind::NotFound,
                "the file is not on the stick".to_string(),
            )
        })?;
    let scan = scan_single_file(&path).map_err(|e| (e.kind(), e.to_string()))?;
    // the scan names what it left out by reason only: a format it does not take, or a file it
    // could not read (neither is mended by reading again)
    let left_out = scan
        .unsupported
        .into_iter()
        .map(|(_, reason)| (ErrorKind::Unsupported, reason))
        .chain(
            scan.unreadable
                .into_iter()
                .map(|(_, reason)| (ErrorKind::InvalidData, reason)),
        )
        .next();
    let mut file = scan.files.into_iter().next().ok_or_else(|| {
        left_out.unwrap_or_else(|| (ErrorKind::Unsupported, "the file is left out".to_string()))
    })?;
    file.name = pdb_path.to_string();
    Ok(file)
}

/// The audio files the tracks of a stick name, as a plan sees them without reading them: the
/// one rule for a file the plan cannot read, for the CLI and the node alike.
#[derive(Debug, Default)]
pub struct StickAudio {
    /// The files that can be read, each once, in track order, called by their pdb path.
    pub files: Vec<ScanFile>,
    /// The files that cannot, by pdb path, with the kind of error and why.
    pub unreadable: Vec<(String, ErrorKind, String)>,
    sizes: HashMap<String, u64>,
    failures: HashMap<String, (ErrorKind, String)>,
}

impl StickAudio {
    /// The audio files `tracks` name on `stick`.
    pub fn of(stick: &StickFiles, tracks: &[StickTrack]) -> Self {
        let mut audio = Self::default();
        let mut seen = HashSet::new();
        for track in tracks {
            let pdb = &track.audio_path;
            if !seen.insert(pdb) {
                continue;
            }
            match scanned(stick, pdb) {
                Ok(file) => {
                    audio.sizes.insert(pdb.clone(), file.size);
                    audio.files.push(file);
                }
                Err((kind, reason)) => {
                    audio.failures.insert(pdb.clone(), (kind, reason.clone()));
                    audio.unreadable.push((pdb.clone(), kind, reason));
                }
            }
        }
        audio
    }

    /// What a stat says of the file at `pdb`: its size; absent when it is not on the stick;
    /// unknown when it is there and cannot be read.
    pub fn stat(&self, pdb: &str) -> Stat {
        match (self.sizes.get(pdb), self.failures.get(pdb)) {
            (Some(size), _) => Stat::of(Some(*size)),
            (None, Some((kind, _))) if *kind != ErrorKind::NotFound => Stat::Unknown,
            (None, _) => Stat::Absent,
        }
    }

    /// What a plan knows of the file at `pdb` when it cannot read it: it is unreadable. None for
    /// a file it can read, and for one that is not there (its stat says so).
    pub fn unreadable_outcome(&self, pdb: &str) -> Option<Outcome> {
        match self.failures.get(pdb) {
            Some((kind, reason)) if *kind != ErrorKind::NotFound => {
                Some(Outcome::Unreadable(HashFailure {
                    kind: *kind,
                    reason: reason.clone(),
                }))
            }
            _ => None,
        }
    }

    /// The bucket of every file the plan cannot read, by the one classifier: broken, as the job
    /// will find it.
    pub fn broken_buckets(&self) -> HashMap<String, Bucket> {
        self.failures
            .keys()
            .filter_map(|pdb| {
                classify(
                    &L0Facts::unprobed(self.stat(pdb)),
                    self.unreadable_outcome(pdb).as_ref(),
                )
                .map(|bucket| (pdb.clone(), bucket))
            })
            .collect()
    }
}

/// What the library holds of `files`, from what the hash cache already knows of them only: no
/// file is read. A file the cache does not know has no outcome. `ask` is the library's
/// `KnownFiles`.
pub fn plan_from_cache(
    files: &[ScanFile],
    cache: &HashCache,
    ask: impl FnMut(&[FileIdentity]) -> Result<Vec<FileMatch>, ClientError>,
) -> Result<Vec<Planned>, String> {
    let mut ask = ask;
    let (files, results): (Vec<ScanFile>, Vec<FileHash>) = files
        .iter()
        .filter_map(|file| {
            cache
                .get(file)
                .map(|hashes| (file.clone(), FileHash::Hashed(hashes)))
        })
        .unzip();
    let hashed = Hashed { files, results };
    let matches = ask_known(&hashed.identities(), |batch| ask(batch).map_err(Into::into))
        .map_err(|e| e.to_string())?;
    plan(hashed, matches).map_err(|e| e.to_string())
}

/// The bucket of each planned file, by its pdb path, by the one classifier: a file is judged by
/// its size, and a file new by every hash stays new here (the metadata ladder decides it after,
/// `stick::resolve`). A twin has the bucket of the file it repeats.
pub fn buckets_of(planned: &[Planned]) -> HashMap<String, Bucket> {
    let sizes: HashMap<&str, u64> = planned
        .iter()
        .map(|planned| (planned.file.name.as_str(), planned.file.size))
        .collect();
    states_of(planned, |name| {
        L0Facts::unprobed(Stat::of(sizes.get(name).copied()))
    })
}

/// The outcome of each planned file by its pdb path, a twin's being the outcome of the file it
/// repeats; a cancelled file has none.
pub fn outcomes_of(planned: &[Planned]) -> HashMap<String, Outcome> {
    let mut outcomes: HashMap<String, Outcome> = HashMap::new();
    for Planned { file, outcome } in planned {
        let outcome = match outcome {
            Outcome::SameAsEarlier { first } => outcomes.get(first).cloned(),
            Outcome::Cancelled => None,
            other => Some(other.clone()),
        };
        if let Some(outcome) = outcome {
            outcomes.insert(file.name.clone(), outcome);
        }
    }
    outcomes
}

// ---------------------------------------------------------------------------------------------
// The job's ports

/// The metadata ladder (ADR-047) for one stick track over the node's library; an error when a
/// search failed, which is never "not in the library".
pub type ByMetadata<'a> = dyn Fn(&RekordboxTrack) -> Result<MatchResult, String> + 'a;

/// The metadata ladder (ADR-047) over `lookup`, one track at a time: a failed search is an
/// error, never "not in the library".
pub fn by_lookup<S, E>(
    lookup: &LibraryTrackLookup<S>,
) -> impl Fn(&RekordboxTrack) -> Result<MatchResult, String> + '_
where
    S: Fn(&TrackQuery) -> Result<Vec<TrackInfo>, E>,
    E: std::fmt::Display,
{
    move |track: &RekordboxTrack| {
        with_metadata_matcher(lookup, |by_metadata| by_metadata(track)).map_err(|e| e.to_string())
    }
}

/// The lookup over `library`'s own search: what a host on the node asks (the CLI asks the node
/// through its facts, the same search).
pub fn library_lookup(
    library: &LibraryBackend,
) -> LibraryTrackLookup<impl Fn(&TrackQuery) -> Result<Vec<TrackInfo>, ClientError> + '_> {
    LibraryTrackLookup::new(move |query: &TrackQuery| library.search(query))
}

/// The stick's tracks as the job and the report name them, in collection order.
pub fn track_refs(collection: &StickCollection) -> Vec<TrackRef> {
    collection
        .tracks
        .iter()
        .map(|t| crate::track_ref(&t.track))
        .collect()
}

/// Says what a host goes on without (the hashes could not be kept): the CLI prints it, the node
/// logs it.
pub type Warn<'a> = dyn Fn(&str) + 'a;

/// How many looks at a handed-over file may find it neither converting nor in the library before
/// it is given up as lost (`Refused("lost")`). With the job's backoff (2 s doubling to 60 s)
/// that is about six minutes: longer than the library takes to list an ingest.
pub const LOST_POLLS: u32 = 10;

/// A stick file read into the node for its identification: where its copy waits, hidden from
/// the library, until it is put in place for an ingest or let go. What the path is, is the
/// node's business: the shared host only hands it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged(pub std::path::PathBuf);

/// What one read of a stick file gave: its hashes, and the copy that read left on the node
/// (none for a host that reads the file where it is).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    pub hashes: Hashes,
    pub staged: Option<Staged>,
}

/// Reads a stick file once for its hashes (see [`Transport`]), leaving a copy only when [`Keep`]
/// says one could be sent. `Mismatch` when what was read is not what was kept (a bad read or
/// write).
pub type Fetch<'a> = dyn Fn(&ScanFile, Keep) -> Result<Fetched, SendError> + 'a;

/// Puts a stick file into the node's inbox, as close to the path asked for as it can (a name
/// taken by another file gives way), checked against the file's content hash: where it is now.
/// The copy a fetch left of the same content is handed along when there is one: it is put in
/// place instead of reading the stick again. `Mismatch` when the bytes read are not that content.
pub type Deliver<'a> = dyn Fn(&ScanFile, &ContentHash, &InboxPath, Option<&Staged>) -> Result<InboxPath, SendError>
    + 'a;

/// Lets go of a copy a fetch left, that is not kept (never an error: what cannot be removed is
/// the host's to say).
pub type Discard<'a> = dyn Fn(&Staged) + 'a;

/// Has the library ingest a file of its inbox, as the host's own writer.
pub type Ingest<'a> = dyn Fn(&InboxPath) -> Result<IngestResult, ClientError> + 'a;

/// How a host reads a stick file and hands it to the library.
#[derive(Clone, Copy)]
pub struct Transport<'a> {
    pub fetch: &'a Fetch<'a>,
    pub deliver: &'a Deliver<'a>,
    pub discard: &'a Discard<'a>,
    pub ingest: &'a Ingest<'a>,
}

/// The fetch of a host that reads a stick file where it is (the CLI, whose expensive step is the
/// upload after): hashed in one read, nothing left behind. A cancel in the middle of the file is
/// a transient failure the job sees the cancel of.
pub fn hash_in_place(file: &ScanFile, cancel: &AtomicBool) -> Result<Fetched, SendError> {
    match hash_file_cancellable(file, cancel) {
        Ok(hashes) => Ok(Fetched {
            hashes,
            staged: None,
        }),
        Err(e) if cancel.load(std::sync::atomic::Ordering::SeqCst) => Err(SendError::Failed(
            Failure::Transient(format!("cancelled: {e}")),
        )),
        Err(e) => Err(SendError::Failed(read_failure(e.kind(), &e.to_string()))),
    }
}

/// How often at most the hash cache is saved while a run reads files: a run that is cut short
/// (a cancel, an unplugged stick, a restart of the service) keeps what it read but the last
/// few seconds.
pub const CACHE_SAVE_EVERY: Duration = Duration::from_secs(10);

/// A file handed to the library, as the status port follows it: what `KnownFiles` is asked for
/// the track it became. The library's list of conversions only says how far it is: the track is
/// never taken from it (an entry at the same path may be another file's).
#[derive(Debug, Clone)]
struct Handed {
    identity: FileIdentity,
}

/// What a host hands the per-track job of a stick: identify (the stick file hashed through the
/// host's hash cache, the library's conversions and `KnownFiles`, the metadata ladder for a file
/// new by every hash, and the one classifier), send (the host's transport), status (the
/// library's conversions for how far, `KnownFiles` for the track) and the playlist writer.
pub struct StickHost<'a> {
    library: &'a LibraryBackend,
    stick: &'a StickFiles,
    /// The stick's tracks by their rekordbox id.
    tracks: HashMap<u32, &'a StickTrack>,
    label: String,
    by_metadata: &'a ByMetadata<'a>,
    transport: Transport<'a>,
    warn: &'a Warn<'a>,
    cache: RefCell<HashCache>,
    /// Whether the hashes were kept since the last was added.
    cache_saved: Cell<bool>,
    /// Whether a failure to keep them was said already (it is said once a run).
    save_failure_said: Cell<bool>,
    /// What identify found of each stick file, by its pdb path: a file several tracks name is
    /// identified once and they share its bucket (a twin, as `stick::states_of` gives it).
    found: RefCell<HashMap<String, Identified>>,
    /// The library's conversions as identify saw them: asked once, before anything is sent.
    conversions: RefCell<Option<Vec<InboxConversion>>>,
    /// What the metadata ladder said of each track, by its rekordbox id: asked once a run.
    meta: RefCell<HashMap<u32, MatchResult>>,
    /// What the probable tier said of each stick file, by its pdb path: the library track it
    /// probably is, or none (and why was logged then). Not kept in `found`, which a fetch trusts.
    probed: RefCell<HashMap<String, Option<ContentHash>>>,
    /// The copies fetches left that are kept for a send, by their content (tracks that are one
    /// file share one).
    staged: RefCell<HashMap<ContentHash, Staged>>,
    /// A fetch whose file was read but not yet judged (the library could not be asked): its
    /// read is not repeated, by pdb path.
    unjudged: RefCell<HashMap<String, Fetched>>,
    /// When the hash cache was last saved while reading.
    saved_at: Cell<Option<Instant>>,
    handed: RefCell<HashMap<TicketId, Handed>>,
    /// How many looks in a row found a handed-over file nowhere (see [`LOST_POLLS`]).
    unseen: RefCell<HashMap<TicketId, u32>>,
    /// The grids-only re-read: the rows of the tracks identify left out (the others are the
    /// apply port's).
    grid_rows: RefCell<Vec<GridRow>>,
}

/// The bucket of a file by the one classifier, from its stat, the outcome of its hashes and the
/// metadata ladder: what identify answers.
fn judged(
    stat: Stat,
    outcome: Option<&Outcome>,
    meta: Option<MatchResult>,
) -> Result<Identified, Failure> {
    let mut l0 = L0Facts::unprobed(stat);
    if let Some(meta) = meta {
        l0.meta = meta;
    }
    let bytes = match stat {
        Stat::Present { bytes } => bytes,
        Stat::Absent | Stat::Empty | Stat::Unknown => 0,
    };
    // (no bucket only for a twin or a cancelled hashing, neither of which is asked here)
    classify(&l0, outcome)
        .map(|bucket| Identified::Judged { bucket, bytes })
        .ok_or(Failure::Broken(MissingReason::Unreadable))
}

/// Where a file is in the library's list of conversions.
fn conversion_at<'c>(
    conversions: &'c [InboxConversion],
    path: &InboxPath,
) -> Option<&'c InboxConversion> {
    conversions.iter().find(|c| c.path == *path)
}

impl<'a> StickHost<'a> {
    /// The host of a run on `stick` (read as `collection`) labelled `label` ([`stick_label`]),
    /// keeping hashes in `cache`; what it goes on without is said to `warn`. (A cancel stops a
    /// read in the middle in the transport's own fetch and deliver.)
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        library: &'a LibraryBackend,
        stick: &'a StickFiles,
        collection: &'a StickCollection,
        label: &str,
        by_metadata: &'a ByMetadata<'a>,
        transport: Transport<'a>,
        warn: &'a Warn<'a>,
        cache: HashCache,
    ) -> Self {
        // a cache that only looks empty is said, never kept over (see `HashCache::load`)
        if let Some(problem) = cache.problem() {
            warn(&problem.to_string());
        }
        Self {
            library,
            stick,
            tracks: collection
                .tracks
                .iter()
                .map(|t| (t.track.track_id, t))
                .collect(),
            label: label.to_string(),
            by_metadata,
            transport,
            warn,
            cache: RefCell::new(cache),
            cache_saved: Cell::new(true),
            save_failure_said: Cell::new(false),
            found: RefCell::default(),
            conversions: RefCell::default(),
            meta: RefCell::default(),
            probed: RefCell::default(),
            staged: RefCell::default(),
            unjudged: RefCell::default(),
            saved_at: Cell::new(None),
            handed: RefCell::default(),
            unseen: RefCell::default(),
            grid_rows: RefCell::default(),
        }
    }

    /// Keep the hashes for the next run, once for what was hashed since the last time (a
    /// failure to is logged, never an error). Fetches keep them as they go (at most every
    /// [`CACHE_SAVE_EVERY`]), the first send and the end of a run keep the rest: a run cut
    /// short reads again only what it read in its last seconds.
    pub fn save_cache(&self) -> std::io::Result<()> {
        if self.cache_saved.replace(true) {
            return Ok(());
        }
        self.cache.borrow_mut().save()
    }

    /// [`Self::save_cache`], and a failure said to the host's `warn` and gone on from: the
    /// hashes are a saving, not a need.
    fn keep_hashes(&self) {
        // a cache left as it was for what was said when it was loaded: no second word of it
        if self
            .cache
            .borrow()
            .problem()
            .is_some_and(|problem| problem.refuses_saving())
        {
            return;
        }
        if let Err(e) = self.save_cache() {
            // tried again at the next save; said once a run
            self.cache_saved.set(false);
            if !self.save_failure_said.replace(true) {
                (self.warn)(&format!("Could not keep the hashes for next time: {e}"));
            }
        }
    }

    fn stick_track(&self, track: &TrackRef) -> Result<&'a StickTrack, MissingReason> {
        self.tracks
            .get(&track.rekordbox_id)
            .copied()
            .ok_or(MissingReason::Absent)
    }

    /// The identify port: what is known of the track's file without reading it. From the hash
    /// cache, what the library holds of it (or the file still converting from an earlier run);
    /// else probably a library track ([`Bucket::Probable`]); else [`Identified::Unread`].
    pub fn identify(&self, track: &TrackRef) -> Result<Identified, Failure> {
        let stick_track = self.stick_track(track).map_err(Failure::Broken)?;
        let pdb = &stick_track.audio_path;
        if let Some(found) = self.found.borrow().get(pdb) {
            return Ok(found.clone());
        }
        let file = match self.stick_file(pdb)? {
            Ok(file) => file,
            Err(judged) => return self.remember(pdb, judged),
        };
        let cached = self.cache.borrow().get(&file);
        if let Some(hashes) = cached {
            let judged = self.judge(stick_track, &file, hashes)?;
            return self.remember(pdb, judged);
        }
        if let Some(entity) = self.probable(stick_track, &file)? {
            return Ok(Identified::Judged {
                bucket: Bucket::Probable { entity },
                bytes: file.size,
            });
        }
        Ok(Identified::Unread { bytes: file.size })
    }

    /// The identify port of the grids-only re-read (ADR-069 §7). The track joins a library track
    /// by the metadata ladder, definitively and never by artist and title alone; and when that
    /// library track has no grid at all, only if the stick file is probably it (ADR-066: its
    /// header, never its audio). No file is read, hashed or copied: the answer is a library
    /// track to apply the grid to, or [`Identified::NotIdentified`] with its row.
    pub fn identify_grid(&self, track: &TrackRef) -> Result<Identified, Failure> {
        let stick_track = self.stick_track(track).map_err(Failure::Broken)?;
        let entity = match definitive_entity(&self.meta_of(stick_track)?) {
            Ok(entity) => entity,
            Err(miss) => {
                debug!(rekordbox_id = track.rekordbox_id, "not identified: {miss}");
                return Ok(self.not_identified(track));
            }
        };
        let info = self
            .library
            .get_track(&entity)
            .map_err(|e| library_failure(&e, MissingReason::Refused("get track".to_string())))?;
        if info.beat_grid.is_none() {
            let probable = match self.stick_file(&stick_track.audio_path)? {
                Ok(file) => self.probable(stick_track, &file)?,
                Err(_) => None,
            };
            if probable.is_none() {
                return Ok(self.not_identified(track));
            }
        }
        Ok(Identified::Judged {
            bucket: Bucket::SameTrack { entity },
            bytes: 0,
        })
    }

    /// The track is left out of the grids-only re-read: its row says so.
    fn not_identified(&self, track: &TrackRef) -> Identified {
        self.grid_rows.borrow_mut().push(GridRow {
            track: track.clone(),
            verdict: GridVerdict::NotIdentified,
            old: None,
            new: None,
            drift_ms: None,
            user_grid: false,
            cues_on_beat: 0,
            cue_shift_ms: 0,
            beat_base_shift: None,
            user_cues_on_beat: None,
            note: None,
        });
        Identified::NotIdentified
    }

    /// The fetch port: read the track's file once with the host's transport, keep its hashes,
    /// ask the library and judge it. A copy it left is kept for the send when the library lacks
    /// the file, else let go at once.
    pub fn fetch(&self, track: &TrackRef, keep: Keep) -> Result<Identified, SendError> {
        let stick_track = self
            .stick_track(track)
            .map_err(|reason| SendError::Failed(Failure::Broken(reason)))?;
        let pdb = &stick_track.audio_path;
        if let Some(found) = self.found.borrow().get(pdb) {
            return Ok(found.clone());
        }
        let file = match self.stick_file(pdb).map_err(SendError::Failed)? {
            Ok(file) => file,
            Err(judged) => return self.remember(pdb, judged).map_err(SendError::Failed),
        };
        let pending = self.unjudged.borrow_mut().remove(pdb);
        let fetched = match pending {
            Some(fetched) => fetched,
            None => {
                let fetched = (self.transport.fetch)(&file, keep)?;
                self.cache.borrow_mut().put(&file, &fetched.hashes);
                self.cache_saved.set(false);
                self.keep_hashes_now_and_then();
                fetched
            }
        };
        let judged = match self.judge(stick_track, &file, fetched.hashes.clone()) {
            Ok(judged) => judged,
            Err(failure) => {
                // judged again when tried again, without a second read
                self.unjudged.borrow_mut().insert(pdb.clone(), fetched);
                return Err(SendError::Failed(failure));
            }
        };
        if let Some(staged) = fetched.staged {
            let copies = match &judged {
                Identified::Judged { bucket, .. } => bucket.copies(),
                _ => false,
            };
            let keep = keep == Keep::Copy && copies;
            let content = fetched.hashes.content;
            let mut kept = self.staged.borrow_mut();
            if keep && !kept.contains_key(&content) {
                kept.insert(content, staged);
            } else {
                // the library has it, or another track's copy carries the same bytes
                (self.transport.discard)(&staged);
            }
        }
        self.remember(pdb, judged).map_err(SendError::Failed)
    }

    /// What two tracks naming the same file share: it is judged once.
    fn remember(&self, pdb: &str, judged: Identified) -> Result<Identified, Failure> {
        self.found
            .borrow_mut()
            .insert(pdb.to_string(), judged.clone());
        Ok(judged)
    }

    /// The file at `pdb` as a stat finds it; or, when there is nothing to read (absent, empty),
    /// what it is judged.
    fn stick_file(&self, pdb: &str) -> Result<Result<ScanFile, Identified>, Failure> {
        if !stick_path(pdb).is_some_and(|path| self.stick.exists(&path)) {
            return Ok(Err(judged(Stat::Absent, None, None)?));
        }
        let file = scanned(self.stick, pdb).map_err(|(kind, said)| read_failure(kind, &said))?;
        let stat = Stat::of(Some(file.size));
        if stat == Stat::Empty {
            return Ok(Err(judged(stat, None, None)?));
        }
        Ok(Ok(file))
    }

    /// What the metadata ladder says of the track, asked once a run (a failed search is tried
    /// again, never taken as no match).
    fn meta_of(&self, stick_track: &StickTrack) -> Result<MatchResult, Failure> {
        let id = stick_track.track.track_id;
        if let Some(meta) = self.meta.borrow().get(&id) {
            return Ok(meta.clone());
        }
        let meta = (self.by_metadata)(&stick_track.track).map_err(Failure::Transient)?;
        self.meta.borrow_mut().insert(id, meta.clone());
        Ok(meta)
    }

    /// The library track the file probably is, without reading its audio: the metadata names
    /// exactly one, by more than artist and title alone (a duration, an ISRC), and the file is
    /// what that track's audio would be in the file's format (a PCM file's length and channels,
    /// a lossy file's audio without its tags: a few bytes of its container tell). None when any
    /// of it is not so, or cannot be told: the file is read then, and why is logged at debug.
    ///
    /// Said once of a file, however many tracks name it (and however often asked).
    fn probable(
        &self,
        stick_track: &StickTrack,
        file: &ScanFile,
    ) -> Result<Option<ContentHash>, Failure> {
        let pdb = &stick_track.audio_path;
        if let Some(said) = self.probed.borrow().get(pdb) {
            return Ok(said.clone());
        }
        let probable = match self.probable_or_why(stick_track, file)? {
            Ok(entity) => Some(entity),
            Err(miss) => {
                debug!(
                    pdb = %pdb,
                    rekordbox_id = stick_track.track.track_id,
                    "not probably in the library, the file is read: {miss}"
                );
                None
            }
        };
        self.probed
            .borrow_mut()
            .insert(pdb.clone(), probable.clone());
        Ok(probable)
    }

    fn probable_or_why(
        &self,
        stick_track: &StickTrack,
        file: &ScanFile,
    ) -> Result<Result<ContentHash, Miss>, Failure> {
        let entity = match definitive_entity(&self.meta_of(stick_track)?) {
            Ok(entity) => entity,
            Err(miss) => return Ok(Err(miss)),
        };
        let Some(format) = file
            .path
            .extension()
            .and_then(|ext| ext.to_str())
            .and_then(AudioFormat::from_extension)
        else {
            return Ok(Err(Miss::UnknownFormat));
        };
        let info = match self.library.get_track(&entity) {
            Ok(info) => info,
            Err(e) if e.is_unreachable() => return Err(Failure::Transient(e.to_string())),
            // (the track is gone, or the library will not say: the file is read)
            Err(e) => return Ok(Err(Miss::LibraryUnavailable(e.to_string()))),
        };
        Ok(measure(format, file)
            .and_then(|measured| probably_the_same(measured, &info))
            .map(|()| entity))
    }

    /// What the library holds of the file with these `hashes`: the file converting from an
    /// earlier run, or its bucket by the one classifier (the metadata ladder deciding a file new
    /// by every hash).
    fn judge(
        &self,
        stick_track: &StickTrack,
        file: &ScanFile,
        hashes: Hashes,
    ) -> Result<Identified, Failure> {
        let pdb = &stick_track.audio_path;
        if let Some(in_flight) = self.in_flight(pdb, file, &hashes)? {
            return Ok(in_flight);
        }
        let refused = || MissingReason::Refused("known files".to_string());
        let hashed = Hashed {
            files: vec![file.clone()],
            results: vec![FileHash::Hashed(hashes)],
        };
        let matches = self
            .library
            .known_files(&hashed.identities())
            .map_err(|e| library_failure(&e, refused()))?;
        let planned = plan(hashed, matches).map_err(|_| Failure::Broken(refused()))?;
        let outcome = &planned[0].outcome;
        // L3: the metadata ladder decides a file new by every hash
        let meta = match outcome {
            Outcome::New { .. } => Some(self.meta_of(stick_track)?),
            _ => None,
        };
        judged(Stat::of(Some(file.size)), Some(outcome), meta)
    }

    /// Keep the hashes when the last save is [`CACHE_SAVE_EVERY`] ago (or none was made).
    fn keep_hashes_now_and_then(&self) {
        let now = Instant::now();
        if self
            .saved_at
            .get()
            .is_some_and(|at| now.duration_since(at) < CACHE_SAVE_EVERY)
        {
            return;
        }
        self.saved_at.set(Some(now));
        self.keep_hashes();
    }

    /// Let go of every copy a fetch left that was not sent (a run that was cancelled, a track
    /// that broke, audio that the selection does not bring along).
    pub fn discard_unsent(&self) {
        let staged: Vec<Staged> = self
            .staged
            .borrow_mut()
            .drain()
            .map(|(_, staged)| staged)
            .chain(
                self.unjudged
                    .borrow_mut()
                    .drain()
                    .filter_map(|(_, fetched)| fetched.staged),
            )
            .collect();
        for staged in &staged {
            (self.transport.discard)(staged);
        }
    }

    /// The file, when the library is converting it from an earlier run (it is at its inbox
    /// path, queued, converting or retrying): followed, not sent again.
    fn in_flight(
        &self,
        pdb: &str,
        file: &ScanFile,
        hashes: &Hashes,
    ) -> Result<Option<Identified>, Failure> {
        let Ok(inbox) = inbox_path(&self.label, &hashes.content, pdb) else {
            return Ok(None);
        };
        if self.conversions.borrow().is_none() {
            let status = self
                .library
                .status()
                .map_err(|e| library_failure(&e, MissingReason::Refused("status".to_string())))?;
            *self.conversions.borrow_mut() = Some(status.conversions);
        }
        let converting = self.conversions.borrow().as_deref().is_some_and(|all| {
            conversion_at(all, &inbox).is_some_and(|c| {
                matches!(
                    c.state,
                    ConversionState::Queued
                        | ConversionState::Converting
                        | ConversionState::Retrying { .. }
                        | ConversionState::Unknown
                )
            })
        });
        if !converting {
            return Ok(None);
        }
        let ticket = Ticket {
            id: TicketId(inbox.as_str().to_string()),
            bytes: file.size,
        };
        self.handed.borrow_mut().insert(
            ticket.id.clone(),
            Handed {
                identity: identity_of(hashes),
            },
        );
        Ok(Some(Identified::InFlight {
            ticket,
            content: hashes.content.clone(),
        }))
    }

    /// The send port: deliver the file into the inbox with the host's transport (checked against
    /// the plan's content hash; the copy a fetch kept of it put in place) and ingest it.
    pub fn send(&self, track: &TrackRef, hashes: &Hashes) -> Result<Ticket, SendError> {
        // what was hashed is kept before anything is sent
        self.keep_hashes();
        let broken = |reason| SendError::Failed(Failure::Broken(reason));
        let stick_track = self.stick_track(track).map_err(broken)?;
        let pdb = &stick_track.audio_path;
        let file = scanned(self.stick, pdb)
            .map_err(|(kind, said)| SendError::Failed(read_failure(kind, &said)))?;
        let wanted = inbox_path(&self.label, &hashes.content, pdb).map_err(broken)?;
        // the copy a fetch kept is used once: in place, or let go when putting it there failed
        // (a retry copies from the stick, as for a file the cache knew)
        let staged = self.staged.borrow_mut().remove(&hashes.content);
        let at = match (self.transport.deliver)(&file, &hashes.content, &wanted, staged.as_ref()) {
            Ok(at) => at,
            Err(e) => {
                if let Some(staged) = &staged {
                    (self.transport.discard)(staged);
                } else if e == SendError::Mismatch {
                    // the cache said these hashes, and the file does not read as them: the
                    // next run reads it again
                    self.cache.borrow_mut().forget(&file);
                    self.cache_saved.set(false);
                }
                return Err(e);
            }
        };
        let ingested = (self.transport.ingest)(&at).map_err(|e| {
            SendError::Failed(library_failure(
                &e,
                MissingReason::Refused("ingest".to_string()),
            ))
        })?;
        if let IngestResult::Failure { .. } = ingested {
            // (the library says why only in words; the kind it gives is "ingest")
            return Err(broken(MissingReason::Refused("ingest".to_string())));
        }
        let ticket = Ticket {
            id: TicketId(at.as_str().to_string()),
            bytes: file.size,
        };
        self.handed.borrow_mut().insert(
            ticket.id.clone(),
            Handed {
                identity: identity_of(hashes),
            },
        );
        Ok(ticket)
    }

    /// The status port: how far the conversion of a file handed over is, from the library's
    /// list; once it is done (or off the list), the track it became, from `KnownFiles` over the
    /// file's own hashes, the one source of the track.
    pub fn status(&self, ticket: &Ticket) -> Result<Conversion, Failure> {
        let Some(handed) = self.handed.borrow().get(&ticket.id).cloned() else {
            debug_assert!(false, "a ticket this host did not hand out: {ticket:?}");
            return Err(Failure::Broken(MissingReason::Refused(
                "unknown ticket".to_string(),
            )));
        };
        let status = self
            .library
            .status()
            .map_err(|e| library_failure(&e, MissingReason::Refused("status".to_string())))?;
        let path = InboxPath::new(&ticket.id.0)
            .map_err(|_| Failure::Broken(MissingReason::Refused("inbox path".to_string())))?;
        let done = match conversion_at(&status.conversions, &path).map(|c| &c.state) {
            Some(ConversionState::Queued | ConversionState::Converting) => {
                self.unseen.borrow_mut().remove(&ticket.id);
                return Ok(Conversion::Converting);
            }
            Some(ConversionState::Retrying { last_error, .. }) => {
                return Ok(Conversion::Retrying(last_error.clone()))
            }
            Some(ConversionState::Failed { .. }) => {
                return Ok(Conversion::Failed(MissingReason::ConversionFailed))
            }
            Some(ConversionState::Unknown) => {
                return Err(Failure::Transient(format!(
                    "the library says {} is in a state this version does not know",
                    ticket.id.0
                )))
            }
            Some(ConversionState::Done { .. }) => true,
            None => false,
        };
        let known = self
            .library
            .known_files(std::slice::from_ref(&handed.identity))
            .map_err(|e| library_failure(&e, MissingReason::Refused("known files".to_string())))?;
        if let Some(FileMatch::Known { entity, .. }) = known.into_iter().next() {
            self.unseen.borrow_mut().remove(&ticket.id);
            return Ok(Conversion::Done(entity));
        }
        // nowhere: perhaps not listed or known yet; given up after LOST_POLLS looks in a row
        let looks = {
            let mut unseen = self.unseen.borrow_mut();
            let looks = unseen.entry(ticket.id.clone()).or_insert(0);
            *looks += 1;
            *looks
        };
        if looks >= LOST_POLLS {
            return Err(Failure::Broken(MissingReason::Refused("lost".to_string())));
        }
        Err(Failure::Transient(if done {
            format!(
                "the library says {} is converted but does not know the file",
                ticket.id.0
            )
        } else {
            format!("the library no longer reports {}", ticket.id.0)
        }))
    }

    /// The playlist port: the existing writer, its missing lines worded for `origin`. True when
    /// the playlist was created.
    pub fn write_playlist(
        &self,
        write: &PlaylistWrite<'_>,
        origin: &Origin,
    ) -> Result<bool, Failure<String>> {
        playlist_lines(self.library, &write.entries, origin)
            .and_then(|lines| write_playlist_lines(self.library, write.target.name(), &lines))
            .map_err(|e| library_failure(&e, e.to_string()))
    }

    /// The rekordbox tracks of `copies`.
    fn rekordbox_tracks(&self, copies: &[&TrackRef]) -> Vec<&'a RekordboxTrack> {
        copies
            .iter()
            .filter_map(|t| self.tracks.get(&t.rekordbox_id).map(|s| &s.track))
            .collect()
    }
}

/// What the host of a run gives the job besides the ports [`StickHost`] keeps.
pub struct RunWith<'r> {
    /// What the run applies (the selection's mode).
    pub mode: Mode,
    /// Decide and report everything, write nothing: the grids-only re-read's dry run (every
    /// other dry run is a plan, `plan_report`).
    pub dry_run: bool,
    pub origin: Origin,
    /// The version the facts are written as.
    pub writer_version: &'r str,
    pub cancelled: &'r dyn Fn() -> bool,
    pub sleep: &'r mut dyn FnMut(Duration),
    pub progress: &'r mut dyn FnMut(Event),
}

/// Run `job` with `host`'s ports. One energy merge (`EnergySync`, against fresh bases: nothing
/// is remembered of a stick) is kept across every library track the job decides, so a rating is
/// merged once per track however often it is decided again. What the run did, and the merge's
/// report (none with the energy kind off).
pub fn run(
    host: &StickHost<'_>,
    job: &Job<'_>,
    with: RunWith<'_>,
) -> (Summary, Option<EnergyReport>) {
    let RunWith {
        mode,
        dry_run,
        origin,
        writer_version,
        cancelled,
        sleep,
        progress,
    } = with;
    let kinds = mode.kinds();
    let mut energy = EnergySync::new(Bases::unrecorded(), dry_run);
    // The grids-only re-read joins by the metadata alone: no file is read for it.
    let mut identify = |track: &TrackRef| {
        if mode.is_grids_only() {
            host.identify_grid(track)
        } else {
            host.identify(track)
        }
    };
    let mut fetch = |track: &TrackRef, keep: Keep| host.fetch(track, keep);
    let mut send = |track: &TrackRef, hashes: &Hashes| host.send(track, hashes);
    let mut status = |ticket: &Ticket| host.status(ticket);
    let mut write = |write: &PlaylistWrite<'_>| host.write_playlist(write, &origin);
    let mut apply = |entity: &ContentHash, settled: &[&TrackRef], fresh: &[&TrackRef]| {
        Ok(apply_entity(
            host.library,
            ImportInput::stick(writer_version),
            dry_run,
            mode,
            kinds.energy.then_some(&mut energy),
            entity,
            &host.rekordbox_tracks(settled),
            &host.rekordbox_tracks(fresh),
        ))
    };
    let mut summary = job::run(
        job,
        Ports {
            identify: &mut identify,
            fetch: &mut fetch,
            send: &mut send,
            status: &mut status,
            apply: &mut apply,
            write_playlist: &mut write,
            cancelled,
            sleep,
            progress,
        },
    );
    host.discard_unsent();
    host.keep_hashes();
    // The grids-only re-read: one row per track, in stick order.
    let rows = &mut summary.report.grid_rows;
    rows.append(&mut host.grid_rows.borrow_mut());
    rows.sort_by_key(|row| row.track.rekordbox_id);
    let energy = kinds.energy.then(|| energy.finish().0);
    (summary, energy)
}

/// The ports of a real run against a stick built by `pioneer_export` in a temp folder, a library
/// in memory (which keeps the facts it is sent) and a fake inbox.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::Summary;
    use crate::ladder::{Found, LibraryFact};
    use crate::test_support::stick_rig::{TestInbox, TestNode, TestStick, LABEL};
    use library_ipc_client::LibraryRequest;
    use library_scan::{hash_file, KeyScheme};
    use pretty_assertions::assert_eq;
    use rekordbox_import_report::{Orphaned, PlaylistSelection, Selection};
    use std::cell::Cell;
    use std::collections::VecDeque;
    use track_matcher::{AmbiguityReason, MatchConfidence, NoMatchReason};

    fn entity(c: char) -> ContentHash {
        ContentHash::new(format!("sha256:{}", c.to_string().repeat(64)))
    }

    fn no_match(_: &RekordboxTrack) -> Result<MatchResult, String> {
        Ok(MatchResult::NoMatch(NoMatchReason::NoTrackWithArtistTitle))
    }

    fn everything() -> Selection {
        Selection {
            playlists: PlaylistSelection::default(),
            orphaned: Orphaned::All,
            mode: Mode::Import(rekordbox_import_report::Kinds {
                audio: true,
                ..Default::default()
            }),
            ..Selection::default()
        }
    }

    struct Ran {
        summary: Summary,
        energy: Option<EnergyReport>,
        events: Vec<Event>,
        sleeps: Vec<Duration>,
    }

    fn ingest_on<'n>(
        node: &'n TestNode,
    ) -> impl Fn(&InboxPath) -> Result<IngestResult, ClientError> + 'n {
        |path: &InboxPath| node.library.backend.ingest_file(path)
    }

    /// The fetch, deliver and discard ports of a transport over `inbox`.
    #[allow(clippy::type_complexity)]
    fn inbox_ports(
        inbox: &TestInbox,
    ) -> (
        impl Fn(&ScanFile, Keep) -> Result<Fetched, SendError> + '_,
        impl Fn(&ScanFile, &ContentHash, &InboxPath, Option<&Staged>) -> Result<InboxPath, SendError>
            + '_,
        impl Fn(&Staged) + '_,
    ) {
        (
            move |file: &ScanFile, keep: Keep| inbox.fetch(file, keep),
            move |file: &ScanFile,
                  content: &ContentHash,
                  path: &InboxPath,
                  staged: Option<&Staged>| {
                inbox.deliver(file, content, path, staged)
            },
            move |staged: &Staged| inbox.discard(staged),
        )
    }

    fn quiet(_: &str) {}

    fn host_on<'a>(
        stick: &'a TestStick,
        node: &'a TestNode,
        by_metadata: &'a ByMetadata<'a>,
        transport: Transport<'a>,
    ) -> StickHost<'a> {
        StickHost::new(
            &node.library.backend,
            &stick.files,
            &stick.collection,
            LABEL,
            by_metadata,
            transport,
            &quiet,
            HashCache::load(None, KeyScheme::path()),
        )
    }

    fn run_on(
        stick: &TestStick,
        node: &TestNode,
        inbox: &TestInbox,
        selection: &Selection,
        by_metadata: &ByMetadata<'_>,
        cancelled: &dyn Fn() -> bool,
    ) -> Ran {
        run_cached(
            stick,
            node,
            inbox,
            selection,
            by_metadata,
            cancelled,
            HashCache::load(None, KeyScheme::path()),
        )
    }

    /// [`run_on`] with the hash cache `cache`.
    fn run_cached(
        stick: &TestStick,
        node: &TestNode,
        inbox: &TestInbox,
        selection: &Selection,
        by_metadata: &ByMetadata<'_>,
        cancelled: &dyn Fn() -> bool,
        cache: HashCache,
    ) -> Ran {
        let (fetch, deliver, discard) = inbox_ports(inbox);
        let ingest = ingest_on(node);
        let host = StickHost::new(
            &node.library.backend,
            &stick.files,
            &stick.collection,
            LABEL,
            by_metadata,
            Transport {
                fetch: &fetch,
                deliver: &deliver,
                discard: &discard,
                ingest: &ingest,
            },
            &quiet,
            cache,
        );
        let tracks = stick.refs();
        let job = Job {
            selection,
            playlists: &stick.collection.playlists,
            tracks: &tracks,
        };
        let (mut events, mut sleeps) = (Vec::new(), Vec::new());
        let (summary, energy) = run(
            &host,
            &job,
            RunWith {
                mode: selection.mode,
                dry_run: false,
                origin: Origin::Stick {
                    label: LABEL.into(),
                },
                writer_version: "0.61.0",
                cancelled,
                sleep: &mut |wait| sleeps.push(wait),
                progress: &mut |event| events.push(event),
            },
        );
        Ran {
            summary,
            energy,
            events,
            sleeps,
        }
    }

    fn never() -> bool {
        false
    }

    // ── the grids-only re-read (ADR-069 §7) ──────────────────────────────────────

    /// `run_on` for the grids-only re-read, as a dry run or not.
    fn run_grids(
        stick: &TestStick,
        node: &TestNode,
        inbox: &TestInbox,
        by_metadata: &ByMetadata<'_>,
        dry_run: bool,
    ) -> Ran {
        let selection = Selection {
            mode: Mode::GridsOnly,
            ..Selection::default()
        };
        run_grids_with(stick, node, inbox, by_metadata, dry_run, &selection)
    }

    fn run_grids_with(
        stick: &TestStick,
        node: &TestNode,
        inbox: &TestInbox,
        by_metadata: &ByMetadata<'_>,
        dry_run: bool,
        selection: &Selection,
    ) -> Ran {
        let (fetch, deliver, discard) = inbox_ports(inbox);
        let ingest = ingest_on(node);
        let host = host_on(
            stick,
            node,
            by_metadata,
            Transport {
                fetch: &fetch,
                deliver: &deliver,
                discard: &discard,
                ingest: &ingest,
            },
        );
        let tracks = stick.refs();
        let job = Job {
            selection,
            playlists: &stick.collection.playlists,
            tracks: &tracks,
        };
        let (mut events, mut sleeps) = (Vec::new(), Vec::new());
        let (summary, energy) = run(
            &host,
            &job,
            RunWith {
                mode: selection.mode,
                dry_run,
                origin: Origin::Stick {
                    label: LABEL.into(),
                },
                writer_version: "0.66.0",
                cancelled: &never,
                sleep: &mut |wait| sleeps.push(wait),
                progress: &mut |event| events.push(event),
            },
        );
        Ran {
            summary,
            energy,
            events,
            sleeps,
        }
    }

    fn matched_as(
        confidence: MatchConfidence,
    ) -> impl Fn(&RekordboxTrack) -> Result<MatchResult, String> {
        move |_: &RekordboxTrack| Ok(MatchResult::Definitive(entity('d'), confidence.clone()))
    }

    /// A stick of `One` with a constant grid, and the grid a release before ADR-069 stored for
    /// it: the stick's, at whole ms and hundredths.
    fn stick_with_a_legacy_library_grid() -> (TestStick, music_facts::BeatGrid) {
        let stick = TestStick::with_grid(
            &["One"],
            library_ipc_client::BeatGridInfo::new(
                500,
                library_ipc_client::Bpm::from_f32(128.0).unwrap(),
                4,
            ),
        );
        let track = &stick.track("One").track;
        let rekordbox_xml::xml::TempoKind::Constant(constant) =
            track.tempo.classify(track.average_bpm)
        else {
            panic!("the stick has a constant grid");
        };
        let legacy = music_facts::BeatGrid {
            fine: None,
            method: Some(music_facts::GridMethod::RekordboxStick),
            ..rekordbox_roundtrip::grid_from_constant(&constant)
        };
        (stick, legacy)
    }

    fn rows_of(ran: &Ran) -> Vec<rekordbox_import_report::GridVerdict> {
        ran.summary
            .report
            .grid_rows
            .iter()
            .map(|row| row.verdict)
            .collect()
    }

    #[test]
    fn the_grids_only_reread_upgrades_a_legacy_grid_and_never_reads_the_audio() {
        use rekordbox_import_report::GridVerdict::{FinerPrecision, Unchanged};
        let (stick, legacy) = stick_with_a_legacy_library_grid();
        let node = TestNode::new(entity('x'));
        node.library.seed(
            &entity('d'),
            music_facts::MusicValue::BeatGrid(legacy),
            library_ipc_client::rekordbox_source("0.60.0"),
        );
        let inbox = TestInbox::default();
        let by_metadata = matched_as(MatchConfidence::ArtistTitleDuration);

        let first = run_grids(&stick, &node, &inbox, &by_metadata, false);

        // the audio is neither read nor hashed nor copied nor ingested
        assert!(inbox.fetches.borrow().is_empty() && inbox.deliveries.borrow().is_empty());
        assert!(node.ingested().is_empty());
        assert_eq!(rows_of(&first), [FinerPrecision]);
        // a retract and a write of the grid, and nothing else
        assert_eq!(node.library.write_count(), 2);
        assert_eq!(node.written_to(), HashSet::from([entity('d')]));

        let second = run_grids(&stick, &node, &inbox, &by_metadata, false);
        assert_eq!(rows_of(&second), [Unchanged]);
        // (it only asks again for the legacy twin to go: the grids stay what they were)
        assert_eq!(node.library.facts_of(&entity('d')).len(), 1);
    }

    #[test]
    fn a_grids_only_dry_run_reports_the_rows_and_writes_nothing() {
        let (stick, legacy) = stick_with_a_legacy_library_grid();
        let node = TestNode::new(entity('x'));
        node.library.seed(
            &entity('d'),
            music_facts::MusicValue::BeatGrid(legacy),
            library_ipc_client::rekordbox_source("0.60.0"),
        );
        let by_metadata = matched_as(MatchConfidence::ArtistTitleDuration);

        let ran = run_grids(&stick, &node, &TestInbox::default(), &by_metadata, true);

        assert_eq!(node.library.write_count(), 0);
        let row = &ran.summary.report.grid_rows[0];
        assert_eq!(
            row.verdict,
            rekordbox_import_report::GridVerdict::FinerPrecision
        );
        assert!(row.old.as_ref().is_some_and(|old| !old.fine));
        assert!(row.new.as_ref().is_some_and(|new| new.fine));
    }

    #[test]
    fn a_match_by_artist_and_title_alone_is_not_identified_and_nothing_is_written() {
        let (stick, legacy) = stick_with_a_legacy_library_grid();
        let node = TestNode::new(entity('x'));
        node.library.seed(
            &entity('d'),
            music_facts::MusicValue::BeatGrid(legacy),
            library_ipc_client::rekordbox_source("0.60.0"),
        );
        let inbox = TestInbox::default();
        let by_metadata = matched_as(MatchConfidence::ArtistTitleOnly);

        let ran = run_grids(&stick, &node, &inbox, &by_metadata, false);

        assert_eq!(
            rows_of(&ran),
            [rekordbox_import_report::GridVerdict::NotIdentified]
        );
        assert_eq!(ran.summary.counts.left_out.not_identified, 1);
        assert_eq!(ran.summary.counts.broken, 0, "no failure");
        assert_eq!(node.library.write_count(), 0);
        assert!(inbox.fetches.borrow().is_empty());
    }

    #[test]
    fn a_track_with_no_grid_is_written_only_when_its_file_is_probably_the_library_track() {
        use rekordbox_import_report::GridVerdict::{New, NotIdentified};
        let (stick, _) = stick_with_a_legacy_library_grid();
        let by_metadata = matched_as(MatchConfidence::ArtistTitleDuration);

        // the library says nothing of the audio: not probably it
        let node = TestNode::new(entity('x'));
        let ran = run_grids(&stick, &node, &TestInbox::default(), &by_metadata, false);
        assert_eq!(rows_of(&ran), [NotIdentified]);
        assert_eq!(node.library.write_count(), 0);

        // the library track is as long as the file plays: probably it, by its header alone
        let node = TestNode::new(entity('x'));
        node.weighs_as(&stick, "One", entity('d'));
        let inbox = TestInbox::default();
        let ran = run_grids(&stick, &node, &inbox, &by_metadata, false);
        assert_eq!(rows_of(&ran), [New]);
        assert_eq!(node.written_to(), HashSet::from([entity('d')]));
        assert!(inbox.fetches.borrow().is_empty() && inbox.deliveries.borrow().is_empty());
    }

    /// The exact grid the stick lists for its first track, as an upgrade stores it.
    fn exact_of_stick(stick: &TestStick) -> music_facts::BeatGrid {
        let track = &stick.track("One").track;
        let rekordbox_xml::xml::TempoKind::Constant(constant) =
            track.tempo.classify(track.average_bpm)
        else {
            panic!("the stick has a constant grid");
        };
        music_facts::BeatGrid {
            method: Some(music_facts::GridMethod::RekordboxStick),
            ..rekordbox_roundtrip::grid_from_constant(&constant)
        }
    }

    fn grids_in(node: &TestNode) -> Vec<music_facts::BeatGrid> {
        node.library
            .facts_of(&entity('d'))
            .into_iter()
            .filter_map(|fact| match fact {
                music_facts::MusicValue::BeatGrid(grid) => Some(grid),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_run_cut_after_the_assert_is_completed_though_the_file_is_not_probable() {
        use rekordbox_import_report::GridVerdict::Unchanged;
        let (stick, legacy) = stick_with_a_legacy_library_grid();
        let exact = exact_of_stick(&stick);
        let node = TestNode::new(entity('x'));
        let source = library_ipc_client::rekordbox_source("0.60.0");
        // the exact grid was asserted, the legacy one not yet retracted
        for grid in [legacy, exact] {
            node.library.seed(
                &entity('d'),
                music_facts::MusicValue::BeatGrid(grid),
                source.clone(),
            );
        }
        let by_metadata = matched_as(MatchConfidence::ArtistTitleDuration);

        // (the library says nothing of the audio: the file is not probable, and need not be)
        let ran = run_grids(&stick, &node, &TestInbox::default(), &by_metadata, false);

        assert_eq!(rows_of(&ran), [Unchanged]);
        assert_eq!(grids_in(&node), [exact], "the legacy grid is retracted");
    }

    #[test]
    fn a_users_grid_is_still_the_shown_one_after_a_run_and_nothing_is_written() {
        let (stick, legacy) = stick_with_a_legacy_library_grid();
        let node = TestNode::new(entity('x'));
        node.library.seed(
            &entity('d'),
            music_facts::MusicValue::BeatGrid(legacy),
            library_ipc_client::rekordbox_source("0.60.0"),
        );
        let users = music_facts::BeatGrid::new(530, legacy.bpm, 4);
        node.library.seed(
            &entity('d'),
            music_facts::MusicValue::BeatGrid(users),
            library_ipc_client::user_fact_source("0"),
        );
        let by_metadata = matched_as(MatchConfidence::ArtistTitleDuration);

        let ran = run_grids(&stick, &node, &TestInbox::default(), &by_metadata, false);

        assert_eq!(
            rows_of(&ran),
            [rekordbox_import_report::GridVerdict::Differs]
        );
        assert!(ran.summary.report.grid_rows[0].user_grid);
        assert_eq!(node.library.write_count(), 0);
        let shown = node.library.backend.get_track(&entity('d')).unwrap();
        assert_eq!(shown.beat_grid, Some(users));
    }

    #[test]
    fn a_partial_wire_selection_in_grids_only_mode_writes_only_grids() {
        let (stick, legacy) = stick_with_a_legacy_library_grid();
        let node = TestNode::new(entity('x'));
        node.library.seed(
            &entity('d'),
            music_facts::MusicValue::BeatGrid(legacy),
            library_ipc_client::rekordbox_source("0.60.0"),
        );
        // what a node is sent: the mode and nothing said of the other kinds
        let selection: Selection =
            serde_json::from_str(r#"{"mode":"grids_only","kinds":{"cues":true,"playlists":true}}"#)
                .unwrap();
        let by_metadata = matched_as(MatchConfidence::ArtistTitleDuration);

        run_grids_with(
            &stick,
            &node,
            &TestInbox::default(),
            &by_metadata,
            false,
            &selection,
        );

        let facts = node.library.facts_of(&entity('d'));
        assert!(
            facts
                .iter()
                .all(|fact| matches!(fact, music_facts::MusicValue::BeatGrid(_))),
            "{facts:?}"
        );
        assert!(node.library.playlist("Set").is_none());
    }

    #[test]
    fn several_library_tracks_for_one_stick_track_are_not_identified() {
        let (stick, legacy) = stick_with_a_legacy_library_grid();
        let node = TestNode::new(entity('x'));
        node.library.seed(
            &entity('d'),
            music_facts::MusicValue::BeatGrid(legacy),
            library_ipc_client::rekordbox_source("0.60.0"),
        );
        let ambiguous = |_: &RekordboxTrack| {
            Ok(MatchResult::Ambiguous(
                vec![entity('d'), entity('e')],
                AmbiguityReason::Isrc,
            ))
        };

        let ran = run_grids(&stick, &node, &TestInbox::default(), &ambiguous, false);

        assert_eq!(
            rows_of(&ran),
            [rekordbox_import_report::GridVerdict::NotIdentified]
        );
        assert_eq!(node.library.write_count(), 0);
    }

    #[test]
    fn a_run_applies_what_the_library_has_brings_in_what_it_lacks_and_writes_the_playlist() {
        let stick = TestStick::of(&["One", "Two", "Three"]);
        let node = TestNode::new(entity('b'));
        node.has(stick.content("One"), entity('a'));
        node.converts(&stick, "Two", entity('b'));
        let inbox = TestInbox::default();
        // Three never reads as the plan's hash
        inbox.refuse.borrow_mut().insert(
            stick.inbox("Three"),
            (0..3).map(|_| SendError::Mismatch).collect(),
        );

        let ran = run_on(&stick, &node, &inbox, &everything(), &no_match, &never);

        // Two is sent once, Three read three times, One never
        assert_eq!(
            *inbox.deliveries.borrow(),
            [
                stick.inbox("Two"),
                stick.inbox("Three"),
                stick.inbox("Three"),
                stick.inbox("Three")
            ]
        );
        assert_eq!(node.ingested(), [stick.inbox("Two")]);
        let counts = ran.summary.counts;
        assert_eq!((counts.total, counts.applied, counts.broken), (3, 2, 1));
        assert_eq!(
            ran.summary.broken,
            [(stick.track_ref("Three"), MissingReason::HashMismatch)]
        );
        // One as the library's track, Two as the track its conversion became
        assert_eq!(node.written_to(), HashSet::from([entity('a'), entity('b')]));
        let playlist = node
            .library
            .playlist("Set")
            .expect("the playlist is written");
        let lines: Vec<&str> = playlist.lines().collect();
        assert_eq!(lines.len(), 3, "{playlist}");
        assert_eq!(
            lines[2],
            "# missing: Artist - Three (hash mismatch; rekordbox stick STICK)"
        );
        assert!(ran.energy.is_some(), "the energy kind is on");
        assert!(ran.events.contains(&Event::AllSent));
        // a converting file is looked at again after the first wait
        assert!(ran.sleeps.iter().all(|wait| *wait <= job::BACKOFF_MAX));
    }

    #[test]
    fn a_file_the_node_still_converts_from_an_earlier_run_is_followed_not_sent_again() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('c'));
        node.conversions.lock().unwrap().push(InboxConversion {
            path: InboxPath::new(&stick.inbox("One")).unwrap(),
            state: ConversionState::Queued,
        });
        node.converts(&stick, "One", entity('c'));
        let inbox = TestInbox::default();

        let ran = run_on(&stick, &node, &inbox, &everything(), &no_match, &never);

        assert!(inbox.deliveries.borrow().is_empty());
        assert_eq!(ran.summary.counts.applied, 1);
        assert_eq!(node.written_to(), HashSet::from([entity('c')]));
    }

    #[test]
    fn a_new_file_whose_metadata_is_a_library_track_is_applied_to_it_and_not_sent() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('x'));
        let inbox = TestInbox::default();
        let by_metadata = |_: &RekordboxTrack| {
            Ok(MatchResult::Definitive(
                entity('d'),
                MatchConfidence::ArtistTitleDuration,
            ))
        };

        let ran = run_on(&stick, &node, &inbox, &everything(), &by_metadata, &never);

        assert!(inbox.deliveries.borrow().is_empty());
        assert_eq!(node.written_to(), HashSet::from([entity('d')]));
        assert_eq!(ran.summary.counts.applied, 1);
    }

    #[test]
    fn a_failed_metadata_search_is_tried_again_never_taken_as_new() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        let inbox = TestInbox::default();
        let asked = Cell::new(0);
        let by_metadata = |_: &RekordboxTrack| {
            asked.set(asked.get() + 1);
            if asked.get() == 1 {
                Err("library search failed".to_string())
            } else {
                Ok(MatchResult::Definitive(
                    entity('d'),
                    MatchConfidence::ArtistTitleDuration,
                ))
            }
        };

        let ran = run_on(&stick, &node, &inbox, &everything(), &by_metadata, &never);

        assert_eq!(asked.get(), 2);
        assert_eq!(ran.sleeps, [job::BACKOFF_START]);
        assert!(
            inbox.deliveries.borrow().is_empty(),
            "nothing is sent for a failed search"
        );
        assert_eq!(node.written_to(), HashSet::from([entity('d')]));
    }

    #[test]
    fn without_the_audio_kind_nothing_is_sent_and_the_track_is_unmatched() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        let inbox = TestInbox::default();
        let mut selection = everything();
        selection.edit_import_kinds(|kinds| kinds.audio = false);

        let ran = run_on(&stick, &node, &inbox, &selection, &no_match, &never);

        assert!(inbox.deliveries.borrow().is_empty());
        assert_eq!(ran.summary.counts.left_out.audio_off, 1);
        let collection: Vec<&RekordboxTrack> =
            stick.collection.tracks.iter().map(|t| &t.track).collect();
        let report = ran.summary.import_report(&collection, ran.energy);
        assert_eq!(report.matches.unmatched, 1);
        assert_eq!(
            node.library.playlist("Set").unwrap().trim_end(),
            "# missing: Artist - One (not in library; rekordbox stick STICK)"
        );
    }

    #[test]
    fn a_cancelled_run_sends_nothing_more() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        let inbox = TestInbox::default();

        let ran = run_on(&stick, &node, &inbox, &everything(), &no_match, &|| true);

        assert!(ran.summary.cancelled);
        assert!(inbox.deliveries.borrow().is_empty());
    }

    #[test]
    fn a_file_off_the_conversion_list_is_asked_of_known_files() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        let inbox = TestInbox::default();
        let (fetch, deliver, discard) = inbox_ports(&inbox);
        let ingest = ingest_on(&node);
        let host = host_on(
            &stick,
            &node,
            &no_match,
            Transport {
                fetch: &fetch,
                deliver: &deliver,
                discard: &discard,
                ingest: &ingest,
            },
        );
        let one = stick.track_ref("One");
        let Identified::Judged { bucket, .. } = host.fetch(&one, Keep::Copy).unwrap() else {
            panic!("a file the library lacks");
        };
        let ticket = host.send(&one, bucket.hashes().unwrap()).unwrap();
        // the library forgot the conversion, and does not know the file: not done, not broken
        node.conversions.lock().unwrap().clear();
        assert_eq!(
            host.status(&ticket),
            Err(Failure::Transient(format!(
                "the library no longer reports {}",
                stick.inbox("One")
            )))
        );
        // and once it has the file, that is the track
        node.has(stick.content("One"), entity('e'));
        assert_eq!(host.status(&ticket), Ok(Conversion::Done(entity('e'))));
    }

    #[test]
    fn a_conversion_listed_done_as_another_track_is_not_applied_to_it() {
        let stick = TestStick::of(&["One"]);
        // the list says the path became `z` (a stale entry, another file's); the file itself
        // is the track `b`
        let node = TestNode::new(entity('z'));
        node.converts(&stick, "One", entity('b'));
        let inbox = TestInbox::default();

        let ran = run_on(&stick, &node, &inbox, &everything(), &no_match, &never);

        assert_eq!(ran.summary.counts.applied, 1);
        assert_eq!(node.written_to(), HashSet::from([entity('b')]));
    }

    #[test]
    fn a_read_that_fails_for_now_is_sent_again_and_one_refused_for_good_is_broken() {
        let stick = TestStick::of(&["One", "Two"]);
        let node = TestNode::new(entity('b'));
        node.converts(&stick, "One", entity('b'));
        let inbox = TestInbox::default();
        inbox.refuse.borrow_mut().insert(
            stick.inbox("One"),
            VecDeque::from([SendError::Failed(read_failure(
                ErrorKind::Other,
                "I/O error",
            ))]),
        );
        inbox.refuse.borrow_mut().insert(
            stick.inbox("Two"),
            VecDeque::from([SendError::Failed(read_failure(
                ErrorKind::PermissionDenied,
                "permission denied",
            ))]),
        );

        let ran = run_on(&stick, &node, &inbox, &everything(), &no_match, &never);

        assert_eq!(
            *inbox.deliveries.borrow(),
            [stick.inbox("One"), stick.inbox("One"), stick.inbox("Two")]
        );
        assert_eq!(ran.sleeps.first(), Some(&job::BACKOFF_START));
        assert_eq!(
            (ran.summary.counts.applied, ran.summary.counts.broken),
            (1, 1)
        );
        assert_eq!(
            ran.summary.broken,
            [(stick.track_ref("Two"), MissingReason::Unreadable)]
        );
    }

    #[test]
    fn an_ingest_the_library_refuses_is_broken_and_one_it_cannot_be_reached_for_is_tried_again() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        let inbox = TestInbox::default();
        let (fetch, deliver, discard) = inbox_ports(&inbox);
        let refuse = |_: &InboxPath| {
            Ok(IngestResult::Failure {
                message: "undecodable".into(),
            })
        };
        let host = host_on(
            &stick,
            &node,
            &no_match,
            Transport {
                fetch: &fetch,
                deliver: &deliver,
                discard: &discard,
                ingest: &refuse,
            },
        );
        let one = stick.track_ref("One");
        let Identified::Judged { bucket, .. } = host.fetch(&one, Keep::Copy).unwrap() else {
            panic!("a file the library lacks");
        };
        assert_eq!(
            host.send(&one, bucket.hashes().unwrap()),
            Err(SendError::Failed(Failure::Broken(MissingReason::Refused(
                "ingest".into()
            ))))
        );
    }

    #[test]
    fn a_stick_is_labelled_by_its_folder_made_a_name_or_stick() {
        assert_eq!(
            stick_label_of(Path::new("/run/media/me/MY STICK!")),
            "MY-STICK"
        );
        assert_eq!(stick_label_of(Path::new("/run/media/me/CDJ_RB")), "CDJ_RB");
        assert_eq!(stick_label_of(Path::new("/")), "stick");
        assert_eq!(stick_label_of(Path::new("/mnt/...")), "stick");
        assert_eq!(stick_label("CDJ RB HW1"), "CDJ-RB-HW1");
    }

    #[test]
    fn a_plan_from_the_cache_reads_no_file_and_knows_only_what_was_hashed_before() {
        let stick = TestStick::of(&["One", "Two"]);
        let node = TestNode::new(entity('b'));
        node.has(stick.content("One"), entity('a'));
        let StickAudio {
            files, unreadable, ..
        } = StickAudio::of(&stick.files, &stick.collection.tracks);
        assert!(unreadable.is_empty(), "{unreadable:?}");
        let mut cache = HashCache::load(None, KeyScheme::path());
        let one = files
            .iter()
            .find(|f| f.name == stick.track("One").audio_path)
            .unwrap();
        cache.put(one, &hash_file(one).unwrap());

        let planned = plan_from_cache(&files, &cache, |batch| {
            node.library.backend.known_files(batch)
        })
        .unwrap();

        let outcomes = outcomes_of(&planned);
        assert_eq!(outcomes.len(), 1, "only the cached file has an outcome");
        assert!(matches!(
            outcomes.get(&stick.track("One").audio_path),
            Some(Outcome::Have { entity: e, .. }) if *e == entity('a')
        ));
        assert!(matches!(
            buckets_of(&planned).get(&stick.track("One").audio_path),
            Some(Bucket::SameFile { .. })
        ));
    }

    /// Read and send the track `title`: its ticket.
    fn handed(host: &StickHost<'_>, stick: &TestStick, title: &str) -> Ticket {
        let track = stick.track_ref(title);
        let Identified::Judged { bucket, .. } = host.fetch(&track, Keep::Copy).unwrap() else {
            panic!("a file the library lacks");
        };
        host.send(&track, bucket.hashes().unwrap()).unwrap()
    }

    #[test]
    fn a_file_found_nowhere_look_after_look_is_given_up_as_lost() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        let inbox = TestInbox::default();
        let (fetch, deliver, discard) = inbox_ports(&inbox);
        let ingest = ingest_on(&node);
        let host = host_on(
            &stick,
            &node,
            &no_match,
            Transport {
                fetch: &fetch,
                deliver: &deliver,
                discard: &discard,
                ingest: &ingest,
            },
        );
        let ticket = handed(&host, &stick, "One");
        node.conversions.lock().unwrap().clear();
        for _ in 1..LOST_POLLS {
            assert!(matches!(host.status(&ticket), Err(Failure::Transient(_))));
        }
        assert_eq!(
            host.status(&ticket),
            Err(Failure::Broken(MissingReason::Refused("lost".into())))
        );
    }

    #[test]
    fn a_library_that_answers_with_a_refusal_is_broken_not_tried_again() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        let inbox = TestInbox::default();
        let (fetch, deliver, discard) = inbox_ports(&inbox);
        let ingest = ingest_on(&node);
        let host = host_on(
            &stick,
            &node,
            &no_match,
            Transport {
                fetch: &fetch,
                deliver: &deliver,
                discard: &discard,
                ingest: &ingest,
            },
        );
        let ticket = handed(&host, &stick, "One");
        // the library is there, and refuses
        node.library.answer(|request| match request {
            library_ipc_client::LibraryRequest::GetStatus => {
                Some(library_ipc_client::LibraryResponse::Error(
                    library_ipc_client::ProtocolError::Internal {
                        message: "no".into(),
                    },
                ))
            }
            _ => None,
        });
        assert_eq!(
            host.status(&ticket),
            Err(Failure::Broken(MissingReason::Refused("status".into())))
        );
    }

    #[test]
    fn a_file_the_plan_cannot_find_is_broken_in_the_plan_as_in_the_job() {
        let stick = TestStick::of(&["One", "Two"]);
        let two = stick.track("Two").audio_path.clone();
        std::fs::remove_file(stick.root().join(two.trim_start_matches('/'))).unwrap();

        let audio = StickAudio::of(&stick.files, &stick.collection.tracks);

        assert_eq!(audio.files.len(), 1);
        assert_eq!(audio.stat(&two), Stat::Absent);
        assert_eq!(audio.unreadable_outcome(&two), None);
        assert_eq!(
            audio.broken_buckets(),
            HashMap::from([(two, Bucket::Broken(MissingReason::Absent))])
        );
    }

    #[test]
    fn hashes_that_cannot_be_kept_are_said_to_the_host_and_the_run_goes_on() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        let inbox = TestInbox::default();
        let (fetch, deliver, discard) = inbox_ports(&inbox);
        let ingest = ingest_on(&node);
        let said = RefCell::new(Vec::new());
        let warn = |line: &str| said.borrow_mut().push(line.to_string());
        // a cache file where no file can be: its folder is a link to a folder that is not
        // there, so there is no cache to read and no folder can be made for it
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("cache");
        std::os::unix::fs::symlink(dir.path().join("gone"), &folder).unwrap();
        let cache = HashCache::load(Some(folder.join("hash-cache.json")), KeyScheme::path());
        let host = StickHost::new(
            &node.library.backend,
            &stick.files,
            &stick.collection,
            LABEL,
            &no_match,
            Transport {
                fetch: &fetch,
                deliver: &deliver,
                discard: &discard,
                ingest: &ingest,
            },
            &warn,
            cache,
        );
        handed(&host, &stick, "One");
        assert_eq!(said.borrow().len(), 1, "{:?}", said.borrow());
        assert!(said.borrow()[0].starts_with("Could not keep the hashes"));
    }

    // ---- the three tiers (amendment 2026-12-15) ------------------------------------------

    fn definitive(c: char) -> impl Fn(&RekordboxTrack) -> Result<MatchResult, String> {
        move |_: &RekordboxTrack| {
            Ok(MatchResult::Definitive(
                entity(c),
                MatchConfidence::ArtistTitleDuration,
            ))
        }
    }

    fn pdb(stick: &TestStick, title: &str) -> String {
        stick.track(title).audio_path.clone()
    }

    #[test]
    fn a_file_the_hash_cache_knows_is_never_read() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        node.has(stick.content("One"), entity('a'));
        let inbox = TestInbox::staging();
        let mut cache = HashCache::load(None, KeyScheme::path());
        let file = scanned(&stick.files, &pdb(&stick, "One")).unwrap();
        cache.put(&file, &hash_file(&file).unwrap());

        let ran = run_cached(
            &stick,
            &node,
            &inbox,
            &everything(),
            &no_match,
            &never,
            cache,
        );

        assert!(inbox.fetches.borrow().is_empty());
        assert_eq!(node.written_to(), HashSet::from([entity('a')]));
        assert_eq!(
            (ran.summary.counts.from_cache, ran.summary.counts.to_read),
            (1, 0)
        );
    }

    #[test]
    fn a_probable_file_is_not_read_and_its_facts_go_to_the_library_track() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        node.weighs_as(&stick, "One", entity('d'));
        let inbox = TestInbox::staging();

        let ran = run_on(
            &stick,
            &node,
            &inbox,
            &everything(),
            &definitive('d'),
            &never,
        );

        assert!(inbox.fetches.borrow().is_empty(), "nothing is read");
        assert!(inbox.deliveries.borrow().is_empty(), "nothing is copied");
        assert_eq!(node.written_to(), HashSet::from([entity('d')]));
        assert_eq!(
            (ran.summary.counts.probable, ran.summary.counts.applied),
            (1, 1)
        );
    }

    #[test]
    fn a_24_bit_copy_with_artwork_of_a_16_bit_track_is_not_read_and_its_facts_go_to_the_track() {
        let mut stick = TestStick::of(&["One"]);
        // rekordbox's conversion: deeper samples, and 3 MB of artwork around them
        let converted = audio_fixtures::testkit::AiffBuilder::new()
            .frames(4_410)
            .bits(24)
            .id3(vec![0; 3_000_000])
            .build();
        stick.replace_audio("One", "aiff", &converted);
        let node = TestNode::new(entity('b'));
        node.track_of_length(entity('d'), 100);
        let inbox = TestInbox::staging();

        let ran = run_on(
            &stick,
            &node,
            &inbox,
            &everything(),
            &definitive('d'),
            &never,
        );

        assert!(inbox.fetches.borrow().is_empty(), "nothing is read");
        assert_eq!(node.written_to(), HashSet::from([entity('d')]));
        assert_eq!(
            (ran.summary.counts.probable, ran.summary.counts.applied),
            (1, 1)
        );
    }

    /// What the probable tier says of the file of "One": the track it probably is, or its miss.
    /// `file` may change the file as a stat found it.
    fn probable_or_why(
        stick: &TestStick,
        node: &TestNode,
        by_metadata: &ByMetadata<'_>,
        file: impl FnOnce(ScanFile) -> ScanFile,
    ) -> Result<ContentHash, Miss> {
        let inbox = TestInbox::default();
        let (fetch, deliver, discard) = inbox_ports(&inbox);
        let ingest = ingest_on(node);
        let host = host_on(
            stick,
            node,
            by_metadata,
            Transport {
                fetch: &fetch,
                deliver: &deliver,
                discard: &discard,
                ingest: &ingest,
            },
        );
        let track = stick.track("One");
        let file = file(scanned(&stick.files, &track.audio_path).unwrap());
        host.probable_or_why(track, &file).unwrap()
    }

    fn found_by_metadata(
        found: MatchResult,
    ) -> impl Fn(&RekordboxTrack) -> Result<MatchResult, String> {
        move |_: &RekordboxTrack| Ok(found.clone())
    }

    #[test]
    fn a_file_is_probable_when_the_metadata_names_a_track_and_the_audio_fits() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        node.weighs_as(&stick, "One", entity('d'));
        let said = probable_or_why(&stick, &node, &definitive('d'), |file| file);
        assert_eq!(said, Ok(entity('d')));
    }

    #[test]
    fn every_way_a_file_is_not_probable_is_said_as_its_own_miss() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        node.weighs_as(&stick, "One", entity('d'));
        let why =
            |by_metadata: &ByMetadata<'_>| probable_or_why(&stick, &node, by_metadata, |file| file);
        let not_definitive = |found| Err(Miss::NotDefinitive(found));
        assert_eq!(why(&no_match), not_definitive(Found::Nothing));
        let weak = MatchResult::Weak {
            hash: entity('d'),
            library_secs: 90,
        };
        assert_eq!(why(&found_by_metadata(weak)), not_definitive(Found::Weak));
        let ambiguous = MatchResult::Ambiguous(
            vec![entity('d'), entity('e')],
            AmbiguityReason::WithinTolerance,
        );
        assert_eq!(
            why(&found_by_metadata(ambiguous)),
            not_definitive(Found::Ambiguous)
        );
        let title_only = MatchResult::Definitive(entity('d'), MatchConfidence::ArtistTitleOnly);
        assert_eq!(
            why(&found_by_metadata(title_only)),
            Err(Miss::ArtistTitleOnly)
        );
    }

    #[test]
    fn a_track_without_facts_an_odd_format_an_unopenable_file_and_no_track_are_misses() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        // the library knows the track and none of its audio
        assert_eq!(
            probable_or_why(&stick, &node, &definitive('d'), |file| file),
            Err(Miss::LibraryCannotSay(LibraryFact::Channels))
        );
        node.weighs_as(&stick, "One", entity('d'));
        let odd_name = |file: ScanFile| ScanFile {
            path: file.path.with_extension("xyz"),
            ..file
        };
        assert_eq!(
            probable_or_why(&stick, &node, &definitive('d'), odd_name),
            Err(Miss::UnknownFormat)
        );
        let gone = |file: ScanFile| ScanFile {
            path: file.path.with_file_name("gone.aiff"),
            ..file
        };
        assert_eq!(
            probable_or_why(&stick, &node, &definitive('d'), gone),
            Err(Miss::Unopenable(ErrorKind::NotFound))
        );
        // the library will not give the track
        node.library.answer(|request| match request {
            LibraryRequest::GetTrack { .. } => Some(library_ipc_client::LibraryResponse::Error(
                library_ipc_client::ProtocolError::Internal {
                    message: "no".into(),
                },
            )),
            _ => None,
        });
        let said = probable_or_why(&stick, &node, &definitive('d'), |file| file);
        assert!(matches!(said, Err(Miss::LibraryUnavailable(_))), "{said:?}");
    }

    #[test]
    fn an_aiff_whose_header_cannot_be_read_is_a_miss() {
        let mut stick = TestStick::of(&["One"]);
        stick.replace_audio("One", "aiff", &[7; 200]);
        let node = TestNode::new(entity('b'));
        node.track_of_length(entity('d'), 100);
        assert_eq!(
            probable_or_why(&stick, &node, &definitive('d'), |file| file),
            Err(Miss::HeaderUnreadable)
        );
    }

    #[test]
    fn asking_twice_about_one_file_asks_the_library_once() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        node.weighs_as(&stick, "One", entity('d'));
        let inbox = TestInbox::default();
        let (fetch, deliver, discard) = inbox_ports(&inbox);
        let ingest = ingest_on(&node);
        let by_metadata = definitive('d');
        let host = host_on(
            &stick,
            &node,
            &by_metadata,
            Transport {
                fetch: &fetch,
                deliver: &deliver,
                discard: &discard,
                ingest: &ingest,
            },
        );
        let track = stick.track_ref("One");
        let first = host.identify(&track).unwrap();
        assert_eq!(host.identify(&track).unwrap(), first);
        let requests = node.library.requests();
        let asked = requests
            .iter()
            .filter(|request| matches!(request, LibraryRequest::GetTrack { .. }))
            .count();
        assert_eq!(asked, 1);
    }

    #[test]
    fn an_aiff_of_another_length_than_the_library_track_is_read_and_its_copy_let_go() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        // the library's track is six minutes long: the stick's file is a tenth of a second
        node.track_of_length(entity('d'), 360_000);
        let inbox = TestInbox::staging();

        let ran = run_on(
            &stick,
            &node,
            &inbox,
            &everything(),
            &definitive('d'),
            &never,
        );

        assert_eq!(*inbox.fetches.borrow(), [pdb(&stick, "One")]);
        // new by every hash, the metadata decides: the same track, so its copy is let go
        assert_eq!(*inbox.discarded.borrow(), [pdb(&stick, "One")]);
        assert!(inbox.deliveries.borrow().is_empty());
        assert!(node.ingested().is_empty());
        assert_eq!(node.written_to(), HashSet::from([entity('d')]));
        let c = ran.summary.counts;
        assert_eq!((c.probable, c.to_read, c.kept, c.discarded), (0, 1, 0, 1));
    }

    #[test]
    fn an_ambiguous_metadata_match_is_read_not_skipped() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        node.weighs_as(&stick, "One", entity('d'));
        let inbox = TestInbox::staging();
        let ambiguous = |_: &RekordboxTrack| {
            Ok(MatchResult::Ambiguous(
                vec![entity('d'), entity('e')],
                AmbiguityReason::WithinTolerance,
            ))
        };

        let ran = run_on(&stick, &node, &inbox, &everything(), &ambiguous, &never);

        assert_eq!(*inbox.fetches.borrow(), [pdb(&stick, "One")]);
        assert_eq!(*inbox.discarded.borrow(), [pdb(&stick, "One")]);
        assert_eq!(ran.summary.counts.left_out.ambiguous, 1);
    }

    #[test]
    fn a_copy_whose_audio_the_library_has_is_let_go_and_never_ingested() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        node.has(stick.content("One"), entity('a'));
        let inbox = TestInbox::staging();

        let ran = run_on(&stick, &node, &inbox, &everything(), &no_match, &never);

        assert_eq!(*inbox.fetches.borrow(), [pdb(&stick, "One")]);
        assert_eq!(*inbox.discarded.borrow(), [pdb(&stick, "One")]);
        assert!(inbox.deliveries.borrow().is_empty());
        assert!(node.ingested().is_empty());
        assert_eq!(node.written_to(), HashSet::from([entity('a')]));
        assert_eq!(ran.summary.counts.discarded, 1);
    }

    #[test]
    fn a_copy_the_library_lacks_is_kept_put_in_place_and_ingested_without_a_second_read() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        node.converts(&stick, "One", entity('b'));
        let inbox = TestInbox::staging();

        let ran = run_on(&stick, &node, &inbox, &everything(), &no_match, &never);

        assert_eq!(*inbox.fetches.borrow(), [pdb(&stick, "One")]);
        assert_eq!(*inbox.placed.borrow(), [pdb(&stick, "One")]);
        assert!(inbox.discarded.borrow().is_empty());
        assert_eq!(node.ingested(), [stick.inbox("One")]);
        assert_eq!(node.written_to(), HashSet::from([entity('b')]));
        assert_eq!(ran.summary.counts.kept, 1);
    }

    #[test]
    fn checking_the_probable_tracks_too_reads_them() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        node.weighs_as(&stick, "One", entity('d'));
        node.has(stick.content("One"), entity('d'));
        let inbox = TestInbox::staging();
        let selection = Selection {
            verify_probable: true,
            ..everything()
        };

        let ran = run_on(&stick, &node, &inbox, &selection, &definitive('d'), &never);

        assert_eq!(*inbox.fetches.borrow(), [pdb(&stick, "One")]);
        assert_eq!(*inbox.discarded.borrow(), [pdb(&stick, "One")]);
        assert_eq!(node.written_to(), HashSet::from([entity('d')]));
        assert_eq!(ran.summary.counts.probable, 0);
    }

    #[test]
    fn what_a_run_read_is_kept_and_the_next_run_reads_nothing_again_even_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hashes.json");
        let stick = TestStick::of(&["One", "Two"]);
        let node = TestNode::new(entity('b'));
        node.has(stick.content("One"), entity('a'));
        node.has(stick.content("Two"), entity('c'));
        let first = TestInbox::staging();
        // cancelled after the first read
        let after_one = || !first.fetches.borrow().is_empty();
        let ran = run_cached(
            &stick,
            &node,
            &first,
            &everything(),
            &no_match,
            &after_one,
            HashCache::load(Some(file.clone()), KeyScheme::path()),
        );
        assert!(ran.summary.cancelled);
        assert_eq!(first.fetches.borrow().len(), 1);

        let second = TestInbox::staging();
        let ran = run_cached(
            &stick,
            &node,
            &second,
            &everything(),
            &no_match,
            &never,
            HashCache::load(Some(file), KeyScheme::path()),
        );
        assert_eq!(
            second.fetches.borrow().len(),
            1,
            "only the file the first run did not read: {:?}",
            second.fetches.borrow()
        );
        assert_eq!(ran.summary.counts.from_cache, 1);
    }

    #[test]
    fn a_cancelled_run_lets_go_of_every_copy_it_kept_and_did_not_send() {
        let stick = TestStick::of(&["One", "Two"]);
        let node = TestNode::new(entity('b'));
        let inbox = TestInbox::staging();
        let after_one = || !inbox.fetches.borrow().is_empty();

        let ran = run_on(&stick, &node, &inbox, &everything(), &no_match, &after_one);

        assert!(ran.summary.cancelled);
        assert_eq!(*inbox.fetches.borrow(), [pdb(&stick, "One")]);
        assert!(inbox.deliveries.borrow().is_empty());
        assert_eq!(*inbox.discarded.borrow(), [pdb(&stick, "One")]);
    }

    #[test]
    fn a_file_read_that_is_not_its_own_hash_is_read_again_and_broken_after_three() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        let inbox = TestInbox::staging();
        inbox.refuse_fetch.borrow_mut().insert(
            pdb(&stick, "One"),
            (0..3).map(|_| SendError::Mismatch).collect(),
        );

        let ran = run_on(&stick, &node, &inbox, &everything(), &no_match, &never);

        assert_eq!(inbox.fetches.borrow().len(), 3);
        assert_eq!(
            ran.summary.broken,
            [(stick.track_ref("One"), MissingReason::HashMismatch)]
        );
    }

    #[test]
    fn a_copy_that_could_not_be_put_in_place_is_let_go_and_the_retry_reads_the_stick() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        node.converts(&stick, "One", entity('b'));
        let inbox = TestInbox::staging();
        inbox.refuse.borrow_mut().insert(
            stick.inbox("One"),
            VecDeque::from([SendError::Failed(Failure::Transient("EIO".into()))]),
        );

        let ran = run_on(&stick, &node, &inbox, &everything(), &no_match, &never);

        assert_eq!(*inbox.with_copy.borrow(), [true, false]);
        assert_eq!(*inbox.discarded.borrow(), [pdb(&stick, "One")]);
        assert_eq!(node.ingested(), [stick.inbox("One")]);
        assert_eq!(ran.summary.counts.applied, 1);
    }

    #[test]
    fn an_artist_and_title_match_alone_is_never_probable() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        node.weighs_as(&stick, "One", entity('d'));
        let inbox = TestInbox::staging();
        let title_only = |_: &RekordboxTrack| {
            Ok(MatchResult::Definitive(
                entity('d'),
                MatchConfidence::ArtistTitleOnly,
            ))
        };

        let ran = run_on(&stick, &node, &inbox, &everything(), &title_only, &never);

        assert_eq!(*inbox.fetches.borrow(), [pdb(&stick, "One")]);
        assert_eq!(ran.summary.counts.probable, 0);
    }

    #[test]
    fn without_the_audio_kind_a_file_is_read_for_its_hashes_and_no_copy_is_made() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        let inbox = TestInbox::staging();
        let mut selection = everything();
        selection.edit_import_kinds(|kinds| kinds.audio = false);

        let ran = run_on(&stick, &node, &inbox, &selection, &no_match, &never);

        // read for its hashes, and no copy made: nothing would send it
        assert_eq!(*inbox.fetches.borrow(), [pdb(&stick, "One")]);
        assert!(inbox.discarded.borrow().is_empty());
        assert!(inbox.deliveries.borrow().is_empty());
        assert_eq!(ran.summary.counts.left_out.audio_off, 1);
    }

    /// A host over `stick` and `node` whose hash cache is `file`, and what it said.
    fn host_with_cache<'a>(
        stick: &'a TestStick,
        node: &'a TestNode,
        transport: Transport<'a>,
        warn: &'a Warn<'a>,
        file: &std::path::Path,
    ) -> StickHost<'a> {
        StickHost::new(
            &node.library.backend,
            &stick.files,
            &stick.collection,
            LABEL,
            &no_match,
            transport,
            warn,
            HashCache::load(Some(file.to_path_buf()), KeyScheme::path()),
        )
    }

    #[test]
    fn a_damaged_hash_cache_is_said_once_kept_aside_and_a_new_one_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hashes.json");
        std::fs::write(&file, b"not json").unwrap();
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        node.has(stick.content("One"), entity('a'));
        let inbox = TestInbox::staging();
        let (fetch, deliver, discard) = inbox_ports(&inbox);
        let ingest = ingest_on(&node);
        let said = RefCell::new(Vec::new());
        let warn = |line: &str| said.borrow_mut().push(line.to_string());
        let transport = Transport {
            fetch: &fetch,
            deliver: &deliver,
            discard: &discard,
            ingest: &ingest,
        };
        let host = host_with_cache(&stick, &node, transport, &warn, &file);
        host.fetch(&stick.track_ref("One"), Keep::Copy).unwrap();
        host.keep_hashes();

        let said = said.borrow();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("hashes.json.damaged"), "{said:?}");
        assert_eq!(
            std::fs::read(dir.path().join("hashes.json.damaged")).unwrap(),
            b"not json"
        );
        let kept = HashCache::load(Some(file), KeyScheme::path());
        assert_eq!(kept.problem(), None);
        let one = scanned(&stick.files, &pdb(&stick, "One")).unwrap();
        assert!(kept.get(&one).is_some(), "the new cache was kept");
    }

    #[test]
    fn a_newer_versions_hash_cache_is_said_once_and_never_saved_over() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("hashes.json");
        let newer = br#"{"version":99,"entries":{}}"#;
        std::fs::write(&file, newer).unwrap();
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        node.has(stick.content("One"), entity('a'));
        let inbox = TestInbox::staging();
        let (fetch, deliver, discard) = inbox_ports(&inbox);
        let ingest = ingest_on(&node);
        let said = RefCell::new(Vec::new());
        let warn = |line: &str| said.borrow_mut().push(line.to_string());
        let transport = Transport {
            fetch: &fetch,
            deliver: &deliver,
            discard: &discard,
            ingest: &ingest,
        };
        let host = host_with_cache(&stick, &node, transport, &warn, &file);
        host.fetch(&stick.track_ref("One"), Keep::Copy).unwrap();
        host.keep_hashes();
        host.keep_hashes();

        let said = said.borrow();
        assert_eq!(said.len(), 1, "one word for one cause: {said:?}");
        assert!(said[0].contains("version 99"), "{said:?}");
        assert_eq!(std::fs::read(&file).unwrap(), newer);
    }
}
