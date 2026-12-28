//! The per-track job of the stick import (ADR-057, amendments 2026-12-14): identify the chosen
//! tracks, apply each library track's facts once from all its rekordbox copies, send the audio
//! the library lacks, follow its conversion, and write each playlist once its tracks have
//! settled.
//!
//! **Dry run and real run.** A dry run is the plan of `import_collection` (nothing is written,
//! nothing sent): [`crate::plan_resolved`]. Every real stick run goes through this job.
//!
//! The job is host-independent. The node (`mdma-usb`) and the CLI each hand it [`Ports`]:
//! closures that identify a file, send it, poll its conversion, apply a library track's facts
//! and write a playlist, plus a cancel flag, a sleeper and a progress sink. Nothing here touches
//! a disk, a socket or a clock, so the whole policy is tested in memory with fakes. (Closures,
//! not a host trait: there is one swap per port and none of them needs the others' state.)
//!
//! - **One decision per library track.** Tracks whose file the library has are grouped by
//!   library track and applied once with all their copies ([`crate::apply_entity`], the same
//!   path `import_collection` takes): copies that disagree on the grid are a conflict, the
//!   library's stays. When a conversion finishes, the library track is decided again over all
//!   its settled copies, the earlier ones and the new, so a late grid conflict is found and
//!   reported, and a run that finds the same copies later reports the same conflict.
//! - **Transient or broken.** A [`Failure::Transient`] is retried with the [`Backoff`] (2 s,
//!   doubling to 60 s, no limit on attempts) and shown as an [`Event::Retrying`]; a
//!   [`Failure::Broken`] settles the track as broken for this run with its reason. A send whose
//!   bytes are not the plan's hash is read again, three times in all, then `HashMismatch`.
//!   An apply whose report says a fact could not be written because the library was
//!   unreachable ([`EnrichReport::write_failure`]) is a transient failure too: the whole library
//!   track is applied again (idempotent: what was written reads as unchanged, and the report
//!   counts it as applied). A refusal of a write is a counted, reported failure, never retried.
//!   A rating that could not be written is only reported.
//! - **Cancel** is looked at between library tracks and files and between attempts, never inside
//!   a port call. The unit is a library track: all the copies of it that are settled together
//!   are applied by one call, or not at all. Apply must be idempotent.
//! - **Resume is re-plan.** The job keeps nothing between runs. Running again identifies every
//!   file anew: an ingested one is `SameFile`, one still converting is
//!   [`Identified::InFlight`] (the host's identify sees the library's conversion status), so
//!   nothing is sent twice.
//! - **Playlists** are written when every track they list has settled (applied, broken, or left
//!   out for a reason), with a `# missing:` entry in the place of each that is not a library
//!   track. A cancelled run writes only the playlists that had settled.
//! - **Excluded tracks** (`Selection::exclude`) are never visited: nothing is identified, sent or
//!   applied for them. They are settled from the start, so they hold no playlist back, and a
//!   playlist that lists one has a `# missing: … (excluded; …)` entry in its place.
//! - **Three tiers, cheapest first** (amendment 2026-12-15). Identify reads no file: a file the
//!   host's hash cache knows is judged from it, one that is [`Bucket::Probable`] (the metadata
//!   names one library track and the file weighs what its audio would) is applied unread, and
//!   any other is [`Identified::Unread`]. Only then are the unread files read, one by one, with
//!   the fetch port (the node copies each into its inbox and hashes the copy; the CLI hashes it
//!   where it is): a fetch is a send for its retries (no room waits, a read that is not its own
//!   hash is read again, three times in all). `Selection::verify_probable` sends the probable
//!   tracks through the fetch too. [`Counts`] says how far each tier is.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use library_ipc_client::ContentHash;
use library_scan::Hashes;
use playlist_import::SanitizedPlaylistName;
use rekordbox_import_report::{
    Change, ChangeAction, GridVerdict, ImportReport, MatchCounts, MissingReason, PlaylistChange,
    PlaylistReport, PlaylistTally, Problem, Selection, SkippedPlaylist, TrackRef, Warning,
    WarningKind,
};
use rekordbox_xml::{RekordboxPlaylist, RekordboxTrack};

use crate::energy::EnergyReport;
use crate::enrich::EnrichReport;
use crate::ladder::{copy_set, Bucket, Judged};
use crate::report::{self, plan_playlists, Entries, Entry, PlannedPlaylist};
use crate::selection::{selected_playlists, visit_order};

/// The first wait of a retry.
pub const BACKOFF_START: Duration = Duration::from_secs(2);
/// The longest wait of a retry.
pub const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// How many reads of a stick file may fail to hash to the plan's hash before it is broken.
pub const MISMATCH_READS: u32 = 3;

/// 2 s, doubling to 60 s: the waits of a retry, one after the other.
#[derive(Debug, Clone)]
pub struct Backoff {
    next: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new()
    }
}

impl Backoff {
    pub fn new() -> Self {
        Self {
            next: BACKOFF_START,
        }
    }

    /// The wait before the next attempt.
    pub fn wait(&mut self) -> Duration {
        let wait = self.next;
        self.next = (wait * 2).min(BACKOFF_MAX);
        wait
    }

    /// Something moved: start from the first wait again.
    pub fn reset(&mut self) {
        self.next = BACKOFF_START;
    }
}

/// Why a port could not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure<E = MissingReason> {
    /// Might pass: a hiccup of the stick, an interrupted transfer, the library out of reach.
    /// Retried with backoff, never dropped.
    Transient(String),
    /// Permanent: the track is broken for the run with this reason (a playlist: this error).
    Broken(E),
}

/// Why a send did not hand the file over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    Failed(Failure),
    /// The bytes read from the stick do not hash to the plan's hash (a bad read, perhaps).
    Mismatch,
    /// The node has no room for it. No fault of the file's: tried again with the backoff, never
    /// broken, until there is room or the user cancels (ADR-057; `mdma upload` stops instead).
    NoSpace,
}

/// The host's name for a file it handed to the library (the node: its inbox path).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TicketId(pub String);

/// A file handed to the library: how its conversion is followed, and how much was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket {
    pub id: TicketId,
    pub bytes: u64,
}

/// What identifying one track found. The host hashes, asks the library and classifies (a twin
/// has the bucket of the file it repeats, as `stick::states_of` does), so a track always has a
/// bucket here.
#[derive(Debug, Clone, PartialEq)]
pub enum Identified {
    Judged {
        bucket: Bucket,
        /// The size of the file, what a copy sends.
        bytes: u64,
    },
    /// The library already has this very file, still converting (a run before this one sent
    /// it). `content` is the file's content hash, what tracks that are one file share.
    InFlight {
        ticket: Ticket,
        content: ContentHash,
    },
    /// Nothing known of the file without reading it (identify only): the job fetches it.
    Unread {
        /// The size of the file, what a fetch reads.
        bytes: u64,
    },
    /// No library track is definitively this one, so nothing is applied for it: the grids-only
    /// re-read (ADR-069 §7) never reads a file to find out. Settled, no failure.
    NotIdentified,
}

/// Where the conversion of a sent file is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Conversion {
    /// Queued or converting.
    Converting,
    /// The library retries it (the cause is its own); the job waits.
    Retrying(String),
    /// In the library as this track.
    Done(ContentHash),
    /// It never will be: `ConversionFailed`, or `Refused(kind)` at ingest.
    Failed(MissingReason),
}

/// A playlist to write: every entry is a library track or a `# missing:` entry, in order.
pub struct PlaylistWrite<'a> {
    /// The MDMA playlist (the name rekordbox's was sanitised to).
    pub target: &'a SanitizedPlaylistName,
    /// The rekordbox playlist it comes from.
    pub from: &'a str,
    pub entries: Vec<Entry>,
}

/// The apply port: a library track, the copies of it already applied (`settled`) and the ones
/// to apply now (`fresh`). The host maps them to its rekordbox tracks and calls
/// [`crate::apply_entity`] with them. The host keeps **one** `EnergySync` (and its bases)
/// across all calls of a run, so a rating is merged once per library track however often the
/// track is decided again.
pub type ApplyPort<'a> =
    dyn FnMut(&ContentHash, &[&TrackRef], &[&TrackRef]) -> Result<EnrichReport, Failure> + 'a;

/// Everything the job needs of its host. Each port is a closure; a port that fails says
/// whether it might pass ([`Failure`]).
pub struct Ports<'a> {
    /// What is known of the stick file without reading it: its stat, the host's hash cache (and
    /// with it the library's `KnownFiles` and conversion status), the metadata ladder and the
    /// probable tier; [`Identified::Unread`] when only a read can tell.
    pub identify: &'a mut dyn FnMut(&TrackRef) -> Result<Identified, Failure>,
    /// Read an [`Identified::Unread`] (or a probable) file once, hash it, ask the library and
    /// classify: never `Unread`. A read that is not its own hash is a `Mismatch`, a node without
    /// room `NoSpace`, as for a send. [`Keep`] says whether a copy the read leaves could be sent.
    pub fetch: &'a mut dyn FnMut(&TrackRef, Keep) -> Result<Identified, SendError>,
    /// Copy the file to the library and hand it over, checking that its bytes hash to the plan's
    /// hashes.
    pub send: &'a mut dyn FnMut(&TrackRef, &Hashes) -> Result<Ticket, SendError>,
    /// The conversion of a sent file.
    pub status: &'a mut dyn FnMut(&Ticket) -> Result<Conversion, Failure>,
    /// Decide and write the facts of the library track `entity` from all its rekordbox copies
    /// (the host maps them to its tracks and calls [`crate::apply_entity`], with its energy
    /// merge). Returns what was done.
    pub apply: &'a mut ApplyPort<'a>,
    /// Write a playlist (the existing writer, with its missing lines, cap and ambiguous
    /// tokens). True when it was created, false when it replaced one.
    pub write_playlist: &'a mut dyn FnMut(&PlaylistWrite<'_>) -> Result<bool, Failure<String>>,
    /// Whether the user cancelled.
    pub cancelled: &'a dyn Fn() -> bool,
    /// Wait this long (the host sleeps; a test records).
    pub sleep: &'a mut dyn FnMut(Duration),
    /// Where [`Event`]s go.
    pub progress: &'a mut dyn FnMut(Event),
}

/// What a fetch keeps of a file it reads, by whether the job would send it: a copy only when the
/// selection brings the audio the library lacks along; else its hashes alone (a copy it made is
/// let go at once). Every track that is read is visited, so the audio kind decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    /// The copy, when the library lacks the file: it is sent.
    Copy,
    /// The hashes only: nothing of this run is sent.
    Hashes,
}

impl Keep {
    pub fn of(selection: &Selection) -> Self {
        if selection.kinds().audio {
            Self::Copy
        } else {
            Self::Hashes
        }
    }
}

/// Tracks the job left out, by why.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LeftOut {
    /// Deleted on the node.
    pub deleted: usize,
    /// Purged on the node.
    pub purged: usize,
    /// Several library tracks match.
    pub ambiguous: usize,
    /// New audio the selection does not bring along (the audio kind is off).
    pub audio_off: usize,
    /// No library track is definitively the track (a grids-only re-read, which reads no file).
    pub not_identified: usize,
}

/// How far the job is, per stage. Every track is in exactly one of the stages or settled.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Tracks the job visits.
    pub total: usize,
    /// Not identified yet.
    pub identifying: usize,
    /// Being copied to the library right now.
    pub sending: usize,
    /// Handed to the library, waiting to be in it.
    pub converting: usize,
    /// Their facts applied.
    pub applied: usize,
    /// Broken for this run.
    pub broken: usize,
    /// Settled without a library track or a failure.
    pub left_out: LeftOut,
    /// Tracks of the stick the person left out (`Selection::exclude`): never visited, so not in
    /// `total`.
    pub excluded: usize,
    /// Bytes of audio to send (known as tracks are identified) and sent so far.
    pub bytes_total: u64,
    pub bytes_sent: u64,
    /// Tracks identified from the host's hash cache, with no read.
    pub from_cache: usize,
    /// Tracks skipped unread as probably the library's ([`Bucket::Probable`]).
    pub probable: usize,
    /// Tracks whose file is read to be identified (copied, on the node), and how many are.
    pub to_read: usize,
    pub read: usize,
    /// Their bytes, and the bytes read so far.
    pub bytes_to_read: u64,
    pub bytes_read: u64,
    /// Of the files read: brought in (new to the library, or a restore), and let go (the library
    /// has them, or they are left out for a reason).
    pub kept: usize,
    pub discarded: usize,
}

/// What a retry is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subject {
    Track(TrackRef),
    /// A playlist, by its MDMA name.
    Playlist(String),
}

/// Why something is tried again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryCause {
    /// A port failed transiently (an I/O error, an unreachable library): its own words.
    Io(String),
    /// The bytes read were not the plan's hash: read `read` of `of`.
    HashMismatch { read: u32, of: u32 },
    /// The library retries the conversion: its own words.
    Conversion(String),
    /// The node is out of space.
    NoSpace,
}

/// What the job tells its host as it goes; the host words it (`words::retrying` for retries).
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The counts changed.
    Counts(Counts),
    /// Something is tried again: "retrying (attempt n: cause)".
    Retrying {
        subject: Subject,
        attempt: u32,
        cause: RetryCause,
    },
    /// A track is broken for this run.
    Broken {
        track: TrackRef,
        reason: MissingReason,
    },
    /// Every file that is to be sent is sent: the host may unmount the stick now. Conversions
    /// and facts go on.
    AllSent,
    /// A playlist was written, with this many `# missing:` entries.
    PlaylistWritten { name: String, missing: usize },
    /// A playlist could not be written.
    PlaylistFailed { name: String, error: String },
}

/// What a run did, as data: enough to build a `rekordbox_import_report::ImportReport` that
/// `words::render` prints.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub counts: Counts,
    /// The run stopped because the user cancelled.
    pub cancelled: bool,
    pub broken: Vec<(TrackRef, MissingReason)>,
    /// What each settled track is to a playlist, by rekordbox id.
    pub entries: HashMap<u32, Entry>,
    /// Every fact decision of the run, summed: tallies, changes (a late grid conflict among
    /// them) and warnings (a failed playlist write among them).
    pub report: EnrichReport,
    /// The playlists written, their tally, what did not resolve, and what was not written.
    pub playlists: PlaylistReport,
}

impl Summary {
    /// What the run did as the report every import prints (`words::render`), with the
    /// energy merge's own report (`EnergySync::finish`, none when the energy kind was off).
    /// `collection` is the stick's tracks: the ones the summary names are looked up in it.
    ///
    /// A track that was applied is matched; one several library tracks match is ambiguous; one
    /// whose new audio did not come along (the audio kind off) is unmatched. The tracks that
    /// broke are the job's own lines ([`crate::words::job_summary`]).
    pub fn import_report(
        &self,
        collection: &[&RekordboxTrack],
        energy: Option<EnergyReport>,
    ) -> ImportReport {
        let by_id: HashMap<u32, &RekordboxTrack> =
            collection.iter().map(|t| (t.track_id, *t)).collect();
        let broken: HashSet<u32> = self.broken.iter().map(|(t, _)| t.rekordbox_id).collect();
        // In collection order, so the lists read as the stick does.
        let mut problems = Vec::new();
        // The library tracks with a variable copy: a variable tempo, like a conflict, is counted
        // once for each library track.
        let mut variable_tracks: HashSet<&ContentHash> = HashSet::new();
        for track in collection {
            let id = track.track_id;
            match self.entries.get(&id) {
                Some(Entry::Track(hash)) => {
                    if report::variable_deviation(track).is_some() {
                        variable_tracks.insert(hash);
                    }
                }
                Some(Entry::Ambiguous { candidates, .. }) => problems.push(Problem::Ambiguous {
                    track: report::track_ref(track),
                    candidates: candidates.iter().map(|c| c.as_str().to_string()).collect(),
                }),
                Some(Entry::Missing {
                    reason: MissingReason::NotInLibrary,
                    ..
                }) if !broken.contains(&id) => problems.push(Problem::Unmatched {
                    track: report::track_ref(track),
                }),
                Some(Entry::Missing { .. }) | None => {}
            }
        }
        // A late grid conflict is listed once per library track.
        let mut conflicted: HashSet<&str> = HashSet::new();
        for change in &self.report.changes {
            if let Change::Grid {
                track,
                entity,
                action: ChangeAction::Conflict,
                ..
            } = change
            {
                if conflicted.insert(entity) {
                    let track = by_id
                        .get(&track.rekordbox_id)
                        .map_or_else(|| track.clone(), |t| report::track_ref(t));
                    problems.push(Problem::GridConflict { track });
                }
            }
        }
        // The grids-only re-read decides each library track once, and its rows are what the
        // report file lists: the counts are those verdicts, so the console and the file agree.
        let (variable_tempos, grid_conflicts) = if self.report.grid_rows.is_empty() {
            (variable_tracks.len(), conflicted.len())
        } else {
            let rows = &self.report.grid_rows;
            (
                report::count_verdict(rows, GridVerdict::NowVariable),
                report::count_verdict(rows, GridVerdict::Conflict),
            )
        };
        let counts = &self.counts;
        let matches = MatchCounts {
            matched: counts.applied,
            ambiguous: counts.left_out.ambiguous,
            unmatched: counts.left_out.audio_off,
            weak: 0,
            shared: 0,
            variable_tempos,
            grid_conflicts,
        };
        let mut doc = ImportReport {
            dry_run: false,
            buckets: None,
            matches,
            problems,
            tsv: None,
            playlists: self.playlists.clone(),
            facts: Some(self.report.facts),
            changes: self.report.changes.clone(),
            energy_conflicts: Vec::new(),
            warnings: self.report.warnings.clone(),
            grid_rows: self.report.grid_rows.clone(),
        };
        if let Some(energy) = energy {
            if let Some(facts) = &mut doc.facts {
                facts.energy = energy.tally;
            }
            doc.changes.extend(energy.changes);
            doc.warnings.extend(energy.warnings);
            doc.energy_conflicts = energy.conflicts;
        }
        doc
    }
}

/// What a job imports.
pub struct Job<'a> {
    pub selection: &'a Selection,
    pub playlists: &'a [RekordboxPlaylist],
    /// Every track of the stick, in collection order (the selection picks and orders them).
    pub tracks: &'a [TrackRef],
}

/// Run the job to its end, or until it is cancelled.
pub fn run(job: &Job<'_>, ports: Ports<'_>) -> Summary {
    let plan = if job.selection.kinds().playlists {
        let chosen = selected_playlists(&job.selection.playlists, job.playlists);
        Some(plan_playlists(job.playlists, &chosen, None))
    } else {
        None
    };
    let writes: &[PlannedPlaylist<'_>] = plan.as_ref().map_or(&[], |p| p.writes.as_slice());
    let mut runner = Runner::new(job, ports, writes);
    if let Some(plan) = &plan {
        let lists = &mut runner.playlists;
        lists
            .skipped
            .extend(plan.empty.iter().map(|empty| SkippedPlaylist {
                playlist: empty.name.clone(),
                reason: "no entries".to_string(),
            }));
        lists.skipped.extend(plan.issues.skipped.iter().cloned());
        lists.collisions.clone_from(&plan.issues.collisions);
        runner.tally.skipped = lists.skipped.len();
    }
    runner.run()
}

struct Cancelled;

/// What identify found, sorted by what comes of it.
#[derive(Default)]
struct Found {
    /// The library tracks the stick has, each with its copies.
    groups: Vec<(ContentHash, Vec<TrackRef>)>,
    /// The files to copy, by rekordbox id, with their size.
    copying: HashMap<u32, (Judged, u64)>,
    /// Files still converting from an earlier run.
    in_flight: Vec<(TrackRef, Ticket, ContentHash)>,
}

enum Tried<T, E = MissingReason> {
    Done(T),
    Broken(E),
    Cancelled,
}

/// A file handed to the library, and the tracks that wait for it (tracks that are one file
/// share one).
struct Flight {
    content: ContentHash,
    ticket: Ticket,
    tracks: Vec<TrackRef>,
    attempts: u32,
}

#[derive(Clone, Copy)]
enum Settled {
    Applied,
    Broken,
    Deleted,
    Purged,
    Ambiguous,
    AudioOff,
    NotIdentified,
}

struct Runner<'a, 'j> {
    job: &'j Job<'j>,
    ports: Ports<'a>,
    counts: Counts,
    entries: HashMap<u32, Entry>,
    flights: Vec<Flight>,
    /// The settled copies of each library track, for deciding it again when another arrives.
    resolved: HashMap<ContentHash, Vec<TrackRef>>,
    broken: Vec<(TrackRef, MissingReason)>,
    report: EnrichReport,
    playlists: PlaylistReport,
    tally: PlaylistTally,
    writes: &'j [PlannedPlaylist<'j>],
    /// Per write: the tracks it still waits for.
    waiting_on: Vec<HashSet<u32>>,
    /// Track id to the writes that list it.
    listed_in: HashMap<u32, Vec<usize>>,
}

impl<'a, 'j> Runner<'a, 'j> {
    fn new(job: &'j Job<'j>, ports: Ports<'a>, writes: &'j [PlannedPlaylist<'j>]) -> Self {
        let known: HashSet<u32> = job.tracks.iter().map(|t| t.rekordbox_id).collect();
        // A track the person left out is settled from the start: never visited, and a playlist
        // that lists it has its `# missing: … (excluded; …)` entry without waiting for it.
        let entries: HashMap<u32, Entry> = job
            .tracks
            .iter()
            .filter(|t| job.selection.excludes(t.rekordbox_id))
            .map(|t| (t.rekordbox_id, Entry::excluded(t.who.clone())))
            .collect();
        let mut listed_in: HashMap<u32, Vec<usize>> = HashMap::new();
        let waiting_on: Vec<HashSet<u32>> = writes
            .iter()
            .enumerate()
            .map(|(at, planned)| {
                // a track the stick does not have settles nothing: it is `Absent` from the start;
                // an excluded one is settled already
                let ids: HashSet<u32> = planned
                    .source
                    .track_ids
                    .iter()
                    .copied()
                    .filter(|id| known.contains(id) && !entries.contains_key(id))
                    .collect();
                for id in &ids {
                    listed_in.entry(*id).or_default().push(at);
                }
                ids
            })
            .collect();
        Self {
            job,
            ports,
            counts: Counts {
                excluded: entries.len(),
                ..Counts::default()
            },
            entries,
            flights: Vec::new(),
            resolved: HashMap::new(),
            broken: Vec::new(),
            report: EnrichReport::default(),
            playlists: PlaylistReport::default(),
            tally: PlaylistTally::default(),
            writes,
            waiting_on,
            listed_in,
        }
    }

    fn run(mut self) -> Summary {
        let cancelled = self.work().is_err();
        if self.job.selection.kinds().playlists {
            self.playlists.tally = Some(self.tally);
        }
        Summary {
            counts: self.counts,
            cancelled,
            broken: self.broken,
            entries: self.entries,
            report: self.report,
            playlists: self.playlists,
        }
    }

    fn work(&mut self) -> Result<(), Cancelled> {
        let by_id: HashMap<u32, &TrackRef> = self
            .job
            .tracks
            .iter()
            .map(|t| (t.rekordbox_id, t))
            .collect();
        let order: Vec<&TrackRef> = visit_order(
            self.job.selection,
            self.job.playlists,
            self.job.tracks.iter().map(|t| t.rekordbox_id),
        )
        .into_iter()
        .filter_map(|id| by_id.get(&id).copied())
        .collect();
        self.counts.total = order.len();
        self.counts.identifying = order.len();
        self.emit_counts();

        // playlists with nothing to wait for (all their tracks are absent from the stick)
        for at in 0..self.writes.len() {
            if self.waiting_on[at].is_empty() {
                self.write_playlist(at)?;
            }
        }

        // 1. Identify every visited track without reading it; then read the ones only a read
        //    can tell (and the probable ones, when the selection asks to check them).
        let mut found = Found::default();
        let mut reads: Vec<(&TrackRef, u64)> = Vec::new();
        let verify = self.job.selection.verify_probable;
        for track in order {
            self.check()?;
            let identified = self.retry(Subject::Track(track.clone()), |p| (p.identify)(track));
            match identified {
                Tried::Cancelled => return Err(Cancelled),
                Tried::Done(Identified::Unread { bytes }) => reads.push((track, bytes)),
                Tried::Done(Identified::Judged {
                    bucket: Bucket::Probable { .. },
                    bytes,
                }) if verify => reads.push((track, bytes)),
                Tried::Done(identified) => {
                    match &identified {
                        Identified::Judged {
                            bucket: Bucket::Probable { .. },
                            ..
                        } => self.counts.probable += 1,
                        Identified::Judged {
                            bucket: Bucket::Broken(_),
                            ..
                        }
                        | Identified::NotIdentified => {}
                        _ => self.counts.from_cache += 1,
                    }
                    self.counts.identifying -= 1;
                    self.take(track, identified, &mut found)?;
                }
                Tried::Broken(reason) => {
                    self.counts.identifying -= 1;
                    self.break_track(track, reason)?;
                }
            }
            self.emit_counts();
        }
        self.counts.to_read = reads.len();
        self.counts.bytes_to_read = reads.iter().map(|(_, bytes)| bytes).sum();
        self.emit_counts();
        let keep = Keep::of(self.job.selection);
        for (track, bytes) in reads {
            self.check()?;
            let fetched = self.transfer(track, |p| (p.fetch)(track, keep));
            self.counts.identifying -= 1;
            self.counts.read += 1;
            self.counts.bytes_read += bytes;
            match fetched {
                Tried::Cancelled => return Err(Cancelled),
                Tried::Broken(reason) => self.break_track(track, reason)?,
                Tried::Done(identified) => {
                    match &identified {
                        Identified::Judged { bucket, .. } if bucket.copies() => {
                            self.counts.kept += 1;
                        }
                        Identified::Judged {
                            bucket: Bucket::Broken(_),
                            ..
                        } => {}
                        _ => self.counts.discarded += 1,
                    }
                    self.take(track, identified, &mut found)?;
                }
            }
            self.emit_counts();
        }
        let Found {
            groups,
            copying,
            in_flight,
        } = found;

        // 2. The tracks the library has: each library track decided once, from all its copies.
        for (entity, tracks) in groups {
            self.check()?;
            self.apply_entity(&entity, &tracks)?;
        }

        // 3. Files that are in the library already, still converting: wait for them.
        for (track, ticket, content) in in_flight {
            self.join(content, Some(ticket), vec![track]);
        }

        // 4. The audio the library lacks.
        let judged: Vec<Judged> = self
            .job
            .tracks
            .iter()
            .filter_map(|t| copying.get(&t.rekordbox_id).map(|(j, _)| j.clone()))
            .collect();
        if !self.job.selection.kinds().audio {
            for Judged { track, bucket } in &judged {
                let reason = bucket
                    .missing_reason()
                    .unwrap_or(MissingReason::NotInLibrary);
                self.settle(
                    track,
                    Entry::Missing {
                        who: track.who.clone(),
                        reason,
                    },
                    Settled::AudioOff,
                )?;
            }
        } else {
            self.send_all(&judged, &copying)?;
        }
        (self.ports.progress)(Event::AllSent);

        // 5. Wait for the conversions.
        let mut backoff = Backoff::new();
        while !self.flights.is_empty() {
            self.check()?;
            if self.poll_once()? {
                backoff.reset();
            } else {
                let wait = backoff.wait();
                (self.ports.sleep)(wait);
            }
        }
        Ok(())
    }

    /// Send each file once, in the order the selection brings them: `ladder::copy_set` decides
    /// which tracks bring a file, and the tracks that are the same file wait with it.
    fn send_all(
        &mut self,
        judged: &[Judged],
        copying: &HashMap<u32, (Judged, u64)>,
    ) -> Result<(), Cancelled> {
        let to_send = copy_set(self.job.selection, self.job.playlists, judged);
        let sending: HashSet<u32> = to_send.iter().map(|t| t.rekordbox_id).collect();
        let content_of = |judged: &Judged| judged.bucket.hashes().map(|h| h.content.clone());
        let mut twins: HashMap<ContentHash, Vec<TrackRef>> = HashMap::new();
        for j in judged
            .iter()
            .filter(|j| !sending.contains(&j.track.rekordbox_id))
        {
            if let Some(content) = content_of(j) {
                twins.entry(content).or_default().push(j.track.clone());
            }
        }
        for rep in to_send {
            self.check()?;
            let (this, bytes) = &copying[&rep.rekordbox_id];
            let Some(hashes) = this.bucket.hashes().cloned() else {
                continue;
            };
            let mut tracks = vec![rep.clone()];
            tracks.extend(twins.remove(&hashes.content).unwrap_or_default());
            if self.flights.iter().any(|f| f.content == hashes.content) {
                // a run before this one sent it: no second copy
                self.join(hashes.content.clone(), None, tracks);
                continue;
            }
            self.counts.bytes_total += bytes;
            self.counts.sending = 1;
            self.emit_counts();
            let sent = self.send(&rep, &hashes);
            self.counts.sending = 0;
            match sent {
                Tried::Done(ticket) => {
                    self.counts.bytes_sent += ticket.bytes;
                    self.join(hashes.content.clone(), Some(ticket), tracks);
                }
                Tried::Broken(reason) => {
                    for track in &tracks {
                        self.break_track(track, reason.clone())?;
                    }
                }
                Tried::Cancelled => return Err(Cancelled),
            }
            self.poll_once()?;
        }
        Ok(())
    }

    /// Where an identified track goes: a library track's group, the files to copy, the files
    /// converting from an earlier run, or settled now.
    fn take(
        &mut self,
        track: &TrackRef,
        identified: Identified,
        found: &mut Found,
    ) -> Result<(), Cancelled> {
        let (bucket, bytes) = match identified {
            Identified::InFlight { ticket, content } => {
                found.in_flight.push((track.clone(), ticket, content));
                return Ok(());
            }
            Identified::Judged { bucket, bytes } => (bucket, bytes),
            Identified::NotIdentified => {
                return self.settle(
                    track,
                    Entry::Missing {
                        who: track.who.clone(),
                        reason: MissingReason::NotInLibrary,
                    },
                    Settled::NotIdentified,
                );
            }
            // (a fetch never answers unread; a host that does has the file broken, not lost)
            Identified::Unread { .. } => {
                return self.break_track(track, MissingReason::Unreadable);
            }
        };
        match &bucket {
            Bucket::SameFile { entity, .. }
            | Bucket::SameAudio { entity, .. }
            | Bucket::SameTrack { entity }
            | Bucket::Probable { entity } => {
                match found.groups.iter_mut().find(|(known, _)| known == entity) {
                    Some((_, tracks)) => tracks.push(track.clone()),
                    None => found.groups.push((entity.clone(), vec![track.clone()])),
                }
            }
            Bucket::Broken(reason) => self.break_track(track, reason.clone())?,
            Bucket::Ambiguous { candidates } => self.settle(
                track,
                Entry::Ambiguous {
                    who: track.who.clone(),
                    candidates: candidates.clone(),
                },
                Settled::Ambiguous,
            )?,
            Bucket::Skipped(skip) => self.settle(
                track,
                Entry::Missing {
                    who: track.who.clone(),
                    reason: (*skip).into(),
                },
                match skip {
                    rekordbox_import_report::SkipKind::Deleted => Settled::Deleted,
                    rekordbox_import_report::SkipKind::Purged => Settled::Purged,
                },
            )?,
            Bucket::New { .. } | Bucket::Restore { .. } => {
                found.copying.insert(
                    track.rekordbox_id,
                    (
                        Judged {
                            track: track.clone(),
                            bucket,
                        },
                        bytes,
                    ),
                );
            }
        }
        Ok(())
    }

    fn check(&self) -> Result<(), Cancelled> {
        if (self.ports.cancelled)() {
            Err(Cancelled)
        } else {
            Ok(())
        }
    }

    fn emit(&mut self, event: Event) {
        (self.ports.progress)(event);
    }

    fn emit_counts(&mut self) {
        let counts = self.counts;
        self.emit(Event::Counts(counts));
    }

    /// `op`, again and again with the backoff while it fails transiently.
    fn retry<T, E>(
        &mut self,
        subject: Subject,
        mut op: impl FnMut(&mut Ports<'a>) -> Result<T, Failure<E>>,
    ) -> Tried<T, E> {
        let mut backoff = Backoff::new();
        let mut attempt = 0;
        loop {
            if (self.ports.cancelled)() {
                return Tried::Cancelled;
            }
            match op(&mut self.ports) {
                Ok(done) => return Tried::Done(done),
                Err(Failure::Broken(reason)) => return Tried::Broken(reason),
                Err(Failure::Transient(cause)) => {
                    attempt += 1;
                    self.emit(Event::Retrying {
                        subject: subject.clone(),
                        attempt,
                        cause: RetryCause::Io(cause),
                    });
                    let wait = backoff.wait();
                    (self.ports.sleep)(wait);
                }
            }
        }
    }

    /// Send the file (see [`Self::transfer`]).
    fn send(&mut self, track: &TrackRef, hashes: &Hashes) -> Tried<Ticket> {
        self.transfer(track, |p| (p.send)(track, hashes))
    }

    /// A port that reads the stick file (a send, a fetch): transient failures and a node out of
    /// room back off; a read that does not hash to what it should is read again at once, up to
    /// [`MISMATCH_READS`] times.
    fn transfer<T>(
        &mut self,
        track: &TrackRef,
        mut op: impl FnMut(&mut Ports<'a>) -> Result<T, SendError>,
    ) -> Tried<T> {
        let mut backoff = Backoff::new();
        let (mut attempt, mut mismatches) = (0, 0);
        loop {
            if (self.ports.cancelled)() {
                return Tried::Cancelled;
            }
            let (cause, wait) = match op(&mut self.ports) {
                Ok(done) => return Tried::Done(done),
                Err(SendError::Failed(Failure::Broken(reason))) => return Tried::Broken(reason),
                Err(SendError::Failed(Failure::Transient(cause))) => {
                    (RetryCause::Io(cause), Some(backoff.wait()))
                }
                Err(SendError::NoSpace) => (RetryCause::NoSpace, Some(backoff.wait())),
                Err(SendError::Mismatch) => {
                    mismatches += 1;
                    if mismatches >= MISMATCH_READS {
                        return Tried::Broken(MissingReason::HashMismatch);
                    }
                    (
                        RetryCause::HashMismatch {
                            read: mismatches,
                            of: MISMATCH_READS,
                        },
                        None,
                    )
                }
            };
            attempt += 1;
            self.emit(Event::Retrying {
                subject: Subject::Track(track.clone()),
                attempt,
                cause,
            });
            if let Some(wait) = wait {
                (self.ports.sleep)(wait);
            }
        }
    }

    /// `tracks` wait for the conversion of the file with this `content`, joining the flight it
    /// has (one flight per content hash).
    fn join(&mut self, content: ContentHash, ticket: Option<Ticket>, tracks: Vec<TrackRef>) {
        self.counts.converting += tracks.len();
        match self.flights.iter_mut().find(|f| f.content == content) {
            Some(flight) => flight.tracks.extend(tracks),
            None => {
                if let Some(ticket) = ticket {
                    self.flights.push(Flight {
                        content,
                        ticket,
                        tracks,
                        attempts: 0,
                    });
                }
            }
        }
        self.emit_counts();
    }

    /// Ask the library about every file in flight once. True when one of them settled.
    fn poll_once(&mut self) -> Result<bool, Cancelled> {
        let mut progressed = false;
        let mut at = 0;
        while at < self.flights.len() {
            let ticket = self.flights[at].ticket.clone();
            let answer = (self.ports.status)(&ticket);
            let waiting = |runner: &mut Self, at: usize, cause: RetryCause| {
                let flight = &mut runner.flights[at];
                flight.attempts += 1;
                let (subject, attempt) =
                    (Subject::Track(flight.tracks[0].clone()), flight.attempts);
                runner.emit(Event::Retrying {
                    subject,
                    attempt,
                    cause,
                });
            };
            let verdict = match answer {
                Ok(Conversion::Converting) => None,
                Ok(Conversion::Retrying(cause)) => {
                    waiting(self, at, RetryCause::Conversion(cause));
                    None
                }
                Err(Failure::Transient(cause)) => {
                    waiting(self, at, RetryCause::Io(cause));
                    None
                }
                Ok(Conversion::Done(entity)) => Some(Ok(entity)),
                Ok(Conversion::Failed(reason)) | Err(Failure::Broken(reason)) => Some(Err(reason)),
            };
            let Some(verdict) = verdict else {
                at += 1;
                continue;
            };
            // cancelled before the flight leaves the counts: its tracks stay counted as converting
            self.check()?;
            let flight = self.flights.remove(at);
            progressed = true;
            self.counts.converting -= flight.tracks.len();
            match verdict {
                Ok(entity) => {
                    // the library track again, over every copy of it that is settled
                    self.apply_entity(&entity, &flight.tracks)?;
                }
                Err(reason) => {
                    for track in &flight.tracks {
                        self.break_track(track, reason.clone())?;
                    }
                }
            }
        }
        Ok(progressed)
    }

    /// Decide the library track `entity` from its `fresh` copies and the ones already settled,
    /// and settle the fresh ones with the result. A report that says a fact could not be
    /// written because the library was unreachable is a transient failure: the whole library
    /// track is applied again.
    fn apply_entity(&mut self, entity: &ContentHash, fresh: &[TrackRef]) -> Result<(), Cancelled> {
        let mut earlier = EnrichReport::default();
        let settled_copies = self.resolved.get(entity).cloned().unwrap_or_default();
        let settled: Vec<&TrackRef> = settled_copies.iter().collect();
        let fresh_refs: Vec<&TrackRef> = fresh.iter().collect();
        let outcome = self.retry(Subject::Track(fresh[0].clone()), |p| {
            let report = (p.apply)(entity, &settled, &fresh_refs)?;
            match report.write_failure().map(str::to_string) {
                Some(cause) => {
                    earlier.absorb(report);
                    Err(Failure::Transient(cause))
                }
                None => Ok(report),
            }
        });
        match outcome {
            Tried::Done(report) => {
                self.report.absorb(report.after_attempt(earlier));
                self.resolved
                    .entry(entity.clone())
                    .or_default()
                    .extend(fresh.iter().cloned());
                for track in fresh {
                    self.settle(track, Entry::Track(entity.clone()), Settled::Applied)?;
                }
                Ok(())
            }
            Tried::Broken(reason) => {
                for track in fresh {
                    self.break_track(track, reason.clone())?;
                }
                Ok(())
            }
            Tried::Cancelled => Err(Cancelled),
        }
    }

    fn break_track(&mut self, track: &TrackRef, reason: MissingReason) -> Result<(), Cancelled> {
        self.broken.push((track.clone(), reason.clone()));
        self.emit(Event::Broken {
            track: track.clone(),
            reason: reason.clone(),
        });
        self.settle(
            track,
            Entry::Missing {
                who: track.who.clone(),
                reason,
            },
            Settled::Broken,
        )
    }

    /// The track is done with: count it, and write the playlists that were waiting for it alone.
    fn settle(&mut self, track: &TrackRef, entry: Entry, how: Settled) -> Result<(), Cancelled> {
        let counts = &mut self.counts;
        match how {
            Settled::Applied => counts.applied += 1,
            Settled::Broken => counts.broken += 1,
            Settled::Deleted => counts.left_out.deleted += 1,
            Settled::Purged => counts.left_out.purged += 1,
            Settled::Ambiguous => counts.left_out.ambiguous += 1,
            Settled::AudioOff => counts.left_out.audio_off += 1,
            Settled::NotIdentified => counts.left_out.not_identified += 1,
        }
        self.entries.insert(track.rekordbox_id, entry);
        self.emit_counts();
        let id = track.rekordbox_id;
        let ready: Vec<usize> = self
            .listed_in
            .get(&id)
            .into_iter()
            .flatten()
            .copied()
            .filter(|at| {
                self.waiting_on[*at].remove(&id);
                self.waiting_on[*at].is_empty()
            })
            .collect();
        for at in ready {
            self.write_playlist(at)?;
        }
        Ok(())
    }

    fn write_playlist(&mut self, at: usize) -> Result<(), Cancelled> {
        let writes = self.writes;
        let (source, target) = (writes[at].source, &writes[at].target);
        let nobody = Entries::new(&[], &[], &[]);
        let entries: Vec<Entry> = source
            .track_ids
            .iter()
            .map(|id| {
                self.entries
                    .get(id)
                    .cloned()
                    // a track the stick does not have
                    .unwrap_or_else(|| nobody.entry(*id))
            })
            .collect();
        let (tracks, missing) = report::counts(&entries);
        let unresolved = report::unresolved(&source.name, &entries);
        let name = target.name().as_str().to_string();
        let write = PlaylistWrite {
            target,
            from: &source.name,
            entries,
        };
        match self.retry(Subject::Playlist(name.clone()), |p| {
            (p.write_playlist)(&write)
        }) {
            Tried::Done(created) => {
                self.tally.written += 1;
                self.tally.replaced += usize::from(!created);
                self.playlists.changes.push(PlaylistChange {
                    name: name.clone(),
                    from: Some(source.name.clone()),
                    tracks,
                    replaces: Some(!created),
                    missing,
                });
                self.playlists.unresolved.extend(unresolved);
                self.emit(Event::PlaylistWritten { name, missing });
                Ok(())
            }
            Tried::Broken(error) => {
                self.tally.failed += 1;
                self.report.warnings.push(Warning {
                    track: None,
                    kind: WarningKind::PlaylistWriteFailed {
                        playlist: name.clone(),
                        error: error.clone(),
                    },
                });
                self.emit(Event::PlaylistFailed { name, error });
                Ok(())
            }
            Tried::Cancelled => Err(Cancelled),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ladder::{classify, L0Facts, Stat};
    use crate::precision::ImportInput;
    use crate::test_support::FakeLibrary;
    use library_scan::test_support::hashes;
    use library_scan::Outcome;
    use music_facts::MusicValue;
    use pretty_assertions::assert_eq;
    use rekordbox_import_report::{ChangeAction, Kinds, Orphaned, PlaylistSelection};
    use rekordbox_xml::xml::TempoSet;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    fn entity(c: char) -> ContentHash {
        ContentHash::new(format!("sha256:{}", c.to_string().repeat(64)))
    }

    fn track(id: u32) -> TrackRef {
        TrackRef {
            who: format!("T{id}"),
            artist: None,
            title: format!("T{id}"),
            rekordbox_id: id,
            location: format!("/Contents/{id}.aiff"),
        }
    }

    fn playlist(name: &str, ids: &[u32]) -> RekordboxPlaylist {
        RekordboxPlaylist {
            name: name.to_string(),
            path: vec![name.to_string()],
            track_ids: ids.to_vec(),
        }
    }

    fn selection(audio: bool, playlists: bool) -> Selection {
        Selection {
            playlists: PlaylistSelection::default(),
            orphaned: Orphaned::All,
            mode: rekordbox_import_report::Mode::Import(Kinds {
                audio,
                playlists,
                ..Kinds::default()
            }),
            ..Selection::default()
        }
    }

    /// The library and the stick, in memory, as the ports see them.
    #[derive(Default)]
    struct World {
        /// What each file (by location) is to the library.
        library: RefCell<HashMap<String, Outcome>>,
        stat: RefCell<HashMap<String, Stat>>,
        /// Files handed over and not yet in the library, with their content.
        inflight: RefCell<HashMap<String, ContentHash>>,
        sends: RefCell<Vec<String>>,
        send_script: RefCell<HashMap<String, VecDeque<SendError>>>,
        /// Files identify cannot tell without a read (no cached hashes), by location.
        unread: RefCell<HashSet<String>>,
        /// Files identify finds probable, as the library track they probably are.
        probable: RefCell<HashMap<String, ContentHash>>,
        /// The files fetched (read), in order, and what a fetch of one answers first.
        fetches: RefCell<Vec<String>>,
        fetch_script: RefCell<HashMap<String, VecDeque<SendError>>>,
        status_script: RefCell<HashMap<String, VecDeque<Conversion>>>,
        /// What a send turns into when its conversion is `Done`.
        entities: RefCell<HashMap<String, ContentHash>>,
        apply_script: RefCell<VecDeque<Result<EnrichReport, Failure>>>,
        write_script: RefCell<VecDeque<Failure<String>>>,
        /// Everything that happened, in order.
        log: RefCell<Vec<String>>,
        sleeps: RefCell<Vec<Duration>>,
        events: RefCell<Vec<Event>>,
        playlists: RefCell<Vec<(String, Vec<Entry>)>>,
    }

    impl World {
        fn new_file(&self, id: u32, content: u8) {
            let t = track(id);
            self.library.borrow_mut().insert(
                t.location.clone(),
                Outcome::New {
                    hashes: hashes(content),
                },
            );
            self.stat
                .borrow_mut()
                .insert(t.location, Stat::Present { bytes: 100 });
            self.entities
                .borrow_mut()
                .insert(track(id).location, entity((b'a' + id as u8) as char));
        }

        /// The library has the file already, as `entity`.
        fn have(&self, id: u32, entity: ContentHash) {
            let t = track(id);
            self.library.borrow_mut().insert(
                t.location.clone(),
                Outcome::Have {
                    converted: false,
                    entity,
                },
            );
            self.stat
                .borrow_mut()
                .insert(t.location, Stat::Present { bytes: 10 });
        }

        fn run(&self, job: &Job<'_>, cancel: &dyn Fn() -> bool) -> Summary {
            let mut apply = |entity: &ContentHash, settled: &[&TrackRef], fresh: &[&TrackRef]| {
                if let Some(scripted) = self.apply_script.borrow_mut().pop_front() {
                    return scripted;
                }
                let ids = |copies: &[&TrackRef]| {
                    let ids: Vec<String> =
                        copies.iter().map(|t| t.rekordbox_id.to_string()).collect();
                    ids.join(",")
                };
                // `[fresh]`, or `[settled|fresh]` when the track was applied before
                let who = if settled.is_empty() {
                    ids(fresh)
                } else {
                    format!("{}|{}", ids(settled), ids(fresh))
                };
                self.log
                    .borrow_mut()
                    .push(format!("apply {} [{who}]", &entity.as_str()[7..8]));
                Ok(EnrichReport::default())
            };
            self.run_with(job, cancel, &mut apply)
        }

        fn run_with(
            &self,
            job: &Job<'_>,
            cancel: &dyn Fn() -> bool,
            apply: &mut ApplyPort<'_>,
        ) -> Summary {
            let judged = |t: &TrackRef| {
                let stat = self.stat.borrow().get(&t.location).copied().unwrap();
                let outcome = self.library.borrow().get(&t.location).cloned().unwrap();
                let bucket = classify(&L0Facts::unprobed(stat), Some(&outcome)).unwrap();
                let bytes = match stat {
                    Stat::Present { bytes } => bytes,
                    _ => 0,
                };
                Identified::Judged { bucket, bytes }
            };
            let mut fetch = |t: &TrackRef, _: Keep| {
                if let Some(error) = self
                    .fetch_script
                    .borrow_mut()
                    .get_mut(&t.location)
                    .and_then(VecDeque::pop_front)
                {
                    return Err(error);
                }
                self.fetches.borrow_mut().push(t.location.clone());
                self.log
                    .borrow_mut()
                    .push(format!("fetch {}", t.rekordbox_id));
                Ok(judged(t))
            };
            let mut identify = |t: &TrackRef| {
                if let Some(entity) = self.probable.borrow().get(&t.location) {
                    return Ok(Identified::Judged {
                        bucket: Bucket::Probable {
                            entity: entity.clone(),
                        },
                        bytes: 100,
                    });
                }
                if self.unread.borrow().contains(&t.location) {
                    return Ok(Identified::Unread { bytes: 100 });
                }
                if let Some(content) = self.inflight.borrow().get(&t.location) {
                    return Ok(Identified::InFlight {
                        ticket: Ticket {
                            id: TicketId(t.location.clone()),
                            bytes: 100,
                        },
                        content: content.clone(),
                    });
                }
                Ok(judged(t))
            };
            let mut send = |t: &TrackRef, h: &Hashes| {
                if let Some(error) = self
                    .send_script
                    .borrow_mut()
                    .get_mut(&t.location)
                    .and_then(VecDeque::pop_front)
                {
                    return Err(error);
                }
                self.sends.borrow_mut().push(t.location.clone());
                self.log
                    .borrow_mut()
                    .push(format!("send {}", t.rekordbox_id));
                self.inflight
                    .borrow_mut()
                    .insert(t.location.clone(), h.content.clone());
                Ok(Ticket {
                    id: TicketId(t.location.clone()),
                    bytes: 100,
                })
            };
            let mut status = |ticket: &Ticket| {
                let scripted = self
                    .status_script
                    .borrow_mut()
                    .get_mut(&ticket.id.0)
                    .and_then(VecDeque::pop_front);
                let answer = scripted.unwrap_or_else(|| {
                    Conversion::Done(self.entities.borrow()[&ticket.id.0].clone())
                });
                if let Conversion::Done(entity) = &answer {
                    self.inflight.borrow_mut().remove(&ticket.id.0);
                    self.library.borrow_mut().insert(
                        ticket.id.0.clone(),
                        Outcome::Have {
                            converted: false,
                            entity: entity.clone(),
                        },
                    );
                }
                Ok(answer)
            };
            let mut write = |w: &PlaylistWrite<'_>| {
                if let Some(failure) = self.write_script.borrow_mut().pop_front() {
                    return Err(failure);
                }
                self.log
                    .borrow_mut()
                    .push(format!("write {}", w.target.name().as_str()));
                self.playlists
                    .borrow_mut()
                    .push((w.target.name().as_str().to_string(), w.entries.clone()));
                Ok(true)
            };
            let mut sleep = |d| self.sleeps.borrow_mut().push(d);
            let mut progress = |e| self.events.borrow_mut().push(e);
            run(
                job,
                Ports {
                    identify: &mut identify,
                    fetch: &mut fetch,
                    send: &mut send,
                    status: &mut status,
                    apply,
                    write_playlist: &mut write,
                    cancelled: cancel,
                    sleep: &mut sleep,
                    progress: &mut progress,
                },
            )
        }

        fn log(&self) -> Vec<String> {
            self.log.borrow().clone()
        }

        fn retries(&self) -> Vec<(u32, RetryCause)> {
            self.events
                .borrow()
                .iter()
                .filter_map(|e| match e {
                    Event::Retrying { attempt, cause, .. } => Some((*attempt, cause.clone())),
                    _ => None,
                })
                .collect()
        }
    }

    fn never() -> bool {
        false
    }

    fn secs(waits: &[u64]) -> Vec<Duration> {
        waits.iter().map(|s| Duration::from_secs(*s)).collect()
    }

    /// One new file as track 1, and what it takes to run a job over it.
    fn one_file() -> (World, Vec<TrackRef>, Selection) {
        let world = World::default();
        world.new_file(1, 1);
        (world, vec![track(1)], selection(true, true))
    }

    macro_rules! job {
        ($selection:expr, $lists:expr, $tracks:expr) => {
            Job {
                selection: &$selection,
                playlists: &$lists,
                tracks: &$tracks,
            }
        };
    }

    #[test]
    fn the_report_of_a_run_counts_applied_ambiguous_and_unmatched_and_lists_a_late_conflict() {
        let rb = |id: u32| RekordboxTrack {
            track_id: id,
            name: format!("T{id}"),
            ..RekordboxTrack::default()
        };
        let collection = [rb(1), rb(2), rb(3), rb(4)];
        let collection: Vec<&RekordboxTrack> = collection.iter().collect();
        let refs: Vec<TrackRef> = collection.iter().map(|t| report::track_ref(t)).collect();
        let conflict = |id: u32| Change::Grid {
            track: refs[id as usize - 1].clone(),
            entity: entity('a').as_str().to_string(),
            action: ChangeAction::Conflict,
            old: None,
            new: None,
            via: None,
            why: rekordbox_import_report::ChangeWhy::CopiesDisagree { copies: 2 },
        };
        let summary = Summary {
            counts: Counts {
                total: 4,
                applied: 1,
                broken: 1,
                left_out: LeftOut {
                    ambiguous: 1,
                    audio_off: 1,
                    ..LeftOut::default()
                },
                ..Counts::default()
            },
            cancelled: false,
            broken: vec![(refs[3].clone(), MissingReason::NotInLibrary)],
            entries: HashMap::from([
                (1, Entry::Track(entity('a'))),
                (
                    2,
                    Entry::Ambiguous {
                        who: "T2".into(),
                        candidates: vec![entity('b'), entity('c')],
                    },
                ),
                (
                    3,
                    Entry::Missing {
                        who: "T3".into(),
                        reason: MissingReason::NotInLibrary,
                    },
                ),
                // broken, though worded "not in library": not an unmatched track
                (
                    4,
                    Entry::Missing {
                        who: "T4".into(),
                        reason: MissingReason::NotInLibrary,
                    },
                ),
            ]),
            report: EnrichReport {
                changes: vec![conflict(1), conflict(1)],
                ..EnrichReport::default()
            },
            playlists: PlaylistReport::default(),
        };
        let energy = EnergyReport {
            tally: rekordbox_import_report::EnergyTally {
                applied: 1,
                ..Default::default()
            },
            ..EnergyReport::default()
        };

        let report = summary.import_report(&collection, Some(energy));

        assert_eq!(
            report.matches,
            MatchCounts {
                matched: 1,
                ambiguous: 1,
                unmatched: 1,
                grid_conflicts: 1,
                ..MatchCounts::default()
            }
        );
        assert_eq!(
            report.problems,
            [
                Problem::Ambiguous {
                    track: refs[1].clone(),
                    candidates: vec![entity('b').as_str().into(), entity('c').as_str().into()],
                },
                Problem::Unmatched {
                    track: refs[2].clone()
                },
                Problem::GridConflict {
                    track: refs[0].clone()
                },
            ]
        );
        assert_eq!(report.facts.unwrap().energy.applied, 1);
        assert!(!report.dry_run);
    }

    /// A stick track whose beats change tempo: a variable copy.
    fn variable_copy(id: u32) -> RekordboxTrack {
        use rekordbox_xml::xml::{GridEvidence, StickBeat};
        let beat = |time_ms, bar_position, tempo_centi| StickBeat {
            time_ms,
            bar_position,
            tempo_centi,
        };
        RekordboxTrack {
            track_id: id,
            name: format!("T{id}"),
            tempo: GridEvidence::Beats(vec![beat(0, 1, 12_000), beat(500, 2, 13_000)]),
            ..RekordboxTrack::default()
        }
    }

    /// Library tracks `a` (two variable copies), `b` (one variable copy), `c` (two copies that
    /// disagree) and `d` (a new grid): six stick tracks and four library tracks.
    fn mixed_run(rows: Vec<rekordbox_import_report::GridRow>) -> (Summary, Vec<RekordboxTrack>) {
        let collection: Vec<RekordboxTrack> = (1..=6).map(variable_copy).collect();
        let entities = [('a', 1), ('a', 2), ('b', 3), ('c', 4), ('c', 5), ('d', 6)];
        let summary = Summary {
            counts: Counts::default(),
            cancelled: false,
            broken: Vec::new(),
            entries: entities
                .iter()
                .map(|&(e, id)| (id, Entry::Track(entity(e))))
                .collect(),
            report: EnrichReport {
                grid_rows: rows,
                ..EnrichReport::default()
            },
            playlists: PlaylistReport::default(),
        };
        (summary, collection)
    }

    fn grid_row(
        track: &RekordboxTrack,
        verdict: rekordbox_import_report::GridVerdict,
    ) -> rekordbox_import_report::GridRow {
        rekordbox_import_report::GridRow {
            track: report::track_ref(track),
            verdict,
            old: None,
            new: None,
            drift_ms: None,
            user_grid: false,
            cues_on_beat: 0,
            cue_shift_ms: 0,
            beat_base_shift: None,
            user_cues_on_beat: None,
            note: None,
        }
    }

    /// The grids-only re-read has a verdict for each library track, and the console's counts of
    /// variable tempos and conflicts are those verdicts, as many as the report file's rows say.
    #[test]
    fn the_counts_of_a_grids_only_run_are_the_verdicts_of_its_rows() {
        use rekordbox_import_report::GridVerdict::{Conflict, New, NowVariable};
        let (mut summary, collection) = mixed_run(Vec::new());
        summary.report.grid_rows = vec![
            grid_row(&collection[0], NowVariable),
            grid_row(&collection[2], NowVariable),
            grid_row(&collection[3], Conflict),
            grid_row(&collection[5], New),
        ];
        let collection: Vec<&RekordboxTrack> = collection.iter().collect();

        let report = summary.import_report(&collection, None);

        let tsv = crate::report::grid_report_tsv(&summary.report.grid_rows);
        let in_tsv = |case: &str| {
            tsv.lines()
                .skip(1)
                .filter(|line| line.split('\t').nth(2) == Some(case))
                .count()
        };
        assert_eq!(in_tsv("NowVariable"), 2);
        assert_eq!(in_tsv("Conflict"), 1);
        assert_eq!(
            (
                report.matches.variable_tempos,
                report.matches.grid_conflicts
            ),
            (in_tsv("NowVariable"), in_tsv("Conflict")),
            "the console says what the report file lists"
        );
    }

    /// An import counts a library track once however many of its copies are variable, as it
    /// counts a conflict: both counts are of library tracks.
    #[test]
    fn an_imports_variable_tempos_are_library_tracks_not_copies() {
        let (summary, collection) = mixed_run(Vec::new());
        let collection: Vec<&RekordboxTrack> = collection.iter().collect();

        let report = summary.import_report(&collection, None);

        // Library tracks a, b, c and d each have a variable copy.
        assert_eq!(report.matches.variable_tempos, 4);
        assert_eq!(report.matches.grid_conflicts, 0);
    }

    #[test]
    fn the_backoff_doubles_from_two_seconds_to_sixty_and_stays() {
        let mut backoff = Backoff::new();
        let waits: Vec<Duration> = (0..8).map(|_| backoff.wait()).collect();
        assert_eq!(waits, secs(&[2, 4, 8, 16, 32, 60, 60, 60]));
        backoff.reset();
        assert_eq!(backoff.wait(), Duration::from_secs(2));
    }

    #[test]
    fn a_new_file_is_sent_converted_and_applied_once() {
        let (world, tracks, selection) = one_file();
        let summary = world.run(&job!(selection, [], tracks), &never);
        // the converted file is decided as a library track: the entity is 'b' (id 1)
        assert_eq!(world.log(), ["send 1", "apply b [1]"]);
        assert_eq!(summary.counts.applied, 1);
        assert_eq!(summary.counts.bytes_total, 100);
        assert_eq!(summary.counts.bytes_sent, 100);
        assert!(!summary.cancelled);
        assert!(summary.broken.is_empty());
        assert_eq!(summary.entries[&1], Entry::Track(entity('b')));
        assert!(world.events.borrow().contains(&Event::AllSent));
    }

    /// Three files: 1 new and unread, 2 the library's and unread, 3 probably the library's
    /// track `m`.
    fn three_tiers() -> (World, Vec<TrackRef>) {
        let world = World::default();
        world.new_file(1, 1);
        world.have(2, entity('h'));
        world.new_file(3, 3);
        for id in [1, 2] {
            world.unread.borrow_mut().insert(track(id).location);
        }
        world
            .probable
            .borrow_mut()
            .insert(track(3).location, entity('m'));
        (world, (1..=3).map(track).collect())
    }

    #[test]
    fn a_probable_track_is_applied_unread_and_only_unread_files_are_fetched() {
        let (world, tracks) = three_tiers();
        let selection = selection(true, false);
        let summary = world.run(&job!(selection, [], tracks), &never);

        assert_eq!(
            *world.fetches.borrow(),
            [track(1).location, track(2).location],
            "the probable file is never read"
        );
        assert_eq!(*world.sends.borrow(), [track(1).location]);
        assert!(world.log().contains(&"apply m [3]".to_string()));
        assert!(world.log().contains(&"apply h [2]".to_string()));
        assert_eq!(summary.entries[&3], Entry::Track(entity('m')));
        let c = summary.counts;
        assert_eq!(
            (
                c.probable,
                c.from_cache,
                c.to_read,
                c.read,
                c.kept,
                c.discarded
            ),
            (1, 0, 2, 2, 1, 1)
        );
        assert_eq!((c.bytes_to_read, c.bytes_read), (200, 200));
        assert_eq!((c.identifying, c.applied), (0, 3));
    }

    #[test]
    fn every_identify_comes_before_the_first_fetch_so_the_reads_are_counted_up_front() {
        let (world, tracks) = three_tiers();
        let selection = selection(true, false);
        world.run(&job!(selection, [], tracks), &never);
        let counts: Vec<Counts> = world
            .events
            .borrow()
            .iter()
            .filter_map(|e| match e {
                Event::Counts(c) => Some(*c),
                _ => None,
            })
            .collect();
        let first_read = counts.iter().position(|c| c.read == 1).unwrap();
        assert!(counts[..first_read]
            .iter()
            .any(|c| c.to_read == 2 && c.read == 0));
        assert!(counts[first_read..].iter().all(|c| c.to_read == 2));
    }

    #[test]
    fn checking_the_probable_tracks_too_reads_them_like_any_other() {
        let (world, tracks) = three_tiers();
        let selection = Selection {
            verify_probable: true,
            ..selection(true, false)
        };
        let summary = world.run(&job!(selection, [], tracks), &never);
        assert_eq!(
            *world.fetches.borrow(),
            [track(1).location, track(2).location, track(3).location]
        );
        // read, 3 is new to the library after all: it is brought in
        assert_eq!(
            *world.sends.borrow(),
            [track(1).location, track(3).location]
        );
        let c = summary.counts;
        assert_eq!((c.probable, c.to_read, c.kept, c.discarded), (0, 3, 2, 1));
    }

    #[test]
    fn a_file_cached_already_is_never_fetched_and_counts_as_from_the_cache() {
        let (world, tracks, selection) = one_file();
        let summary = world.run(&job!(selection, [], tracks), &never);
        assert!(world.fetches.borrow().is_empty());
        assert_eq!((summary.counts.from_cache, summary.counts.to_read), (1, 0));
    }

    #[test]
    fn a_fetch_that_never_reads_as_its_own_hash_is_broken_after_three_reads() {
        let (world, tracks) = three_tiers();
        world.fetch_script.borrow_mut().insert(
            track(1).location,
            (0..3).map(|_| SendError::Mismatch).collect(),
        );
        let selection = selection(true, false);
        let summary = world.run(&job!(selection, [], tracks), &never);
        assert_eq!(summary.broken, [(track(1), MissingReason::HashMismatch)]);
        assert!(world.sends.borrow().is_empty());
        assert!(
            world.sleeps.borrow().is_empty(),
            "a mismatch is read again at once"
        );
    }

    #[test]
    fn a_node_without_room_for_a_fetch_is_waited_for() {
        let (world, tracks) = three_tiers();
        world
            .fetch_script
            .borrow_mut()
            .insert(track(1).location, VecDeque::from([SendError::NoSpace]));
        let selection = selection(true, false);
        let summary = world.run(&job!(selection, [], tracks), &never);
        assert_eq!(world.retries(), [(1, RetryCause::NoSpace)]);
        assert_eq!(summary.counts.applied, 3);
    }

    #[test]
    fn a_cancel_between_fetches_stops_reading_and_sends_nothing() {
        let (world, tracks) = three_tiers();
        let selection = selection(true, false);
        let after_one_fetch = || !world.fetches.borrow().is_empty();
        let summary = world.run(&job!(selection, [], tracks), &after_one_fetch);
        assert!(summary.cancelled);
        assert_eq!(world.fetches.borrow().len(), 1);
        assert!(world.sends.borrow().is_empty());
    }

    #[test]
    fn an_interrupted_send_backs_off_two_four_seconds_and_then_succeeds() {
        let (world, tracks, selection) = one_file();
        world.send_script.borrow_mut().insert(
            track(1).location,
            VecDeque::from([
                SendError::Failed(Failure::Transient("connection reset".into())),
                SendError::Failed(Failure::Transient("timeout".into())),
            ]),
        );
        world.run(&job!(selection, [], tracks), &never);
        assert_eq!(*world.sleeps.borrow(), secs(&[2, 4]));
        assert_eq!(world.log(), ["send 1", "apply b [1]"]);
        assert_eq!(
            world.retries(),
            [
                (1, RetryCause::Io("connection reset".into())),
                (2, RetryCause::Io("timeout".into()))
            ]
        );
    }

    #[test]
    fn a_node_out_of_space_is_waited_for_never_broken() {
        let (world, tracks, selection) = one_file();
        world.send_script.borrow_mut().insert(
            track(1).location,
            VecDeque::from([SendError::NoSpace, SendError::NoSpace]),
        );
        let summary = world.run(&job!(selection, [], tracks), &never);
        assert_eq!(*world.sleeps.borrow(), secs(&[2, 4]));
        assert_eq!(world.log(), ["send 1", "apply b [1]"]);
        assert_eq!(
            world.retries(),
            [(1, RetryCause::NoSpace), (2, RetryCause::NoSpace)]
        );
        assert_eq!(summary.counts.broken, 0);
    }

    #[test]
    fn a_send_is_retried_without_a_limit_with_the_wait_capped_at_a_minute() {
        let (world, tracks, selection) = one_file();
        world.send_script.borrow_mut().insert(
            track(1).location,
            (0..8)
                .map(|_| SendError::Failed(Failure::Transient("down".into())))
                .collect(),
        );
        let summary = world.run(&job!(selection, [], tracks), &never);
        assert_eq!(*world.sleeps.borrow(), secs(&[2, 4, 8, 16, 32, 60, 60, 60]));
        assert_eq!(summary.counts.applied, 1);
    }

    #[test]
    fn a_conversion_that_retries_is_waited_for_and_the_track_is_applied_when_done() {
        let (world, tracks, selection) = one_file();
        world.status_script.borrow_mut().insert(
            track(1).location,
            VecDeque::from([
                Conversion::Retrying("decoder busy".into()),
                Conversion::Converting,
                Conversion::Retrying("decoder busy".into()),
            ]),
        );
        let summary = world.run(&job!(selection, [], tracks), &never);
        // one poll right after the send, then the waiting loop: two idle rounds, then Done
        assert_eq!(*world.sleeps.borrow(), secs(&[2, 4]));
        assert_eq!(world.log(), ["send 1", "apply b [1]"]);
        assert_eq!(summary.counts.applied, 1);
        assert_eq!(
            world.retries()[0],
            (1, RetryCause::Conversion("decoder busy".into()))
        );
    }

    #[test]
    fn broken_files_settle_with_their_reason_and_are_never_applied() {
        let world = World::default();
        for id in 1..=4 {
            world.new_file(id, id as u8);
        }
        world.send_script.borrow_mut().insert(
            track(2).location,
            VecDeque::from([SendError::Failed(Failure::Broken(MissingReason::Refused(
                "unsupported".into(),
            )))]),
        );
        world.status_script.borrow_mut().insert(
            track(3).location,
            VecDeque::from([Conversion::Failed(MissingReason::ConversionFailed)]),
        );
        world
            .stat
            .borrow_mut()
            .insert(track(4).location, Stat::Absent);
        let tracks: Vec<_> = (1..=4).map(track).collect();
        let selection = selection(true, true);
        let summary = world.run(&job!(selection, [], tracks), &never);
        let broken: Vec<(u32, MissingReason)> = summary
            .broken
            .iter()
            .map(|(t, r)| (t.rekordbox_id, r.clone()))
            .collect();
        // track 4 has no file: broken when identified, before anything is sent
        assert_eq!(
            broken,
            [
                (4, MissingReason::Absent),
                (2, MissingReason::Refused("unsupported".into())),
                (3, MissingReason::ConversionFailed),
            ]
        );
        assert_eq!(summary.counts.applied, 1);
        assert_eq!(summary.counts.broken, 3);
        assert!(!world
            .log()
            .iter()
            .any(|l| l.contains("[2]") || l.contains("[3]")));
    }

    #[test]
    fn a_file_that_never_hashes_to_the_plan_is_broken_after_three_reads() {
        let (world, tracks, selection) = one_file();
        world.send_script.borrow_mut().insert(
            track(1).location,
            VecDeque::from([const { SendError::Mismatch }; 3]),
        );
        let summary = world.run(&job!(selection, [], tracks), &never);
        assert_eq!(summary.broken, [(track(1), MissingReason::HashMismatch)]);
        assert!(world.sends.borrow().is_empty());
        assert!(
            world.sleeps.borrow().is_empty(),
            "a bad read is read again at once"
        );
        assert_eq!(
            world.retries(),
            [
                (1, RetryCause::HashMismatch { read: 1, of: 3 }),
                (2, RetryCause::HashMismatch { read: 2, of: 3 })
            ]
        );
    }

    #[test]
    fn two_bad_reads_and_a_good_one_send_the_file() {
        let (world, tracks, selection) = one_file();
        world.send_script.borrow_mut().insert(
            track(1).location,
            VecDeque::from([const { SendError::Mismatch }; 2]),
        );
        let summary = world.run(&job!(selection, [], tracks), &never);
        assert_eq!(world.log(), ["send 1", "apply b [1]"]);
        assert!(summary.broken.is_empty());
    }

    #[test]
    fn a_transient_apply_is_retried_and_applied_once() {
        let (world, tracks, selection) = one_file();
        world
            .apply_script
            .borrow_mut()
            .push_back(Err(Failure::Transient("library unreachable".into())));
        world.run(&job!(selection, [], tracks), &never);
        assert_eq!(*world.sleeps.borrow(), secs(&[2]));
        assert_eq!(
            world
                .log()
                .iter()
                .filter(|l| l.starts_with("apply"))
                .count(),
            1
        );
    }

    /// A report whose tally says a fact was written, and a warning that another was not.
    fn partly_written() -> EnrichReport {
        let mut report = EnrichReport::default();
        report.facts.bpm.applied = 1;
        report.facts.key.failed = 1;
        report.warnings.push(Warning {
            track: None,
            kind: WarningKind::FactWriteFailed {
                fact: rekordbox_import_report::FactKind::Key,
                error: "library gone".into(),
            },
        });
        report.transient = Some("library gone".into());
        report.changes.push(rekordbox_import_report::Change::Value {
            track: track(1),
            entity: "e".into(),
            kind: rekordbox_import_report::FactKind::Bpm,
            action: ChangeAction::Write,
            old: None,
            new: Some("128".into()),
            why: None,
        });
        // a decision this attempt listed, which the next lists again
        report.changes.push(rekordbox_import_report::Change::Value {
            track: track(1),
            entity: "e".into(),
            kind: rekordbox_import_report::FactKind::Cue,
            action: ChangeAction::Conflict,
            old: None,
            new: None,
            why: None,
        });
        report
    }

    fn energy_failed() -> Warning {
        Warning {
            track: None,
            kind: WarningKind::EnergyWriteFailed {
                error: "library gone".into(),
            },
        }
    }

    #[test]
    fn what_a_failed_attempt_lasts_is_carried_and_what_it_decided_is_not_listed_twice() {
        let (world, tracks, selection) = one_file();
        let mut first = partly_written();
        first.warnings.push(energy_failed());
        let mut second = EnrichReport::default();
        second.facts.key.unchanged = 1;
        // this attempt decides the conflict again
        second.changes.push(first.changes[1].clone());
        world.apply_script.borrow_mut().push_back(Ok(first));
        world.apply_script.borrow_mut().push_back(Ok(second));
        let summary = world.run(&job!(selection, [], tracks), &never);
        assert_eq!(*world.sleeps.borrow(), secs(&[2]));
        let actions: Vec<ChangeAction> =
            summary.report.changes.iter().map(|c| c.action()).collect();
        assert_eq!(
            actions,
            [ChangeAction::Write, ChangeAction::Conflict],
            "the write once, the conflict once"
        );
        // the rating could not be written and is not tried again: it is still reported,
        // and the retried key write is not
        assert_eq!(summary.report.warnings, [energy_failed()]);
    }

    #[test]
    fn a_failed_write_that_is_not_an_unreachable_library_is_reported_and_not_retried() {
        let (world, tracks, selection) = one_file();
        let mut refused = partly_written();
        refused.transient = None;
        world.apply_script.borrow_mut().push_back(Ok(refused));
        let summary = world.run(&job!(selection, [], tracks), &never);
        // one scripted apply, taken once; a retry would have called the plain one and slept
        assert!(world.sleeps.borrow().is_empty());
        assert!(world.log().iter().all(|l| !l.starts_with("apply")));
        assert_eq!(summary.report.facts.key.failed, 1);
        assert!(summary
            .report
            .warnings
            .iter()
            .any(|w| matches!(w.kind, WarningKind::FactWriteFailed { .. })));
    }

    #[test]
    fn a_fact_that_could_not_be_written_applies_the_whole_library_track_again() {
        let (world, tracks, selection) = one_file();
        world
            .apply_script
            .borrow_mut()
            .push_back(Ok(partly_written()));
        let summary = world.run(&job!(selection, [], tracks), &never);
        assert_eq!(*world.sleeps.borrow(), secs(&[2]));
        // the second attempt succeeded; what the first wrote still counts as applied
        assert!(summary.report.write_failure().is_none());
        assert_eq!(summary.report.facts.bpm.applied, 1);
        assert_eq!(summary.counts.applied, 1);
        assert!(summary.broken.is_empty());
    }

    #[test]
    fn a_permanent_apply_failure_breaks_the_track_and_the_playlist_says_so() {
        let (world, tracks, selection) = one_file();
        world
            .apply_script
            .borrow_mut()
            .push_back(Err(Failure::Broken(MissingReason::Refused("gone".into()))));
        let lists = [playlist("A", &[1])];
        let summary = world.run(&job!(selection, lists, tracks), &never);
        assert_eq!(summary.counts.broken, 1);
        assert_eq!(
            world.playlists.borrow()[0].1,
            [Entry::Missing {
                who: "T1".into(),
                reason: MissingReason::Refused("gone".into())
            }]
        );
    }

    #[test]
    fn a_playlist_is_written_after_its_tracks_settle_with_a_missing_line_for_a_broken_one() {
        let world = World::default();
        for id in 1..=3 {
            world.new_file(id, id as u8);
        }
        // track 2 converts slowly; track 3's file is not on the stick
        world.status_script.borrow_mut().insert(
            track(2).location,
            VecDeque::from([Conversion::Converting, Conversion::Converting]),
        );
        world
            .stat
            .borrow_mut()
            .insert(track(3).location, Stat::Absent);
        let tracks: Vec<_> = (1..=3).map(track).collect();
        let lists = [playlist("Warm", &[1, 2, 3]), playlist("Solo", &[1])];
        let selection = selection(true, true);
        let summary = world.run(&job!(selection, lists, tracks), &never);
        let log = world.log();
        let at = |what: &str| log.iter().position(|l| l.starts_with(what)).unwrap();
        assert!(at("write Solo") > at("apply b"));
        assert!(at("write Warm") > at("apply c"), "{log:?}");
        assert!(at("write Solo") < at("write Warm"));
        assert_eq!(summary.playlists.tally.unwrap().written, 2);
        let written = world.playlists.borrow();
        let warm = written.iter().find(|(n, _)| n == "Warm").unwrap();
        assert_eq!(
            warm.1,
            [
                Entry::Track(entity('b')),
                Entry::Track(entity('c')),
                Entry::Missing {
                    who: "T3".into(),
                    reason: MissingReason::Absent
                },
            ]
        );
        // what a host needs for its report
        let change = summary
            .playlists
            .changes
            .iter()
            .find(|c| c.name == "Warm")
            .unwrap();
        assert_eq!((change.tracks, change.missing), (2, 1));
        assert_eq!(change.replaces, Some(false));
        assert_eq!(summary.playlists.unresolved.len(), 1);
        assert_eq!(summary.playlists.unresolved[0].playlist, "Warm");
    }

    #[test]
    fn an_excluded_track_is_never_visited_and_its_playlist_says_excluded() {
        let world = World::default();
        // only 1 and 3 are known to the world: identifying 2 or 4 would panic
        world.new_file(1, 1);
        world.new_file(3, 3);
        let tracks: Vec<_> = (1..=4).map(track).collect();
        // 2 is in playlists, 4 is an orphan; "Gone" lists only an excluded track
        let lists = [playlist("Warm", &[1, 2]), playlist("Gone", &[2])];
        let selection = Selection {
            exclude: vec![2, 4],
            ..selection(true, true)
        };
        let summary = world.run(&job!(selection, lists, tracks), &never);
        let log = world.log();
        // nothing copied, nothing applied for 2 and 4
        assert_eq!(
            *world.sends.borrow(),
            [track(1).location, track(3).location]
        );
        assert!(log.iter().any(|l| l == "apply b [1]"), "{log:?}");
        assert!(log.iter().any(|l| l == "apply d [3]"), "{log:?}");
        assert!(
            !log.iter().any(|l| l.contains("[2]") || l.contains("[4]")),
            "{log:?}"
        );
        // visited: 1 and 3 only; the excluded ones hold nothing back
        assert_eq!(summary.counts.total, 2);
        assert_eq!(summary.counts.excluded, 2);
        assert_eq!(summary.counts.applied, 2);
        assert!(summary.broken.is_empty());
        let excluded = Entry::Missing {
            who: "T2".into(),
            reason: MissingReason::Excluded,
        };
        let written = world.playlists.borrow();
        let of = |name: &str| written.iter().find(|(n, _)| n == name).unwrap().1.clone();
        assert_eq!(of("Warm"), [Entry::Track(entity('b')), excluded.clone()]);
        assert_eq!(of("Gone"), [excluded]);
        // "Gone" waits for nothing: it is written before any track is identified
        assert_eq!(log.first().map(String::as_str), Some("write Gone"));
        assert_eq!(summary.playlists.tally.unwrap().written, 2);
        let warm = summary
            .playlists
            .unresolved
            .iter()
            .find(|u| u.playlist == "Warm")
            .unwrap();
        assert_eq!(warm.missing[0].reason, MissingReason::Excluded);
    }

    #[test]
    fn deleted_and_ambiguous_entries_are_written_with_their_candidates() {
        let world = World::default();
        // track 3 is new by every hash with two metadata candidates: the host classifies
        // it ambiguous
        let tracks: Vec<_> = (1..=3).map(track).collect();
        let lists = [playlist("A", &[1, 2, 3])];
        let selection = selection(true, true);
        let candidates = vec![entity('1'), entity('2')];
        let mut identify = |t: &TrackRef| {
            Ok(match t.rekordbox_id {
                1 => Identified::Judged {
                    bucket: Bucket::Skipped(rekordbox_import_report::SkipKind::Deleted),
                    bytes: 0,
                },
                2 => Identified::Judged {
                    bucket: Bucket::Skipped(rekordbox_import_report::SkipKind::Purged),
                    bytes: 0,
                },
                _ => Identified::Judged {
                    bucket: Bucket::Ambiguous {
                        candidates: candidates.clone(),
                    },
                    bytes: 0,
                },
            })
        };
        let summary = run_identifying(&world, &job!(selection, lists, tracks), &mut identify);
        assert_eq!(
            world.playlists.borrow()[0].1,
            [
                Entry::Missing {
                    who: "T1".into(),
                    reason: MissingReason::Deleted
                },
                Entry::Missing {
                    who: "T2".into(),
                    reason: MissingReason::Purged
                },
                Entry::Ambiguous {
                    who: "T3".into(),
                    candidates: vec![entity('1'), entity('2')]
                },
            ]
        );
        assert_eq!(
            summary.counts.left_out,
            LeftOut {
                deleted: 1,
                purged: 1,
                ambiguous: 1,
                audio_off: 0,
                not_identified: 0
            }
        );
        // the host words the candidates token with the existing writer
        let lines: Vec<track_formatter::PlaylistLine> = world.playlists.borrow()[0]
            .1
            .iter()
            .map(|e| match e {
                Entry::Ambiguous { who, candidates } => track_formatter::PlaylistLine::Ambiguous {
                    who: who.clone(),
                    reason: "ambiguous".into(),
                    candidates: candidates.clone(),
                },
                Entry::Missing { who, reason } => track_formatter::PlaylistLine::Missing {
                    who: who.clone(),
                    reason: crate::words::missing_reason(reason, "file not on stick"),
                },
                Entry::Track(_) => unreachable!(),
            })
            .collect();
        let text = track_formatter::format_playlist_lines(&lines);
        assert!(
            text.contains("{111111111111|222222222222}"),
            "the candidates token: {text}"
        );
    }

    /// `World::run_with`, with `identify` replaced.
    fn run_identifying(
        world: &World,
        job: &Job<'_>,
        identify: &mut dyn FnMut(&TrackRef) -> Result<Identified, Failure>,
    ) -> Summary {
        let mut send = |_: &TrackRef, _: &Hashes| -> Result<Ticket, SendError> { unreachable!() };
        let mut fetch = |_: &TrackRef, _: Keep| -> Result<Identified, SendError> { unreachable!() };
        let mut status = |_: &Ticket| -> Result<Conversion, Failure> { unreachable!() };
        let mut apply =
            |_: &ContentHash, _: &[&TrackRef], _: &[&TrackRef]| Ok(EnrichReport::default());
        let mut write = |w: &PlaylistWrite<'_>| {
            world
                .playlists
                .borrow_mut()
                .push((w.target.name().as_str().to_string(), w.entries.clone()));
            Ok(true)
        };
        let mut sleep = |_| {};
        let mut progress = |_| {};
        run(
            job,
            Ports {
                identify,
                fetch: &mut fetch,
                send: &mut send,
                status: &mut status,
                apply: &mut apply,
                write_playlist: &mut write,
                cancelled: &never,
                sleep: &mut sleep,
                progress: &mut progress,
            },
        )
    }

    #[test]
    fn a_playlist_write_that_fails_transiently_is_retried_and_one_that_fails_for_good_is_reported()
    {
        let (world, tracks, selection) = one_file();
        let lists = [playlist("A", &[1]), playlist("B", &[1])];
        world
            .write_script
            .borrow_mut()
            .push_back(Failure::Transient("library unreachable".into()));
        world
            .write_script
            .borrow_mut()
            .push_back(Failure::Broken("name not allowed".into()));
        // A: transient, then the second scripted failure (permanent) ends it; B succeeds
        let summary = world.run(&job!(selection, lists, tracks), &never);
        assert_eq!(*world.sleeps.borrow(), secs(&[2]));
        let tally = summary.playlists.tally.unwrap();
        assert_eq!((tally.written, tally.failed), (1, 1));
        assert!(summary.report.warnings.iter().any(|w| matches!(
            &w.kind,
            WarningKind::PlaylistWriteFailed { playlist, error }
                if playlist == "A" && error == "name not allowed"
        )));
        assert!(world.events.borrow().iter().any(|e| matches!(
            e,
            Event::PlaylistFailed { name, .. } if name == "A"
        )));
        assert_eq!(world.playlists.borrow()[0].0, "B");
    }

    #[test]
    fn a_track_the_stick_does_not_have_is_missing_as_absent_and_holds_nothing_back() {
        let (world, tracks, selection) = one_file();
        let lists = [playlist("A", &[1, 99])];
        world.run(&job!(selection, lists, tracks), &never);
        assert_eq!(
            world.playlists.borrow()[0].1,
            [
                Entry::Track(entity('b')),
                Entry::Missing {
                    who: "rekordbox track 99".into(),
                    reason: MissingReason::Absent
                }
            ]
        );
    }

    #[test]
    fn without_the_audio_kind_nothing_is_sent_and_the_playlist_says_not_in_library() {
        let world = World::default();
        world.new_file(1, 1);
        let tracks = [track(1)];
        let lists = [playlist("A", &[1])];
        let selection = selection(false, true);
        let summary = world.run(&job!(selection, lists, tracks), &never);
        assert!(world.sends.borrow().is_empty());
        assert_eq!(summary.counts.left_out.audio_off, 1);
        assert_eq!(
            world.playlists.borrow()[0].1,
            [Entry::Missing {
                who: "T1".into(),
                reason: MissingReason::NotInLibrary
            }]
        );
    }

    #[test]
    fn without_the_playlists_kind_none_is_written() {
        let world = World::default();
        world.new_file(1, 1);
        let tracks = [track(1)];
        let lists = [playlist("A", &[1])];
        let selection = selection(true, false);
        let summary = world.run(&job!(selection, lists, tracks), &never);
        assert!(world.playlists.borrow().is_empty());
        assert_eq!(summary.playlists.tally, None);
    }

    #[test]
    fn tracks_that_are_one_file_are_sent_once_and_decided_together() {
        let world = World::default();
        world.new_file(1, 7);
        world.new_file(2, 7);
        let shared = world.entities.borrow()[&track(1).location].clone();
        world
            .entities
            .borrow_mut()
            .insert(track(2).location, shared);
        // the first file is still converting when the second track is identified
        world
            .status_script
            .borrow_mut()
            .insert(track(1).location, VecDeque::from([Conversion::Converting]));
        let tracks = [track(1), track(2)];
        let selection = selection(true, true);
        let summary = world.run(&job!(selection, [], tracks), &never);
        assert_eq!(world.sends.borrow().len(), 1);
        assert_eq!(summary.counts.applied, 2);
        assert_eq!(world.log(), ["send 1", "apply b [1,2]"]);
    }

    #[test]
    fn a_file_still_converting_from_an_earlier_run_is_waited_for_not_sent_again_by_its_twin() {
        let world = World::default();
        world.new_file(1, 7);
        world.new_file(2, 7);
        let shared = world.entities.borrow()[&track(1).location].clone();
        world
            .entities
            .borrow_mut()
            .insert(track(2).location, shared);
        // track 1's file was sent by an earlier run and is converting; the library reports
        // track 2, the same bytes, as new
        world
            .inflight
            .borrow_mut()
            .insert(track(1).location, hashes(7).content);
        let tracks = [track(1), track(2)];
        let selection = selection(true, true);
        let summary = world.run(&job!(selection, [], tracks), &never);
        assert!(world.sends.borrow().is_empty(), "nothing is sent twice");
        assert_eq!(summary.counts.applied, 2);
    }

    #[test]
    fn cancel_stops_between_files_and_running_again_sends_nothing_twice() {
        let world = World::default();
        for id in 1..=4 {
            world.new_file(id, id as u8);
            // slow conversions: nothing is in the library when the run is cancelled
            world.status_script.borrow_mut().insert(
                track(id).location,
                VecDeque::from([const { Conversion::Converting }; 3]),
            );
        }
        let tracks: Vec<_> = (1..=4).map(track).collect();
        let lists = [playlist("A", &[1, 2, 3, 4])];
        let selection = selection(true, true);
        let job = job!(selection, lists, tracks);
        let cancel_after_two_sends = || world.sends.borrow().len() >= 2;
        let first = world.run(&job, &cancel_after_two_sends);
        assert!(first.cancelled);
        assert_eq!(world.sends.borrow().len(), 2);
        assert!(
            world.playlists.borrow().is_empty(),
            "no playlist half written"
        );

        let second = world.run(&job, &never);
        assert!(!second.cancelled);
        let sent = world.sends.borrow().clone();
        let distinct: HashSet<_> = sent.iter().collect();
        assert_eq!(sent.len(), 4);
        assert_eq!(distinct.len(), 4, "no file was sent twice: {sent:?}");
        assert_eq!(second.counts.applied, 4);
        assert_eq!(world.playlists.borrow().len(), 1);
    }

    #[test]
    fn a_cancel_before_an_apply_applies_nothing_of_that_track() {
        let (world, tracks, selection) = one_file();
        let after_send = || !world.sends.borrow().is_empty();
        let summary = world.run(&job!(selection, [], tracks), &after_send);
        assert!(summary.cancelled);
        assert!(!world.log().iter().any(|l| l.starts_with("apply")));
    }

    #[test]
    fn a_file_the_library_has_is_applied_without_a_send() {
        let world = World::default();
        world.have(1, entity('z'));
        let tracks = [track(1)];
        let selection = selection(true, true);
        let summary = world.run(&job!(selection, [], tracks), &never);
        assert_eq!(world.log(), ["apply z [1]"]);
        assert_eq!(summary.counts.applied, 1);
    }

    #[test]
    fn copies_that_are_one_library_track_are_applied_once_together() {
        let world = World::default();
        world.have(1, entity('z'));
        world.have(2, entity('z'));
        world.have(3, entity('y'));
        let tracks = [track(1), track(2), track(3)];
        let selection = selection(true, true);
        world.run(&job!(selection, [], tracks), &never);
        assert_eq!(world.log(), ["apply z [1,2]", "apply y [3]"]);
    }

    // ---- the late grid conflict, through the real decision path -------------------------

    fn rb_with_grid(id: u32, first_beat_ms: i32) -> RekordboxTrack {
        RekordboxTrack {
            track_id: id,
            name: "Sunrise".to_string(),
            artist: "Someone".to_string(),
            total_time: 300,
            average_bpm: Some(128.0),
            tempo: TempoSet::single(rekordbox_roundtrip::tempo_from_grid(
                &music_facts::BeatGrid::new(
                    first_beat_ms,
                    library_ipc_client::Bpm::from_f32(128.0).unwrap(),
                    4,
                ),
            ))
            .into(),
            ..RekordboxTrack::default()
        }
    }

    fn conflicts(summary: &Summary) -> Vec<rekordbox_import_report::Change> {
        summary
            .report
            .changes
            .iter()
            .filter(|c| c.action() == ChangeAction::Conflict)
            .cloned()
            .collect()
    }

    #[test]
    fn a_copy_that_arrives_late_with_another_grid_is_a_conflict_and_the_first_grid_stays() {
        let library = FakeLibrary::new();
        let rekordbox: HashMap<u32, RekordboxTrack> = HashMap::from([
            (1, rb_with_grid(1, 500)), // the library has this file
            (2, rb_with_grid(2, 750)), // its other copy comes in as audio
        ]);
        let shared = entity('a');
        let world = World::default();
        world.have(1, shared.clone());
        world.new_file(2, 2);
        world
            .entities
            .borrow_mut()
            .insert(track(2).location, shared.clone());
        let tracks = [track(1), track(2)];
        let selection = selection(true, false);
        let job = job!(selection, [], tracks);
        let mut apply = |entity: &ContentHash, settled: &[&TrackRef], fresh: &[&TrackRef]| {
            let tracks = |copies: &[&TrackRef]| -> Vec<&RekordboxTrack> {
                copies.iter().map(|t| &rekordbox[&t.rekordbox_id]).collect()
            };
            Ok(crate::apply_entity(
                &library.backend,
                ImportInput::stick("test"),
                false,
                rekordbox_import_report::Mode::default(),
                None,
                entity,
                &tracks(settled),
                &tracks(fresh),
            ))
        };
        let grids = |library: &FakeLibrary| -> Vec<i32> {
            library
                .facts_of(&shared)
                .into_iter()
                .filter_map(|f| match f {
                    MusicValue::BeatGrid(g) => Some(g.first_beat_ms),
                    _ => None,
                })
                .collect()
        };

        // run 1: the first copy is applied alone and writes its grid; the second arrives
        // when its conversion is done: the entity is decided again over both, and the
        // grids disagree
        let first = world.run_with(&job, &never, &mut apply);
        assert_eq!(grids(&library), [500], "the first grid stays");
        assert_eq!(first.report.facts.beat_grid.kept_local, 1);
        let late = conflicts(&first);
        assert_eq!(late.len(), 1, "{:?}", first.report.changes);
        let writes = library.write_count();

        // run 2: both copies are the library's: decided together, the same conflict, and
        // nothing is written
        let second = world.run_with(&job, &never, &mut apply);
        assert_eq!(grids(&library), [500]);
        assert_eq!(library.write_count(), writes, "run 2 writes nothing");
        assert_eq!(conflicts(&second), late, "the same conflict is reported");
        assert_eq!(second.report.facts.beat_grid.kept_local, 1);
    }

    #[test]
    fn cancelled_mid_flight_with_two_tracks_the_next_run_converges() {
        let world = World::default();
        world.new_file(1, 1);
        world.new_file(2, 2);
        for id in [1, 2] {
            world.status_script.borrow_mut().insert(
                track(id).location,
                VecDeque::from([const { Conversion::Converting }; 2]),
            );
        }
        let tracks = [track(1), track(2)];
        let lists = [playlist("A", &[1, 2])];
        let selection = selection(true, true);
        let job = job!(selection, lists, tracks);
        let both_sent = || world.sends.borrow().len() == 2;
        let first = world.run(&job, &both_sent);
        assert!(first.cancelled);
        assert_eq!(first.counts.applied, 0);
        assert!(world.playlists.borrow().is_empty());

        let second = world.run(&job, &never);
        assert!(!second.cancelled);
        assert_eq!(world.sends.borrow().len(), 2, "nothing sent twice");
        assert_eq!(second.counts.applied, 2);
        assert_eq!(world.playlists.borrow().len(), 1);
        assert_eq!(second.entries.len(), 2);
    }
}
