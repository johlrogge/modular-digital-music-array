//! The stick input of `mdma rekordbox import` (ADR-057), its host side: detect (a folder
//! holding `PIONEER/rekordbox/export.pdb`), identify for the plan (hash the audio the pdb
//! lists, ask the node's `KnownFiles`), and the ports of the per-track job
//! (`rekordbox_import::job`) that a real run is. Reading and resolving the stick are
//! `rekordbox_import::stick`'s; what the job does with the ports is `rekordbox_import::job`'s.
//!
//! The stick is only ever read through `stick-files` (read-only, confined to the stick), and
//! the hash cache is the OS cache's, never a file on the stick.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use color_eyre::Result;
use hicli::Arg;
use library_ipc_client::{
    CanonicalHash, ContentHash, ConversionState, FileIdentity, FileMatch, InboxConversion,
    InboxPath,
};
use library_scan::{
    ask_known, hash_all, hash_file, plan, scan_single_file, FileHash, HashCache, Hashes, KeyScheme,
    Outcome, ScanFile,
};
use mdma_client::{IngestResult, LibraryBackend};
use pioneer_import::{StickCollection, StickTrack};
use playlist_import::{write_playlist_lines, SanitizedPlaylistName};
use rekordbox_import::job::{
    self, Conversion, Event, Failure, Identified, Job, PlaylistWrite, Ports, SendError, Summary,
    Ticket, TicketId,
};
use rekordbox_import::ladder::{classify, Bucket, L0Facts, Stat};
use rekordbox_import::stick::{states_of, stick_path, EXPORT_PDB};
use rekordbox_import::{
    apply_entity, playlist_lines, Bases, EnergyReport, EnergySync, ImportInput, Origin,
};
use rekordbox_import_report::{Kinds, MissingReason, TrackRef};
use rekordbox_xml::RekordboxTrack;
use stick_files::StickFiles;
use track_formatter::short_hash;
use track_matcher::MatchResult;

use crate::inbox::conversion_at;
use crate::upload_plan::{plan_files, require_known_files};
use crate::upload_send::{ingest_upload, Put, PutError};

// ---------------------------------------------------------------------------------------------
// Detect

/// What the import path names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ImportSource {
    /// A rekordbox XML file.
    Xml(PathBuf),
    /// The root of a rekordbox USB stick.
    Stick(PathBuf),
}

impl ImportSource {
    /// A file is an XML import; a folder with `PIONEER/rekordbox/export.pdb` is a stick; any
    /// other folder is refused (more likely a mistake than an XML import).
    pub(crate) fn of(path: &Path) -> Result<Self, String> {
        if path.is_file() {
            Ok(Self::Xml(path.to_path_buf()))
        } else if path.is_dir() {
            let pdb = path.join(EXPORT_PDB);
            if pdb.is_file() {
                Ok(Self::Stick(path.to_path_buf()))
            } else {
                Err(format!(
                    "not a rekordbox stick: {} not found (an XML import takes the .xml file)",
                    pdb.display()
                ))
            }
        } else if path.exists() {
            Err("not a file or a folder".to_string())
        } else {
            Err("file does not exist".to_string())
        }
    }
}

/// A rekordbox XML file, or the root folder of a rekordbox USB stick (the one holding PIONEER/)
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "PATH", complete = files)]
pub(crate) struct ImportPath(pub ImportSource);

impl FromStr for ImportPath {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        ImportSource::of(Path::new(s)).map(Self)
    }
}

// ---------------------------------------------------------------------------------------------
// Identify

/// What the node says about each audio file the stick's tracks name, by stick path.
///
/// The files are hashed through the shared scan (the OS hash cache, never a file on the
/// stick) and the node is asked through `KnownFiles`, as `mdma upload` does. A file that
/// cannot be read is warned about on `err` and has no state: its track goes through the
/// metadata ladder.
pub(crate) fn identify(
    library: &LibraryBackend,
    stick: &StickFiles,
    tracks: &[StickTrack],
    cache_file: Option<PathBuf>,
    err: &mut dyn Write,
) -> Result<HashMap<String, Bucket>> {
    // An old node fails now, not after the hashing.
    require_known_files(library)?;

    let mut seen = HashSet::new();
    let mut files: Vec<ScanFile> = Vec::new();
    for track in tracks {
        let stick_path = &track.audio_path;
        if !seen.insert(stick_path) {
            continue;
        }
        match scanned(stick, stick_path) {
            Ok(mut file) => {
                // Called by its stick path: unique, and what the plan is keyed by.
                file.name = stick_path.clone();
                files.push(file);
            }
            Err((_, reason)) => writeln!(err, "warning: {stick_path}: {reason}; not hashed")?,
        }
    }
    if files.is_empty() {
        return Ok(HashMap::new());
    }
    let planned = plan_files(library, files, cache_file, None)?;
    for planned in &planned {
        if let Outcome::Unreadable(failure) = &planned.outcome {
            writeln!(
                err,
                "warning: {}: {}; not hashed",
                planned.file.name, failure.reason
            )?;
        }
    }
    // (the metadata ladder is asked after, by `resolve`: nothing is probed here)
    let sizes: HashMap<&str, u64> = planned
        .iter()
        .map(|planned| (planned.file.name.as_str(), planned.file.size))
        .collect();
    Ok(states_of(&planned, |name| {
        L0Facts::unprobed(Stat::of(sizes.get(name).copied()))
    }))
}

/// The audio file at `pdb_path` on `stick`, as the walk of an upload would find it; or why
/// not, with the kind of the error (whether a second read may mend it).
///
/// The shared scan hashes by file-system path, so the file is named below the stick's root
/// once `stick` has confirmed it is a file on the stick (links that lead out are refused).
fn scanned(
    stick: &StickFiles,
    pdb_path: &str,
) -> std::result::Result<ScanFile, (std::io::ErrorKind, String)> {
    use std::io::ErrorKind;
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
    scan.files.into_iter().next().ok_or_else(|| {
        left_out.unwrap_or_else(|| (ErrorKind::Unsupported, "the file is left out".to_string()))
    })
}

// ---------------------------------------------------------------------------------------------
// The job's ports: a real run

/// Puts a stick file into the node's inbox under a path, checked by the node against the
/// SHA-256 given: `mdma upload`'s transport ([`crate::upload_send::HttpPutter::put`]) in a run.
pub(crate) type PutFile<'a> =
    dyn Fn(&ScanFile, &CanonicalHash, &InboxPath) -> std::result::Result<Put, PutError> + 'a;

/// The metadata ladder (ADR-047) for one stick track over the node's library; an error when a
/// search failed, which is never "not in the library".
pub(crate) type ByMetadata<'a> =
    dyn Fn(&RekordboxTrack) -> std::result::Result<MatchResult, String> + 'a;

/// A file handed to the library, as the status port follows it: what `KnownFiles` is asked
/// for the track it became. The library's list of conversions only says how far it is: the
/// track is never taken from it (an entry at the same path may be another file's).
#[derive(Debug, Clone)]
struct Handed {
    identity: FileIdentity,
}

/// The label of a stick for its inbox folder and its `# missing:` lines: the name of the folder
/// it is mounted at, made a name the library can hold (the playlist names' rules), or `stick`
/// when nothing of it is left (a stick mounted at `/`).
pub(crate) fn stick_label(root: &Path) -> String {
    root.file_name()
        .and_then(|name| SanitizedPlaylistName::new(&name.to_string_lossy()).ok())
        .map_or_else(
            || "stick".to_string(),
            |name| name.name().as_str().to_string(),
        )
}

/// What the CLI hands the per-track job (`rekordbox_import::job`) of a stick: identify (the
/// stick file hashed through the OS hash cache, the library's conversions and `KnownFiles`,
/// the metadata ladder for a file new by every hash, and the one classifier), send (`put` and
/// the ingest of `mdma upload`), status (the library's conversions for how far, `KnownFiles` for
/// the track) and the playlist writer.
pub(crate) struct StickHost<'a> {
    library: &'a LibraryBackend,
    stick: &'a StickFiles,
    /// The stick's tracks by their rekordbox id.
    tracks: HashMap<u32, &'a StickTrack>,
    /// The inbox folder the stick's files are put in: `rekordbox-<label>`.
    inbox: String,
    by_metadata: &'a ByMetadata<'a>,
    put: &'a PutFile<'a>,
    /// Ctrl-C: a hashing in progress stops at it.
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
}

/// A failed request to the library: transient when it could not be reached, else `broken`.
fn library_failure<E>(error: &library_ipc_client::ClientError, broken: E) -> Failure<E> {
    if error.is_unreachable() {
        Failure::Transient(error.to_string())
    } else {
        Failure::Broken(broken)
    }
}

/// A file that could not be read: broken when a second read will not mend it, else tried again.
fn read_failure(kind: std::io::ErrorKind, said: &str) -> Failure {
    if unreadable_for_good(kind) {
        Failure::Broken(MissingReason::Unreadable)
    } else {
        Failure::Transient(said.to_string())
    }
}

impl<'a> StickHost<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        library: &'a LibraryBackend,
        stick: &'a StickFiles,
        collection: &'a StickCollection,
        label: &str,
        by_metadata: &'a ByMetadata<'a>,
        put: &'a PutFile<'a>,
        cancel: &'a AtomicBool,
        cache_file: Option<PathBuf>,
    ) -> Self {
        Self {
            library,
            stick,
            tracks: collection
                .tracks
                .iter()
                .map(|t| (t.track.track_id, t))
                .collect(),
            inbox: format!("rekordbox-{label}"),
            by_metadata,
            put,
            cancel,
            cache: RefCell::new(HashCache::load(cache_file, KeyScheme::path())),
            cache_saved: Cell::new(true),
            found: RefCell::default(),
            conversions: RefCell::default(),
            handed: RefCell::default(),
        }
    }

    /// Keep the hashes for the next run, once for what was hashed since the last time (a
    /// failure to is said, never an error). The job identifies every track before it sends any,
    /// so the first send keeps them: a run cut short while sending does not hash again.
    pub(crate) fn save_cache(&self) {
        if self.cache_saved.replace(true) {
            return;
        }
        if let Err(e) = self.cache.borrow_mut().save() {
            eprintln!("Could not keep the hashes for next time: {e}");
        }
    }

    fn stick_track(&self, track: &TrackRef) -> std::result::Result<&'a StickTrack, MissingReason> {
        self.tracks
            .get(&track.rekordbox_id)
            .copied()
            .ok_or(MissingReason::Absent)
    }

    /// Where the file at `pdb_path` with this `content` goes in the node's inbox:
    /// `rekordbox-<label>/<content short hash>/<pdb path>`. A run that follows finds its own
    /// file there, and two files never share a path.
    fn inbox_path(
        &self,
        content: &ContentHash,
        pdb_path: &str,
    ) -> std::result::Result<InboxPath, MissingReason> {
        InboxPath::new(&format!(
            "{}/{}/{}",
            self.inbox,
            short_hash(content),
            pdb_path.trim_start_matches('/')
        ))
        .map_err(|_| MissingReason::Refused("inbox path".to_string()))
    }

    /// The identify port: what the library holds of the track's file, as its bucket, or the
    /// file still converting from an earlier run.
    pub(crate) fn identify(&self, track: &TrackRef) -> std::result::Result<Identified, Failure> {
        let stick_track = self.stick_track(track).map_err(Failure::Broken)?;
        let pdb = &stick_track.audio_path;
        if let Some(found) = self.found.borrow().get(pdb) {
            return Ok(found.clone());
        }
        let found = self.identify_file(stick_track)?;
        self.found.borrow_mut().insert(pdb.clone(), found.clone());
        Ok(found)
    }

    fn identify_file(&self, stick_track: &StickTrack) -> std::result::Result<Identified, Failure> {
        let pdb = &stick_track.audio_path;
        let judged = |stat: Stat, outcome: Option<&Outcome>, meta: Option<MatchResult>| {
            let mut l0 = L0Facts::unprobed(stat);
            if let Some(meta) = meta {
                l0.meta = meta;
            }
            let bytes = match stat {
                Stat::Present { bytes } => bytes,
                Stat::Absent | Stat::Empty => 0,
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
            &hash_file,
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
            // Ctrl-C: the job sees the cancel before it tries again
            FileHash::Cancelled => return Err(Failure::Transient("cancelled".to_string())),
        };
        if let Some(hashes) = &hashes {
            if let Some(in_flight) = self.in_flight(pdb, &file, hashes)? {
                return Ok(in_flight);
            }
        }
        let matches = ask_known(&hashed.identities(), |batch| {
            self.library.known_files(batch).map_err(Into::into)
        })
        .map_err(|e| Failure::Transient(e.to_string()))?;
        let planned = plan(hashed, matches).map_err(|e| Failure::Transient(e.to_string()))?;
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
    ) -> std::result::Result<Option<Identified>, Failure> {
        let Ok(inbox) = self.inbox_path(&hashes.content, pdb) else {
            return Ok(None);
        };
        if self.conversions.borrow().is_none() {
            let status = self
                .library
                .status()
                .map_err(|e| Failure::Transient(e.to_string()))?;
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

    /// The send port: put the file into the inbox (the node checks it against the plan's
    /// SHA-256: a body that is not refuses as 422, a mismatch) and ingest it as `mdma upload`
    /// does.
    pub(crate) fn send(
        &self,
        track: &TrackRef,
        hashes: &Hashes,
    ) -> std::result::Result<Ticket, SendError> {
        // what was hashed is kept before anything is sent
        self.save_cache();
        let broken = |reason| SendError::Failed(Failure::Broken(reason));
        let stick_track = self.stick_track(track).map_err(broken)?;
        let pdb = &stick_track.audio_path;
        let file = scanned(self.stick, pdb)
            .map_err(|(kind, said)| SendError::Failed(read_failure(kind, &said)))?;
        let sha256 = CanonicalHash::try_from(hashes.content.clone())
            .map_err(|_| broken(MissingReason::Refused("content hash".to_string())))?;
        let inbox = self.inbox_path(&hashes.content, pdb).map_err(broken)?;
        let put = (self.put)(&file, &sha256, &inbox).map_err(|e| {
            let retryable = e.retryable();
            match e {
                PutError::Refused { status: 422, .. } => SendError::Mismatch,
                e if e.is_out_of_space() => SendError::NoSpace,
                PutError::Local { kind, message } => {
                    SendError::Failed(read_failure(kind, &message))
                }
                PutError::Refused { status, .. } if !retryable => {
                    broken(MissingReason::Refused(format!("http {status}")))
                }
                // the network, a busy or failing node: a second try may mend it
                other => SendError::Failed(Failure::Transient(other.to_string())),
            }
        })?;
        // the node may have put it elsewhere (a name it found taken)
        let at = InboxPath::new(&put.path)
            .map_err(|_| broken(MissingReason::Refused("inbox path".to_string())))?;
        let ingested = ingest_upload(self.library, &at).map_err(|e| {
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
    pub(crate) fn status(&self, ticket: &Ticket) -> std::result::Result<Conversion, Failure> {
        let Some(handed) = self.handed.borrow().get(&ticket.id).cloned() else {
            debug_assert!(false, "a ticket this host did not hand out: {ticket:?}");
            return Err(Failure::Broken(MissingReason::Refused(
                "unknown ticket".to_string(),
            )));
        };
        let status = self
            .library
            .status()
            .map_err(|e| Failure::Transient(e.to_string()))?;
        let path = InboxPath::new(&ticket.id.0)
            .map_err(|_| Failure::Broken(MissingReason::Refused("inbox path".to_string())))?;
        let done = match conversion_at(&status.conversions, &path).map(|c| &c.state) {
            Some(ConversionState::Queued | ConversionState::Converting) => {
                return Ok(Conversion::Converting)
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
            .map_err(|e| Failure::Transient(e.to_string()))?;
        match known.into_iter().next() {
            Some(FileMatch::Known { entity, .. }) => Ok(Conversion::Done(entity)),
            Some(FileMatch::New) | None if done => Err(Failure::Transient(format!(
                "the library says {} is converted but does not know the file",
                ticket.id.0
            ))),
            Some(FileMatch::New) | None => Err(Failure::Transient(format!(
                "the library no longer reports {}",
                ticket.id.0
            ))),
        }
    }

    /// The playlist port: the existing writer, its missing lines worded for `origin`. True when
    /// the playlist was created.
    pub(crate) fn write_playlist(
        &self,
        write: &PlaylistWrite<'_>,
        origin: &Origin,
    ) -> std::result::Result<bool, Failure<String>> {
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

/// An error reading a file that a second read will not mend.
fn unreadable_for_good(kind: std::io::ErrorKind) -> bool {
    use std::io::ErrorKind;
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

fn identity_of(hashes: &Hashes) -> FileIdentity {
    FileIdentity {
        content: hashes.content.clone(),
        audio: hashes.audio.clone(),
        pcm: hashes.pcm.clone(),
    }
}

/// What the host of a run gives the job besides the ports [`StickHost`] keeps.
pub(crate) struct RunWith<'r> {
    /// The kinds the run applies (the selection's).
    pub(crate) kinds: Kinds,
    pub(crate) origin: Origin,
    /// The version the facts are written as.
    pub(crate) writer_version: &'r str,
    pub(crate) cancelled: &'r dyn Fn() -> bool,
    pub(crate) sleep: &'r mut dyn FnMut(Duration),
    pub(crate) progress: &'r mut dyn FnMut(Event),
}

/// Run `job` with `host`'s ports. One energy merge (`EnergySync`, against fresh bases: nothing
/// is remembered of a stick) is kept across every library track the job decides, so a rating is
/// merged once per track however often it is decided again. What the run did, and the merge's
/// report (none with the energy kind off).
pub(crate) fn run(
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
    host.save_cache();
    let energy = kinds.energy.then(|| energy.finish().0);
    (summary, energy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_stick_root_is_a_stick_a_file_is_xml_and_other_folders_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let stick = dir.path().join("stick");
        std::fs::create_dir_all(stick.join("PIONEER/rekordbox")).unwrap();
        std::fs::write(stick.join(EXPORT_PDB), b"pdb").unwrap();
        let xml = dir.path().join("rekordbox.xml");
        std::fs::write(&xml, b"<DJ_PLAYLISTS/>").unwrap();
        let empty = dir.path().join("empty");
        std::fs::create_dir(&empty).unwrap();

        assert_eq!(ImportSource::of(&stick), Ok(ImportSource::Stick(stick)));
        assert_eq!(ImportSource::of(&xml), Ok(ImportSource::Xml(xml)));
        assert_eq!(
            ImportSource::of(&empty),
            Err(format!(
                "not a rekordbox stick: {}/PIONEER/rekordbox/export.pdb not found \
                 (an XML import takes the .xml file)",
                empty.display()
            ))
        );
        assert_eq!(
            "/definitely/not/here.xml".parse::<ImportPath>(),
            Err("file does not exist".to_string())
        );
    }
}

/// The ports of a real run against a stick built by `pioneer_export` in a temp folder, a library
/// in memory (`rekordbox_import`'s, which keeps the facts it is sent) and a fake inbox.
#[cfg(test)]
mod job_tests {
    use super::*;
    use audio_fixtures::testkit::AiffBuilder;
    use hicli::Success;
    use library_ipc_client::{
        KnownTier, LibraryRequest, LibraryResponse, ServiceStatus, TrackInfo, TrackState,
    };
    use pioneer_export as export;
    use pretty_assertions::assert_eq;
    use rekordbox_import::job::Summary;
    use rekordbox_import::stick::read_stick_files;
    use rekordbox_import::test_support::FakeLibrary;
    use rekordbox_import_report::{Orphaned, PlaylistSelection, Selection};
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};
    use track_matcher::{MatchConfidence, NoMatchReason};

    /// A stick of tracks by "Artist", each its own audio, all in the playlist "Set".
    struct Stick {
        _dir: tempfile::TempDir,
        files: StickFiles,
        collection: StickCollection,
    }

    impl Stick {
        fn of(titles: &[&str]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("STICK");
            std::fs::create_dir(&root).unwrap();
            let tracks: Vec<export::StickTrack> = titles
                .iter()
                .enumerate()
                .map(|(at, title)| {
                    let mut info =
                        TrackInfo::new(ContentHash::new(format!("sha256:{:064x}", at + 1)));
                    info.title = Some(title.to_string());
                    info.artist = Some("Artist".to_string());
                    export::StickTrack {
                        info,
                        year: None,
                        comment: None,
                        genre: None,
                        label: None,
                        cover: None,
                    }
                })
                .collect();
            let playlists = vec![export::StickPlaylist {
                name: "Set".to_string(),
                tracks: tracks.clone(),
            }];
            let options = export::StickOptions {
                replace: false,
                dry_run: false,
                fs_policy: export::FsPolicy::Warn,
                today: export::Day {
                    year: 2026,
                    month: 12,
                    day: 14,
                },
                probes: export::Probes::system(),
                waveforms: false,
                artwork: false,
                key_notation: Default::default(),
            };
            let planned = export::plan(&playlists, &root, &options).unwrap();
            export::build_stick(planned, |track, path| {
                // each its own audio: a frame more per track
                let at = tracks
                    .iter()
                    .position(|t| t.hash() == track.hash())
                    .unwrap();
                let bytes = AiffBuilder::new().frames(4_410 + at as u32).build();
                std::fs::write(path, bytes).map_err(|e| export::StageError(e.to_string()))
            })
            .unwrap();
            let files = StickFiles::open(&root).unwrap();
            let collection = read_stick_files(&files).unwrap();
            Self {
                _dir: dir,
                files,
                collection,
            }
        }

        fn track(&self, title: &str) -> &StickTrack {
            self.collection
                .tracks
                .iter()
                .find(|t| t.track.name == title)
                .unwrap()
        }

        /// The content hash of the file of the track `title`.
        fn content(&self, title: &str) -> ContentHash {
            let file = scanned(&self.files, &self.track(title).audio_path).unwrap();
            hash_file(&file).unwrap().content
        }

        /// Where the file of the track `title` goes in the inbox.
        fn inbox(&self, title: &str) -> String {
            format!(
                "rekordbox-STICK/{}/{}",
                short_hash(&self.content(title)),
                self.track(title).audio_path.trim_start_matches('/')
            )
        }

        fn refs(&self) -> Vec<TrackRef> {
            self.collection
                .tracks
                .iter()
                .map(|t| rekordbox_import::track_ref(&t.track))
                .collect()
        }
    }

    fn entity(c: char) -> ContentHash {
        ContentHash::new(format!("sha256:{}", c.to_string().repeat(64)))
    }

    /// The library: facts kept in memory, `KnownFiles` from `known`. Every ingest is a
    /// conversion that the next look at the status lists as done as `listed` (what the list
    /// says, which the host must not take the track from); only then does `KnownFiles` know the
    /// file, as the track `converts` says it became.
    struct Node {
        library: FakeLibrary,
        known: Arc<Mutex<HashMap<ContentHash, ContentHash>>>,
        conversions: Arc<Mutex<Vec<InboxConversion>>>,
        /// By inbox path: the file's content, and the track its conversion becomes.
        converts: Arc<Mutex<HashMap<String, (ContentHash, ContentHash)>>>,
    }

    impl Node {
        fn new(listed: ContentHash) -> Self {
            let library = FakeLibrary::new();
            let known: Arc<Mutex<HashMap<ContentHash, ContentHash>>> = Arc::default();
            let conversions: Arc<Mutex<Vec<InboxConversion>>> = Arc::default();
            let converts: Arc<Mutex<HashMap<String, (ContentHash, ContentHash)>>> = Arc::default();
            let (known_by, list, becomes) = (known.clone(), conversions.clone(), converts.clone());
            library.answer(move |request| match request {
                LibraryRequest::KnownFiles { files } => {
                    let known = known_by.lock().unwrap();
                    Some(LibraryResponse::KnownFilesResult(
                        files
                            .iter()
                            .map(|file| match known.get(&file.content) {
                                Some(entity) => FileMatch::Known {
                                    entity: entity.clone(),
                                    by: KnownTier::Content,
                                    state: TrackState::Live,
                                    others: 0,
                                },
                                None => FileMatch::New,
                            })
                            .collect(),
                    ))
                }
                LibraryRequest::IngestFile { path, .. } => {
                    list.lock().unwrap().push(InboxConversion {
                        path: path.clone(),
                        state: ConversionState::Queued,
                    });
                    Some(LibraryResponse::IngestResult(IngestResult::Pending {
                        message: "queued".into(),
                    }))
                }
                LibraryRequest::GetStatus => {
                    let mut list = list.lock().unwrap();
                    let said = list.clone();
                    // what is queued now is done the next time, and known since
                    for conversion in list.iter_mut() {
                        if conversion.state != ConversionState::Queued {
                            continue;
                        }
                        conversion.state = ConversionState::Done {
                            hash: listed.clone(),
                            warnings: Vec::new(),
                        };
                        if let Some((content, entity)) =
                            becomes.lock().unwrap().get(conversion.path.as_str())
                        {
                            known_by
                                .lock()
                                .unwrap()
                                .insert(content.clone(), entity.clone());
                        }
                    }
                    Some(LibraryResponse::Status(ServiceStatus {
                        version: "0.61.0".into(),
                        tracks_indexed: 0,
                        facts_count: 0,
                        inbox_queue_size: 0,
                        uptime_seconds: 0,
                        unparseable_lines: 0,
                        newer_kinds: 0,
                        conversions: said,
                    }))
                }
                _ => None,
            });
            Self {
                library,
                known,
                conversions,
                converts,
            }
        }

        /// Once converted, the file of `title` is the track `entity`.
        fn converts(&self, stick: &Stick, title: &str, entity: ContentHash) {
            self.converts
                .lock()
                .unwrap()
                .insert(stick.inbox(title), (stick.content(title), entity));
        }

        fn has(&self, content: ContentHash, entity: ContentHash) {
            self.known.lock().unwrap().insert(content, entity);
        }

        /// The library tracks a fact was written to.
        fn written_to(&self) -> HashSet<ContentHash> {
            self.library
                .writes()
                .into_iter()
                .filter_map(|request| match request {
                    LibraryRequest::WriteFact { hash, .. } => Some(hash),
                    _ => None,
                })
                .collect()
        }
    }

    /// The inbox: every put is kept by its inbox path; `refuse` answers the puts of a path
    /// with those errors first.
    #[derive(Default)]
    struct Inbox {
        puts: RefCell<Vec<String>>,
        refuse: RefCell<HashMap<String, VecDeque<PutError>>>,
    }

    impl Inbox {
        fn put(
            &self,
            _: &ScanFile,
            _: &CanonicalHash,
            inbox: &InboxPath,
        ) -> std::result::Result<Put, PutError> {
            let path = inbox.as_str().to_string();
            self.puts.borrow_mut().push(path.clone());
            if let Some(error) = self
                .refuse
                .borrow_mut()
                .get_mut(&path)
                .and_then(VecDeque::pop_front)
            {
                return Err(error);
            }
            Ok(Put {
                path,
                created: true,
            })
        }
    }

    fn no_match(_: &RekordboxTrack) -> std::result::Result<MatchResult, String> {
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
        }
    }

    struct Ran {
        summary: Summary,
        energy: Option<EnergyReport>,
        events: Vec<Event>,
        sleeps: Vec<Duration>,
    }

    fn run_on(
        stick: &Stick,
        node: &Node,
        inbox: &Inbox,
        selection: &Selection,
        by_metadata: &ByMetadata<'_>,
        cancelled: &dyn Fn() -> bool,
    ) -> Ran {
        let put =
            |file: &ScanFile, sha: &CanonicalHash, path: &InboxPath| inbox.put(file, sha, path);
        let cancel = AtomicBool::new(false);
        let host = StickHost::new(
            &node.library.backend,
            &stick.files,
            &stick.collection,
            "STICK",
            by_metadata,
            &put,
            &cancel,
            None,
        );
        let tracks = stick.refs();
        let job = Job {
            selection,
            playlists: &stick.collection.playlists,
            tracks: &tracks,
        };
        let (mut events, mut sleeps) = (Vec::new(), Vec::new());
        let (summary, energy) = super::run(
            &host,
            &job,
            RunWith {
                kinds: selection.kinds,
                origin: Origin::Stick {
                    label: "STICK".into(),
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
        let stick = Stick::of(&["One", "Two", "Three"]);
        let node = Node::new(entity('b'));
        node.has(stick.content("One"), entity('a'));
        node.converts(&stick, "Two", entity('b'));
        let inbox = Inbox::default();
        // Three never reads as the plan's hash
        inbox.refuse.borrow_mut().insert(
            stick.inbox("Three"),
            (0..3)
                .map(|_| PutError::Refused {
                    status: 422,
                    message: "the body is not its hash".into(),
                })
                .collect(),
        );

        let ran = run_on(&stick, &node, &inbox, &everything(), &no_match, &never);

        // Two is sent once, Three read three times, One never
        assert_eq!(
            *inbox.puts.borrow(),
            [
                stick.inbox("Two"),
                stick.inbox("Three"),
                stick.inbox("Three"),
                stick.inbox("Three")
            ]
        );
        let counts = ran.summary.counts;
        assert_eq!((counts.total, counts.applied, counts.broken), (3, 2, 1));
        assert_eq!(
            ran.summary.broken,
            [(
                rekordbox_import::track_ref(&stick.track("Three").track),
                MissingReason::HashMismatch
            )]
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
        assert_eq!(exit_of(&ran.summary), Success::code(1));

        let (mut out, mut err) = (Vec::new(), Vec::new());
        crate::rekordbox::report_run(
            &stick.collection,
            &ran.summary,
            ran.energy,
            &Origin::Stick {
                label: "STICK".into(),
            },
            &mut out,
            &mut err,
        )
        .unwrap();
        let (out, err) = (
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        );
        assert!(
            out.contains("Tracks: 2 of 3 (2 applied, 1 broken)"),
            "{out}"
        );
        assert!(out.contains("Playlists: written 1 (replaced 0)"), "{out}");
        assert!(err.contains("  Artist - Three (hash mismatch)"), "{err}");
    }

    #[test]
    fn a_file_the_node_still_converts_from_an_earlier_run_is_followed_not_sent_again() {
        let stick = Stick::of(&["One"]);
        let node = Node::new(entity('c'));
        node.conversions.lock().unwrap().push(InboxConversion {
            path: InboxPath::new(&stick.inbox("One")).unwrap(),
            state: ConversionState::Queued,
        });
        node.converts(&stick, "One", entity('c'));
        let inbox = Inbox::default();

        let ran = run_on(&stick, &node, &inbox, &everything(), &no_match, &never);

        assert!(inbox.puts.borrow().is_empty(), "{:?}", inbox.puts.borrow());
        assert_eq!(ran.summary.counts.applied, 1);
        assert_eq!(node.written_to(), HashSet::from([entity('c')]));
        assert_eq!(exit_of(&ran.summary), Success::OK);
    }

    #[test]
    fn a_new_file_whose_metadata_is_a_library_track_is_applied_to_it_and_not_sent() {
        let stick = Stick::of(&["One"]);
        let node = Node::new(entity('x'));
        let inbox = Inbox::default();
        let by_metadata = |_: &RekordboxTrack| {
            Ok(MatchResult::Definitive(
                entity('d'),
                MatchConfidence::ArtistTitleDuration,
            ))
        };

        let ran = run_on(&stick, &node, &inbox, &everything(), &by_metadata, &never);

        assert!(inbox.puts.borrow().is_empty());
        assert_eq!(node.written_to(), HashSet::from([entity('d')]));
        assert_eq!(ran.summary.counts.applied, 1);
    }

    #[test]
    fn a_failed_metadata_search_is_tried_again_never_taken_as_new() {
        let stick = Stick::of(&["One"]);
        let node = Node::new(entity('b'));
        node.has(stick.content("One"), entity('a'));
        let inbox = Inbox::default();
        // (One is known: the ladder is only asked for a new file, so make it new)
        node.known.lock().unwrap().clear();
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
            inbox.puts.borrow().is_empty(),
            "nothing is sent for a failed search"
        );
        assert_eq!(node.written_to(), HashSet::from([entity('d')]));
    }

    #[test]
    fn without_the_audio_kind_nothing_is_sent_and_the_track_is_unmatched() {
        let stick = Stick::of(&["One"]);
        let node = Node::new(entity('b'));
        let inbox = Inbox::default();
        let mut selection = everything();
        selection.kinds.audio = false;

        let ran = run_on(&stick, &node, &inbox, &selection, &no_match, &never);

        assert!(inbox.puts.borrow().is_empty());
        assert_eq!(ran.summary.counts.left_out.audio_off, 1);
        let collection: Vec<&RekordboxTrack> =
            stick.collection.tracks.iter().map(|t| &t.track).collect();
        let report = ran.summary.import_report(&collection, ran.energy);
        assert_eq!(report.matches.unmatched, 1);
        assert_eq!(
            node.library.playlist("Set").unwrap().trim_end(),
            "# missing: Artist - One (not in library; rekordbox stick STICK)"
        );
        assert_eq!(exit_of(&ran.summary), Success::OK, "left out is no failure");
    }

    #[test]
    fn a_cancelled_run_sends_nothing_more_and_ends_with_130() {
        let stick = Stick::of(&["One"]);
        let node = Node::new(entity('b'));
        let inbox = Inbox::default();

        let ran = run_on(&stick, &node, &inbox, &everything(), &no_match, &|| true);

        assert!(ran.summary.cancelled);
        assert!(inbox.puts.borrow().is_empty());
        assert_eq!(exit_of(&ran.summary), Success::code(130));
    }

    #[test]
    fn a_file_off_the_conversion_list_is_asked_of_known_files() {
        let stick = Stick::of(&["One"]);
        let node = Node::new(entity('b'));
        let inbox = Inbox::default();
        let put =
            |file: &ScanFile, sha: &CanonicalHash, path: &InboxPath| inbox.put(file, sha, path);
        let cancel = AtomicBool::new(false);
        let host = StickHost::new(
            &node.library.backend,
            &stick.files,
            &stick.collection,
            "STICK",
            &no_match,
            &put,
            &cancel,
            None,
        );
        let one = rekordbox_import::track_ref(&stick.track("One").track);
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
        let stick = Stick::of(&["One"]);
        // the list says the path became `z` (a stale entry, another file's); the file itself
        // is the track `b`
        let node = Node::new(entity('z'));
        node.converts(&stick, "One", entity('b'));
        let inbox = Inbox::default();

        let ran = run_on(&stick, &node, &inbox, &everything(), &no_match, &never);

        assert_eq!(ran.summary.counts.applied, 1);
        assert_eq!(node.written_to(), HashSet::from([entity('b')]));
    }

    #[test]
    fn a_read_that_fails_for_now_is_sent_again_and_one_refused_for_good_is_broken() {
        let stick = Stick::of(&["One", "Two"]);
        let node = Node::new(entity('b'));
        node.converts(&stick, "One", entity('b'));
        let inbox = Inbox::default();
        inbox.refuse.borrow_mut().insert(
            stick.inbox("One"),
            VecDeque::from([PutError::Local {
                kind: std::io::ErrorKind::Other,
                message: "I/O error".into(),
            }]),
        );
        inbox.refuse.borrow_mut().insert(
            stick.inbox("Two"),
            VecDeque::from([PutError::Local {
                kind: std::io::ErrorKind::PermissionDenied,
                message: "permission denied".into(),
            }]),
        );

        let ran = run_on(&stick, &node, &inbox, &everything(), &no_match, &never);

        assert_eq!(
            *inbox.puts.borrow(),
            [stick.inbox("One"), stick.inbox("One"), stick.inbox("Two")]
        );
        assert_eq!(ran.sleeps.first(), Some(&job::BACKOFF_START));
        assert_eq!(
            (ran.summary.counts.applied, ran.summary.counts.broken),
            (1, 1)
        );
        assert_eq!(
            ran.summary.broken,
            [(
                rekordbox_import::track_ref(&stick.track("Two").track),
                MissingReason::Unreadable
            )]
        );
    }

    #[test]
    fn a_stick_is_labelled_by_its_folder_made_a_name_or_stick() {
        assert_eq!(
            stick_label(Path::new("/run/media/me/MY STICK!")),
            "MY-STICK"
        );
        assert_eq!(stick_label(Path::new("/run/media/me/CDJ_RB")), "CDJ_RB");
        assert_eq!(stick_label(Path::new("/")), "stick");
        assert_eq!(stick_label(Path::new("/mnt/...")), "stick");
    }

    #[test]
    fn the_job_says_its_counts_live_and_its_events_as_lines() {
        let said = Arc::new(Mutex::new(Vec::new()));
        let mut view = crate::rekordbox::JobView::new(
            Box::new(Said(said.clone())),
            false,
            Origin::Stick {
                label: "STICK".into(),
            },
        );
        view.event(&Event::Counts(job::Counts::default()));
        view.event(&Event::AllSent);
        view.finish();
        let said = String::from_utf8(said.lock().unwrap().clone()).unwrap();
        assert_eq!(
            said,
            "All audio is sent: the stick may be removed; conversions and facts go on\n"
        );
    }

    /// A sink a test reads.
    struct Said(Arc<Mutex<Vec<u8>>>);

    impl Write for Said {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn exit_of(summary: &Summary) -> Success {
        crate::rekordbox::exit_of(summary)
    }
}
