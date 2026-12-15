//! The host side of a stick import that the CLI (`mdma rekordbox import <stick>`) and the node
//! (`mdma-usb`, a stick plugged into it) share (ADR-057): reading the stick's audio files for a
//! plan, identifying one file for the per-track [`job`](crate::job) (stat, hash through the
//! host's hash cache, the library's conversions and `KnownFiles`, the metadata ladder, the one
//! classifier), naming it in the inbox, handing it over, following its conversion, applying a
//! library track's facts and writing a playlist.
//!
//! What differs between the hosts is passed in:
//!
//! - the **transport** ([`Transport`]): how a stick file gets into the node's inbox (the CLI: an
//!   HTTP PUT; the node: a local copy from the read-only mount) and how it is ingested (each host
//!   ingests as its own writer);
//! - the **library connection** (a [`LibraryBackend`]: the gateway or the local IPC socket);
//! - the **hash cache** (the CLI: the OS cache, keyed by path; the node: its own, keyed by the
//!   drive's file system);
//! - the **metadata ladder** ([`ByMetadata`]: a search of the node's library).
//!
//! The stick is only ever read through `stick-files` (read-only, confined to the stick).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use library_ipc_client::{
    ClientError, ContentHash, ConversionState, FileIdentity, FileMatch, InboxConversion, InboxPath,
    IngestResult, TrackInfo,
};
use library_scan::{
    ask_known, hash_all, hash_file_cancellable, plan, scan_single_file, FileHash, HashCache,
    HashFailure, Hashed, Hashes, Outcome, Planned, ScanFile,
};
use library_search::TrackQuery;
use mdma_client::LibraryBackend;
use pioneer_import::{StickCollection, StickTrack};
use playlist_import::{write_playlist_lines, LibraryTrackLookup, SanitizedPlaylistName};
use rekordbox_import_report::{Kinds, MissingReason, TrackRef};
use rekordbox_xml::RekordboxTrack;
use stick_files::StickFiles;
use track_formatter::short_hash;
use track_matcher::MatchResult;

use crate::energy::{Bases, EnergyReport, EnergySync};
use crate::job::{
    self, Conversion, Event, Failure, Identified, Job, PlaylistWrite, Ports, SendError, Summary,
    Ticket, TicketId,
};
use crate::ladder::{classify, Bucket, L0Facts, Stat};
use crate::stick::{states_of, stick_path};
use crate::{apply_entity, playlist_lines, with_metadata_matcher, ImportInput, Origin};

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

/// Puts a stick file into the node's inbox, as close to the path asked for as it can (a name
/// taken by another file gives way), checked against the file's content hash: where it is now.
/// `Mismatch` when the bytes read are not that content.
pub type Deliver<'a> =
    dyn Fn(&ScanFile, &ContentHash, &InboxPath) -> Result<InboxPath, SendError> + 'a;

/// Has the library ingest a file of its inbox, as the host's own writer.
pub type Ingest<'a> = dyn Fn(&InboxPath) -> Result<IngestResult, ClientError> + 'a;

/// How a host hands a stick file to the library.
#[derive(Clone, Copy)]
pub struct Transport<'a> {
    pub deliver: &'a Deliver<'a>,
    pub ingest: &'a Ingest<'a>,
}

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
    /// A hashing in progress stops at it.
    cancel: &'a AtomicBool,
    cache: RefCell<HashCache>,
    /// Whether the hashes were kept since the last was added.
    cache_saved: Cell<bool>,
    /// What identify found of each stick file, by its pdb path: a file several tracks name is
    /// identified once and they share its bucket (a twin, as `stick::states_of` gives it).
    found: RefCell<HashMap<String, Identified>>,
    /// The library's conversions as identify saw them: asked once, before anything is sent.
    conversions: RefCell<Option<Vec<InboxConversion>>>,
    handed: RefCell<HashMap<TicketId, Handed>>,
    /// How many looks in a row found a handed-over file nowhere (see [`LOST_POLLS`]).
    unseen: RefCell<HashMap<TicketId, u32>>,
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
    /// keeping hashes in `cache`; what it goes on without is said to `warn`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        library: &'a LibraryBackend,
        stick: &'a StickFiles,
        collection: &'a StickCollection,
        label: &str,
        by_metadata: &'a ByMetadata<'a>,
        transport: Transport<'a>,
        warn: &'a Warn<'a>,
        cancel: &'a AtomicBool,
        cache: HashCache,
    ) -> Self {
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
            cancel,
            cache: RefCell::new(cache),
            cache_saved: Cell::new(true),
            found: RefCell::default(),
            conversions: RefCell::default(),
            handed: RefCell::default(),
            unseen: RefCell::default(),
        }
    }

    /// Keep the hashes for the next run, once for what was hashed since the last time (a
    /// failure to is logged, never an error). The job identifies every track before it sends
    /// any, so the first send keeps them: a run cut short while sending does not hash again.
    pub fn save_cache(&self) -> std::io::Result<()> {
        if self.cache_saved.replace(true) {
            return Ok(());
        }
        self.cache.borrow_mut().save()
    }

    /// [`Self::save_cache`], and a failure said to the host's `warn` and gone on from: the
    /// hashes are a saving, not a need.
    fn keep_hashes(&self) {
        if let Err(e) = self.save_cache() {
            (self.warn)(&format!("Could not keep the hashes for next time: {e}"));
        }
    }

    fn stick_track(&self, track: &TrackRef) -> Result<&'a StickTrack, MissingReason> {
        self.tracks
            .get(&track.rekordbox_id)
            .copied()
            .ok_or(MissingReason::Absent)
    }

    /// The identify port: what the library holds of the track's file, as its bucket, or the
    /// file still converting from an earlier run.
    pub fn identify(&self, track: &TrackRef) -> Result<Identified, Failure> {
        let stick_track = self.stick_track(track).map_err(Failure::Broken)?;
        let pdb = &stick_track.audio_path;
        if let Some(found) = self.found.borrow().get(pdb) {
            return Ok(found.clone());
        }
        let found = self.identify_file(stick_track)?;
        self.found.borrow_mut().insert(pdb.clone(), found.clone());
        Ok(found)
    }

    fn identify_file(&self, stick_track: &StickTrack) -> Result<Identified, Failure> {
        let pdb = &stick_track.audio_path;
        let judged = |stat: Stat, outcome: Option<&Outcome>, meta: Option<MatchResult>| {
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
        };
        if !stick_path(pdb).is_some_and(|path| self.stick.exists(&path)) {
            return judged(Stat::Absent, None, None);
        }
        let file = scanned(self.stick, pdb).map_err(|(kind, said)| read_failure(kind, &said))?;
        let stat = Stat::of(Some(file.size));
        if stat == Stat::Empty {
            return judged(stat, None, None);
        }
        let hashed = hash_all(
            vec![file.clone()],
            &mut self.cache.borrow_mut(),
            1,
            self.cancel,
            // opened as the scan saw it, never through a link
            &|file: &ScanFile| hash_file_cancellable(file, self.cancel),
            |_| {},
        )
        .map_err(|_| Failure::Broken(MissingReason::Unreadable))?;
        let hashes = match &hashed.results[0] {
            FileHash::Hashed(hashes) => {
                self.cache_saved.set(false);
                Some(hashes.clone())
            }
            // a hiccup of the stick is tried again; a file that cannot be read is broken (the
            // plan says so: `Outcome::Unreadable`)
            FileHash::Failed(failure) if !unreadable_for_good(failure.kind) => {
                return Err(Failure::Transient(failure.reason.clone()));
            }
            FileHash::Failed(_) => None,
            // cancelled: the job sees the cancel before it tries again
            FileHash::Cancelled => return Err(Failure::Transient("cancelled".to_string())),
        };
        if let Some(hashes) = &hashes {
            if let Some(in_flight) = self.in_flight(pdb, &file, hashes)? {
                return Ok(in_flight);
            }
        }
        let refused = || MissingReason::Refused("known files".to_string());
        let identities = hashed.identities();
        let matches = if identities.is_empty() {
            Vec::new()
        } else {
            self.library
                .known_files(&identities)
                .map_err(|e| library_failure(&e, refused()))?
        };
        let planned = plan(hashed, matches).map_err(|_| Failure::Broken(refused()))?;
        let outcome = &planned[0].outcome;
        // L3: the metadata ladder decides a file new by every hash
        let meta = match outcome {
            Outcome::New { .. } => {
                Some((self.by_metadata)(&stick_track.track).map_err(Failure::Transient)?)
            }
            _ => None,
        };
        judged(stat, Some(outcome), meta)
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
    /// the plan's content hash) and ingest it.
    pub fn send(&self, track: &TrackRef, hashes: &Hashes) -> Result<Ticket, SendError> {
        // what was hashed is kept before anything is sent
        self.keep_hashes();
        let broken = |reason| SendError::Failed(Failure::Broken(reason));
        let stick_track = self.stick_track(track).map_err(broken)?;
        let pdb = &stick_track.audio_path;
        let file = scanned(self.stick, pdb)
            .map_err(|(kind, said)| SendError::Failed(read_failure(kind, &said)))?;
        let wanted = inbox_path(&self.label, &hashes.content, pdb).map_err(broken)?;
        let at = (self.transport.deliver)(&file, &hashes.content, &wanted)?;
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
    /// The kinds the run applies (the selection's).
    pub kinds: Kinds,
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
        kinds,
        origin,
        writer_version,
        cancelled,
        sleep,
        progress,
    } = with;
    let mut energy = EnergySync::new(Bases::unrecorded(), false);
    let mut identify = |track: &TrackRef| host.identify(track);
    let mut send = |track: &TrackRef, hashes: &Hashes| host.send(track, hashes);
    let mut status = |ticket: &Ticket| host.status(ticket);
    let mut write = |write: &PlaylistWrite<'_>| host.write_playlist(write, &origin);
    let mut apply = |entity: &ContentHash, settled: &[&TrackRef], fresh: &[&TrackRef]| {
        Ok(apply_entity(
            host.library,
            ImportInput::stick(writer_version),
            false,
            kinds,
            kinds.energy.then_some(&mut energy),
            entity,
            &host.rekordbox_tracks(settled),
            &host.rekordbox_tracks(fresh),
        ))
    };
    let summary = job::run(
        job,
        Ports {
            identify: &mut identify,
            send: &mut send,
            status: &mut status,
            apply: &mut apply,
            write_playlist: &mut write,
            cancelled,
            sleep,
            progress,
        },
    );
    host.keep_hashes();
    let energy = kinds.energy.then(|| energy.finish().0);
    (summary, energy)
}

/// The ports of a real run against a stick built by `pioneer_export` in a temp folder, a library
/// in memory (which keeps the facts it is sent) and a fake inbox.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::Summary;
    use crate::test_support::stick_rig::{TestInbox, TestNode, TestStick, LABEL};
    use library_scan::{hash_file, KeyScheme};
    use pretty_assertions::assert_eq;
    use rekordbox_import_report::{Orphaned, PlaylistSelection, Selection};
    use std::cell::Cell;
    use std::collections::VecDeque;
    use track_matcher::{MatchConfidence, NoMatchReason};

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
            kinds: Kinds {
                audio: true,
                ..Kinds::default()
            },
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

    fn quiet(_: &str) {}

    fn host_on<'a>(
        stick: &'a TestStick,
        node: &'a TestNode,
        by_metadata: &'a ByMetadata<'a>,
        transport: Transport<'a>,
        cancel: &'a AtomicBool,
    ) -> StickHost<'a> {
        StickHost::new(
            &node.library.backend,
            &stick.files,
            &stick.collection,
            LABEL,
            by_metadata,
            transport,
            &quiet,
            cancel,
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
        let deliver = |file: &ScanFile, content: &ContentHash, path: &InboxPath| {
            inbox.deliver(file, content, path)
        };
        let ingest = ingest_on(node);
        let cancel = AtomicBool::new(false);
        let host = host_on(
            stick,
            node,
            by_metadata,
            Transport {
                deliver: &deliver,
                ingest: &ingest,
            },
            &cancel,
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
                kinds: selection.kinds,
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
        selection.kinds.audio = false;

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
        let deliver = |file: &ScanFile, content: &ContentHash, path: &InboxPath| {
            inbox.deliver(file, content, path)
        };
        let ingest = ingest_on(&node);
        let cancel = AtomicBool::new(false);
        let host = host_on(
            &stick,
            &node,
            &no_match,
            Transport {
                deliver: &deliver,
                ingest: &ingest,
            },
            &cancel,
        );
        let one = stick.track_ref("One");
        let Identified::Judged { bucket, .. } = host.identify(&one).unwrap() else {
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
        let deliver = |file: &ScanFile, content: &ContentHash, path: &InboxPath| {
            inbox.deliver(file, content, path)
        };
        let refuse = |_: &InboxPath| {
            Ok(IngestResult::Failure {
                message: "undecodable".into(),
            })
        };
        let cancel = AtomicBool::new(false);
        let host = host_on(
            &stick,
            &node,
            &no_match,
            Transport {
                deliver: &deliver,
                ingest: &refuse,
            },
            &cancel,
        );
        let one = stick.track_ref("One");
        let Identified::Judged { bucket, .. } = host.identify(&one).unwrap() else {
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

    /// Identify and send the track `title`: its ticket.
    fn handed(host: &StickHost<'_>, stick: &TestStick, title: &str) -> Ticket {
        let track = stick.track_ref(title);
        let Identified::Judged { bucket, .. } = host.identify(&track).unwrap() else {
            panic!("a file the library lacks");
        };
        host.send(&track, bucket.hashes().unwrap()).unwrap()
    }

    #[test]
    fn a_file_found_nowhere_look_after_look_is_given_up_as_lost() {
        let stick = TestStick::of(&["One"]);
        let node = TestNode::new(entity('b'));
        let inbox = TestInbox::default();
        let deliver = |file: &ScanFile, content: &ContentHash, path: &InboxPath| {
            inbox.deliver(file, content, path)
        };
        let ingest = ingest_on(&node);
        let cancel = AtomicBool::new(false);
        let host = host_on(
            &stick,
            &node,
            &no_match,
            Transport {
                deliver: &deliver,
                ingest: &ingest,
            },
            &cancel,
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
        let deliver = |file: &ScanFile, content: &ContentHash, path: &InboxPath| {
            inbox.deliver(file, content, path)
        };
        let ingest = ingest_on(&node);
        let cancel = AtomicBool::new(false);
        let host = host_on(
            &stick,
            &node,
            &no_match,
            Transport {
                deliver: &deliver,
                ingest: &ingest,
            },
            &cancel,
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
        let deliver = |file: &ScanFile, content: &ContentHash, path: &InboxPath| {
            inbox.deliver(file, content, path)
        };
        let ingest = ingest_on(&node);
        let cancel = AtomicBool::new(false);
        let said = RefCell::new(Vec::new());
        let warn = |line: &str| said.borrow_mut().push(line.to_string());
        // a cache file where no file can be: a folder that is not there
        let cache = HashCache::load(
            Some(std::path::PathBuf::from(
                "/nonexistent/mdma/hash-cache.json",
            )),
            KeyScheme::path(),
        );
        let host = StickHost::new(
            &node.library.backend,
            &stick.files,
            &stick.collection,
            LABEL,
            &no_match,
            Transport {
                deliver: &deliver,
                ingest: &ingest,
            },
            &warn,
            &cancel,
            cache,
        );
        handed(&host, &stick, "One");
        assert_eq!(said.borrow().len(), 1, "{:?}", said.borrow());
        assert!(said.borrow()[0].starts_with("Could not keep the hashes"));
    }
}
