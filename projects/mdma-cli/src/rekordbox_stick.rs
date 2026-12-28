//! The stick input of `mdma rekordbox import` (ADR-057), its CLI side: detect (a folder
//! holding `PIONEER/rekordbox/export.pdb`), identify for the plan (hash the audio the pdb
//! lists through the OS hash cache, ask the node's `KnownFiles`), and the CLI's transport for
//! the per-track job (`mdma upload`'s PUT and ingest). The host logic the node shares (identify
//! one file, the inbox path, the conversion status, apply and playlists) is
//! `rekordbox_import::host`'s; reading and resolving the stick are `rekordbox_import::stick`'s;
//! what the job does with the ports is `rekordbox_import::job`'s.
//!
//! The stick is only ever read through `stick-files` (read-only, confined to the stick), and
//! the hash cache is the OS cache's, never a file on the stick.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use color_eyre::Result;
use hicli::Arg;
use library_ipc_client::{CanonicalHash, ClientError, ContentHash, InboxPath};
use library_scan::{Outcome, ScanFile};
use mdma_client::{IngestResult, LibraryBackend};
use pioneer_import::StickTrack;
use rekordbox_import::host;
use rekordbox_import::job::{Failure, SendError};
use rekordbox_import::ladder::Bucket;
use rekordbox_import::stick::EXPORT_PDB;
use rekordbox_import_report::MissingReason;
use stick_files::StickFiles;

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

    let audio = host::StickAudio::of(stick, tracks);
    for (stick_path, _, reason) in &audio.unreadable {
        writeln!(err, "warning: {stick_path}: {reason}; not hashed")?;
    }
    // a file the plan cannot read is broken, as the job will find it (the one rule of the host)
    let mut states = audio.broken_buckets();
    if audio.files.is_empty() {
        return Ok(states);
    }
    let planned = plan_files(library, audio.files, cache_file, None)?;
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
    states.extend(host::buckets_of(&planned));
    Ok(states)
}

// ---------------------------------------------------------------------------------------------
// The CLI's transport for the shared host (`rekordbox_import::host`)
//
// The job reads a file it cannot tell otherwise once with the fetch port (ADR-057 amendment
// 2026-12-15). The node's fetch copies the file onto its own disk and hashes the copy there; the
// CLI's fetch is `host::hash_in_place`: the stick is on the laptop, a local read is cheap, and
// the expensive step is the upload, so the CLI hashes first and uploads (`deliver_by_put`, a
// second local read) only what the library lacks. It never stages a copy, so its deliver port is
// handed none and its discard port has nothing to let go of.

/// Puts a stick file into the node's inbox under a path, checked by the node against the
/// SHA-256 given: `mdma upload`'s transport ([`crate::upload_send::HttpPutter::put`]) in a run.
pub(crate) type PutFile<'a> =
    dyn Fn(&ScanFile, &CanonicalHash, &InboxPath) -> std::result::Result<Put, PutError> + 'a;

/// The deliver port of the CLI: `put` the file under the plan's SHA-256. The node refuses a body
/// that is not that hash as 422 (a mismatch: read again), and may put the file elsewhere when the
/// name is taken.
pub(crate) fn deliver_by_put(
    put: &PutFile<'_>,
    file: &ScanFile,
    content: &ContentHash,
    wanted: &InboxPath,
) -> std::result::Result<InboxPath, SendError> {
    let broken = |reason| SendError::Failed(Failure::Broken(reason));
    let sha256 = CanonicalHash::try_from(content.clone())
        .map_err(|_| broken(MissingReason::Refused("content hash".to_string())))?;
    let put = put(file, &sha256, wanted).map_err(send_error)?;
    InboxPath::new(&put.path).map_err(|_| broken(MissingReason::Refused("inbox path".to_string())))
}

/// What every audio port of the grids-only re-read answers (ADR-069 §7): it reads no audio, so a
/// read, a delivery or an ingest is refused, never done. Identify joins by the metadata and the
/// audio kind is off, so the job never asks; the refusal is the guarantee that no file is ever
/// hashed, copied or sent.
fn refused() -> SendError {
    SendError::Failed(Failure::Broken(MissingReason::Refused(
        "grids only".to_string(),
    )))
}

/// The fetch port of the grids-only re-read: refused ([`refused`]).
pub(crate) fn refuse_fetch(
    _: &ScanFile,
    _: rekordbox_import::job::Keep,
) -> std::result::Result<host::Fetched, SendError> {
    Err(refused())
}

/// The deliver port of the grids-only re-read: refused ([`refused`]).
pub(crate) fn refuse_deliver(
    _: &ScanFile,
    _: &ContentHash,
    _: &InboxPath,
    _: Option<&host::Staged>,
) -> std::result::Result<InboxPath, SendError> {
    Err(refused())
}

/// The ingest port of the grids-only re-read: refused ([`refused`]).
pub(crate) fn refuse_ingest(
    _: &InboxPath,
) -> std::result::Result<mdma_client::IngestResult, ClientError> {
    Err(ClientError::Protocol(
        library_ipc_client::ProtocolError::InvalidRequest {
            message: "a grids-only re-read ingests nothing".to_string(),
        },
    ))
}

/// What a failed PUT is to the job.
fn send_error(error: PutError) -> SendError {
    let retryable = error.retryable();
    match error {
        PutError::Refused { status: 422, .. } => SendError::Mismatch,
        e if e.is_out_of_space() => SendError::NoSpace,
        PutError::Local { kind, message } => SendError::Failed(host::read_failure(kind, &message)),
        PutError::Refused { status, .. } if !retryable => SendError::Failed(Failure::Broken(
            MissingReason::Refused(format!("http {status}")),
        )),
        // the network, a busy or failing node: a second try may mend it
        other => SendError::Failed(Failure::Transient(other.to_string())),
    }
}

/// The ingest port of the CLI: as `mdma upload` ingests.
pub(crate) fn ingest_by_upload<'a>(
    library: &'a LibraryBackend,
) -> impl Fn(&InboxPath) -> std::result::Result<IngestResult, ClientError> + 'a {
    move |path: &InboxPath| ingest_upload(library, path)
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

/// A real run through the CLI's transport, against the shared rig (`rekordbox_import`'s stick,
/// node and inbox): what a PUT's failure is to the job, and what the CLI says of the run.
#[cfg(test)]
mod job_tests {
    use super::*;
    use hicli::Success;
    use pretty_assertions::assert_eq;
    use rekordbox_import::host::{RunWith, Staged, StickHost, Transport};
    use rekordbox_import::job::Keep;
    use rekordbox_import::job::{self, Event, Job, Summary};
    use rekordbox_import::test_support::stick_rig::{TestNode, TestStick, LABEL};
    use rekordbox_import::Origin;
    use rekordbox_import_report::{Kinds, Orphaned, PlaylistSelection, Selection};
    use rekordbox_xml::RekordboxTrack;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};
    use track_matcher::{MatchResult, NoMatchReason};

    fn entity(c: char) -> ContentHash {
        ContentHash::new(format!("sha256:{}", c.to_string().repeat(64)))
    }

    #[test]
    fn a_put_refused_as_not_its_hash_is_a_mismatch_and_a_local_read_error_is_judged_by_kind() {
        assert_eq!(
            send_error(PutError::Refused {
                status: 422,
                message: "the body is not its hash".into()
            }),
            SendError::Mismatch
        );
        assert_eq!(
            send_error(PutError::Local {
                kind: std::io::ErrorKind::PermissionDenied,
                message: "permission denied".into()
            }),
            SendError::Failed(Failure::Broken(MissingReason::Unreadable))
        );
        assert_eq!(
            send_error(PutError::Local {
                kind: std::io::ErrorKind::Other,
                message: "I/O error".into()
            }),
            SendError::Failed(Failure::Transient("I/O error".into()))
        );
    }

    #[test]
    fn a_run_through_the_put_transport_is_reported_and_exits_1_for_a_broken_track() {
        let stick = TestStick::of(&["One", "Two", "Three"]);
        let node = TestNode::new(entity('b'));
        node.has(stick.content("One"), entity('a'));
        node.converts(&stick, "Two", entity('b'));
        // Three never reads as the plan's hash
        let refuse: RefCell<HashMap<String, VecDeque<PutError>>> = RefCell::new(HashMap::from([(
            stick.inbox("Three"),
            (0..3)
                .map(|_| PutError::Refused {
                    status: 422,
                    message: "the body is not its hash".into(),
                })
                .collect(),
        )]));
        let puts = RefCell::new(Vec::new());
        let put = |_: &ScanFile, _: &CanonicalHash, inbox: &InboxPath| {
            puts.borrow_mut().push(inbox.as_str().to_string());
            match refuse
                .borrow_mut()
                .get_mut(inbox.as_str())
                .and_then(VecDeque::pop_front)
            {
                Some(error) => Err(error),
                None => Ok(Put {
                    path: inbox.as_str().to_string(),
                    created: true,
                }),
            }
        };
        let cancel = AtomicBool::new(false);
        let fetch = |file: &ScanFile, _: Keep| host::hash_in_place(file, &cancel);
        let deliver =
            |file: &ScanFile, content: &ContentHash, wanted: &InboxPath, _: Option<&Staged>| {
                deliver_by_put(&put, file, content, wanted)
            };
        let discard = |_: &Staged| {};
        let ingest = ingest_by_upload(&node.library.backend);
        let no_match =
            |_: &RekordboxTrack| Ok(MatchResult::NoMatch(NoMatchReason::NoTrackWithArtistTitle));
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
            &|_| {},
            library_scan::HashCache::load(None, library_scan::KeyScheme::path()),
        );
        let selection = Selection {
            playlists: PlaylistSelection::default(),
            orphaned: Orphaned::All,
            mode: rekordbox_import_report::Mode::Import(Kinds {
                audio: true,
                ..Kinds::default()
            }),
            ..Selection::default()
        };
        let tracks = stick.refs();
        let origin = Origin::Stick {
            label: LABEL.into(),
        };
        let (summary, energy) = host::run(
            &host,
            &Job {
                selection: &selection,
                playlists: &stick.collection.playlists,
                tracks: &tracks,
            },
            RunWith {
                mode: selection.mode,
                dry_run: false,
                origin: origin.clone(),
                writer_version: "0.61.0",
                cancelled: &|| false,
                sleep: &mut |_| {},
                progress: &mut |_| {},
            },
        );

        assert_eq!(
            *puts.borrow(),
            [
                stick.inbox("Two"),
                stick.inbox("Three"),
                stick.inbox("Three"),
                stick.inbox("Three")
            ]
        );
        assert_eq!(exit_of(&summary), Success::code(1));
        let (mut out, mut err) = (Vec::new(), Vec::new());
        crate::rekordbox::report_run(
            &stick.collection,
            &summary,
            energy,
            &origin,
            false,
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
    fn a_cancelled_run_ends_with_130_and_a_clean_one_with_0() {
        let mut summary = Summary {
            counts: job::Counts::default(),
            cancelled: true,
            broken: Vec::new(),
            entries: HashMap::new(),
            report: Default::default(),
            playlists: Default::default(),
        };
        assert_eq!(exit_of(&summary), Success::code(130));
        summary.cancelled = false;
        assert_eq!(exit_of(&summary), Success::OK);
    }

    fn grid_row(verdict: rekordbox_import_report::GridVerdict) -> rekordbox_import_report::GridRow {
        rekordbox_import_report::GridRow {
            track: rekordbox_import_report::TrackRef {
                who: "A - T".into(),
                artist: Some("A".into()),
                title: "T".into(),
                rekordbox_id: 1,
                location: "/a".into(),
            },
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

    #[test]
    fn a_grids_only_run_that_could_not_read_the_library_exits_non_zero() {
        use rekordbox_import_report::GridVerdict;
        let mut summary = Summary {
            counts: job::Counts::default(),
            cancelled: false,
            broken: Vec::new(),
            entries: HashMap::new(),
            report: Default::default(),
            playlists: Default::default(),
        };
        summary
            .report
            .grid_rows
            .push(grid_row(GridVerdict::Unchanged));
        assert_eq!(exit_of(&summary), Success::OK);
        summary.report.grid_rows.push(grid_row(GridVerdict::Unread));
        assert_eq!(exit_of(&summary), Success::code(1));
    }

    #[test]
    fn the_grids_only_ports_refuse_every_read_delivery_and_ingest() {
        let stick = TestStick::of(&["One"]);
        let file = host::scanned(&stick.files, &stick.track("One").audio_path).unwrap();
        let refused =
            SendError::Failed(Failure::Broken(MissingReason::Refused("grids only".into())));
        assert_eq!(refuse_fetch(&file, Keep::Hashes).unwrap_err(), refused);
        let wanted = InboxPath::new("rekordbox-STICK/x/One.aiff").unwrap();
        assert_eq!(
            refuse_deliver(&file, &stick.content("One"), &wanted, None).unwrap_err(),
            refused
        );
        assert!(refuse_ingest(&wanted).is_err());
    }

    /// The grids-only re-read through the CLI's own ports: a dry run writes nothing and says it
    /// would, the report file has the row, and the real run upgrades the grid, exits 0 and never
    /// touches an audio port (a refusal would have broken the track).
    #[test]
    fn a_grids_only_dry_run_writes_nothing_and_reports_and_the_real_run_upgrades() {
        use rekordbox_import_report::{GridVerdict, Mode};
        use track_matcher::MatchConfidence;
        let stick = TestStick::with_grid(
            &["One"],
            library_ipc_client::BeatGridInfo::new(
                500,
                library_ipc_client::Bpm::from_f32(128.0).unwrap(),
                4,
            ),
        );
        // what a release before ADR-069 stored: the stick's grid in hundredths
        let evidence = &stick.track("One").track;
        let rekordbox_xml::xml::TempoKind::Constant(constant) =
            evidence.tempo.classify(evidence.average_bpm)
        else {
            panic!("a constant grid");
        };
        let legacy = music_facts::BeatGrid {
            fine: None,
            method: Some(music_facts::GridMethod::RekordboxStick),
            ..rekordbox_roundtrip::grid_from_constant(&constant)
        };
        let node = TestNode::new(entity('x'));
        node.library.seed(
            &entity('d'),
            music_facts::MusicValue::BeatGrid(legacy),
            library_ipc_client::rekordbox_source("0.60.0"),
        );
        let by_metadata = |_: &RekordboxTrack| {
            Ok(MatchResult::Definitive(
                entity('d'),
                MatchConfidence::ArtistTitleDuration,
            ))
        };
        let discard = |_: &Staged| {};
        let host = StickHost::new(
            &node.library.backend,
            &stick.files,
            &stick.collection,
            LABEL,
            &by_metadata,
            Transport {
                fetch: &refuse_fetch,
                deliver: &refuse_deliver,
                discard: &discard,
                ingest: &refuse_ingest,
            },
            &|_| {},
            library_scan::HashCache::load(None, library_scan::KeyScheme::path()),
        );
        let selection = Selection {
            mode: Mode::GridsOnly,
            ..Selection::default()
        };
        let tracks = stick.refs();
        let origin = Origin::Stick {
            label: LABEL.into(),
        };
        let run = |dry_run: bool| {
            host::run(
                &host,
                &Job {
                    selection: &selection,
                    playlists: &stick.collection.playlists,
                    tracks: &tracks,
                },
                RunWith {
                    mode: selection.mode,
                    dry_run,
                    origin: origin.clone(),
                    writer_version: "0.66.0",
                    cancelled: &|| false,
                    sleep: &mut |_| {},
                    progress: &mut |_| {},
                },
            )
        };

        let (summary, energy) = run(true);
        assert_eq!(node.library.write_count(), 0, "a dry run writes nothing");
        assert_eq!(
            summary.report.grid_rows[0].verdict,
            GridVerdict::FinerPrecision
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("grids.tsv");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let exit = crate::rekordbox::finish_run(
            &stick.collection,
            &summary,
            energy,
            &origin,
            true,
            Some(path.clone()),
            &mut out,
            &mut err,
        )
        .unwrap();
        assert_eq!(exit, Success::OK);
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("would be written"), "{out}");
        assert!(out.contains("Report: "), "{out}");
        let tsv = std::fs::read_to_string(&path).unwrap();
        assert_eq!(tsv.lines().count(), 2, "{tsv}");
        assert!(tsv.contains("FinerPrecision"), "{tsv}");

        let (summary, _) = run(false);
        assert_eq!(exit_of(&summary), Success::OK);
        assert_eq!(summary.counts.broken, 0);
        assert_eq!(
            node.library.write_count(),
            2,
            "the grid asserted and the old retracted"
        );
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
