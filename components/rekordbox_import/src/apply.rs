//! The apply stage: everything after matching, for the collection of any input.

use crate::energy::{Bases, EnergySync};
use crate::enrich::Enricher;
use crate::origin::Origin;
use crate::precision::ImportInput;
use crate::report::{self, track_ref, Candidate, Problem};
use crate::selection;
use crate::stick;
use crate::words;
use crate::ImportError;
use library_ipc_client::{ClientError, ContentHash, TrackInfo};
use library_search::TrackQuery;
use playlist_import::{
    write_playlist_lines, LibraryTrackLookup, LookupError, SanitizedPlaylistName,
};
use rekordbox_import_report as data;
use rekordbox_xml::RekordboxTrack;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use track_formatter::PlaylistLine;
use track_matcher::{CandidateTrack, MatchResult};

/// The lines a playlist file states for `entries`: a library track is its line, and every
/// entry that does not resolve is a `# missing:` comment at its position (ADR-057 amendment
/// 2026-12-11). Nothing is dropped silently, and a later run that brings the track in replaces
/// the playlist without the comment.
pub fn playlist_lines(
    library: &mdma_client::LibraryBackend,
    entries: &[report::Entry],
    origin: &Origin,
) -> Result<Vec<PlaylistLine>, ClientError> {
    entries
        .iter()
        .map(|entry| match entry {
            report::Entry::Track(hash) => library
                .get_track(hash)
                .map(|track| PlaylistLine::Track(Box::new(track))),
            report::Entry::Missing { who, reason } => Ok(PlaylistLine::Missing {
                who: who.clone(),
                reason: format!(
                    "{}; {}",
                    words::missing_reason(reason, origin.absent_reason()),
                    origin.label()
                ),
            }),
            report::Entry::Ambiguous { who, candidates } => Ok(PlaylistLine::Ambiguous {
                who: who.clone(),
                reason: format!(
                    "{}; {}",
                    words::missing_reason(&data::MissingReason::Ambiguous, origin.absent_reason()),
                    origin.label()
                ),
                candidates: candidates.clone(),
            }),
        })
        .collect()
}

/// What the plan of a stick ([`plan_resolved`]) covers: the selection, and the `--report` file
/// to write. A plan writes nothing, so there is no dry-run switch: a real stick run is the
/// per-track job ([`crate::job`]), the one real-run path of a stick.
#[derive(Debug, Clone, Default)]
pub struct PlanOptions {
    pub report: Option<std::path::PathBuf>,
    pub selection: data::Selection,
}

/// The plan of a stick (its dry run): the stick applied like any collection with nothing
/// written, saying what the resolution decided. The playlists the selection chooses are
/// planned unless the playlists kind is off.
///
/// The stick has no exchange state: energy is merged against fresh bases (every base 0 stars)
/// (ADR-057 decision 6). The facts are planned as the stick source of `writer_version`.
/// `origin` (the stick's) names it in the `# missing:` lines of playlists. BPM, key and beat
/// grid are always applied: rekordbox is the master for them on a stick (ADR-057). Cues,
/// energy, metadata and playlists follow `options.selection.kinds`.
#[allow(clippy::too_many_arguments)]
pub fn plan_resolved(
    playlists: &[rekordbox_xml::RekordboxPlaylist],
    resolution: &stick::Resolution<'_>,
    options: PlanOptions,
    writer_version: &str,
    origin: Origin,
    library: &mdma_client::LibraryBackend,
    progress: &mut dyn FnMut(Progress),
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<(), ImportError> {
    plan_report(
        playlists,
        resolution,
        options,
        writer_version,
        origin,
        library,
        progress,
    )
    .finish(out, err)
    .map(|_| ())
}

/// [`plan_resolved`] without the printing: the plan of a stick as data (a host that pages it,
/// the node, reads `report`; a stopped plan has its [`ImportRun::error`]).
pub fn plan_report(
    playlists: &[rekordbox_xml::RekordboxPlaylist],
    resolution: &stick::Resolution<'_>,
    options: PlanOptions,
    writer_version: &str,
    origin: Origin,
    library: &mdma_client::LibraryBackend,
    progress: &mut dyn FnMut(Progress),
) -> ImportRun {
    let PlanOptions { report, selection } = options;
    let options = ImportOptions {
        playlist: None,
        all_playlists: selection.kinds().playlists,
        report,
        dry_run: true,
        selection,
    };
    let energy = Some(EnergySync::new(Bases::unrecorded(), true));
    // The bases it gives back are dropped, not kept: nothing is remembered of a stick.
    let mut run = import_collection(
        Collection {
            playlists,
            results: &resolution.results,
            input: ImportInput::stick(writer_version),
            origin,
            skipped: resolution.skipped(),
        },
        Some(resolution.buckets()),
        options,
        library,
        energy,
        &mut *progress,
    );
    done(progress);
    // What the reader could not read was said before the import; it leads the report.
    run.report
        .warnings
        .splice(0..0, resolution.warnings().iter().cloned());
    run
}

/// Where an import is, for a host that shows progress: `done` of `total` in a phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub done: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Writing the playlists.
    Playlists,
    /// Enriching the matched tracks with their facts.
    Facts,
    /// The import is over and its lines are about to be printed: a host that shows a
    /// progress line clears it now.
    Done,
}

impl std::fmt::Display for Phase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Playlists => "playlists",
            Self::Facts => "tracks",
            Self::Done => "done",
        })
    }
}

/// The import is over: tell `progress`, before the lines are printed.
fn done(progress: &mut dyn FnMut(Progress)) {
    progress(Progress {
        phase: Phase::Done,
        done: 0,
        total: 0,
    });
}

/// For callers that show no progress.
pub fn no_progress(_: Progress) {}

/// The metadata ladder for one rekordbox track, as a matcher over the node's library.
pub(crate) fn match_by_metadata(
    track: &RekordboxTrack,
    lookup: &impl track_matcher::TrackLookup,
) -> MatchResult {
    let candidate = CandidateTrack {
        isrc: None,
        artist: if track.artist.is_empty() {
            None
        } else {
            Some(track.artist.clone())
        },
        title: if track.name.is_empty() {
            None
        } else {
            Some(track.name.clone())
        },
        duration_secs: if track.total_time > 0 {
            Some(track.total_time)
        } else {
            None
        },
    };
    track_matcher::match_track(&candidate, lookup)
}

/// Run `matching` with the metadata ladder over the library `lookup` searches.
///
/// The matches become writes to the node, so `lookup` must search the node itself (the
/// caller picks it): a stale replica would give fewer matches and the import would
/// replace a good playlist with a partial one. A failed library search is an error,
/// never "not in library".
pub fn with_metadata_matcher<S, E, T>(
    lookup: &LibraryTrackLookup<S>,
    matching: impl FnOnce(&dyn Fn(&RekordboxTrack) -> MatchResult) -> T,
) -> Result<T, LookupError>
where
    S: Fn(&TrackQuery) -> Result<Vec<TrackInfo>, E>,
    E: std::fmt::Display,
{
    let matched = matching(&|track| match_by_metadata(track, lookup));
    lookup.check()?;
    Ok(matched)
}

/// Match each rekordbox track to the library `lookup` searches (see
/// [`with_metadata_matcher`]).
///
/// The one matching pass: everything in `apply_import` (summary, playlists, enrichment,
/// report) is derived from these results.
pub fn match_tracks<'a, S, E>(
    tracks: &'a [RekordboxTrack],
    lookup: &LibraryTrackLookup<S>,
) -> Result<Vec<(&'a RekordboxTrack, MatchResult)>, LookupError>
where
    S: Fn(&TrackQuery) -> Result<Vec<TrackInfo>, E>,
    E: std::fmt::Display,
{
    with_metadata_matcher(lookup, |by_metadata| {
        tracks
            .iter()
            .map(|track| (track, by_metadata(track)))
            .collect()
    })
}

/// What an import does with the matched collection.
pub struct ImportOptions {
    pub playlist: Option<SanitizedPlaylistName>,
    pub all_playlists: bool,
    pub report: Option<std::path::PathBuf>,
    pub dry_run: bool,
    /// Which playlists and orphaned tracks are imported, in which order, and which optional
    /// kinds of fact are applied. The default is everything.
    pub selection: data::Selection,
}

/// What an input stage hands the apply stage, whichever input it read: the playlists, the
/// match result of each track, and how the input states its facts. There is nothing here
/// that names an input; the apply stage has no branch on one.
pub struct Collection<'a> {
    pub playlists: &'a [rekordbox_xml::RekordboxPlaylist],
    pub results: &'a [(&'a RekordboxTrack, MatchResult)],
    /// The source the facts are written as, and the precision they are compared at
    /// (ADR-057 decisions 3 and 8).
    pub input: ImportInput,
    /// Where the collection came from: the input stage builds it, and the playlists name it in
    /// their `# missing:` lines.
    pub origin: Origin,
    /// Tracks the input left out of `results` and why (a stick's deleted and purged files).
    /// Playlists name them in their `# missing:` lines.
    pub skipped: &'a [(&'a RekordboxTrack, stick::Skip)],
}

/// What an import did, as data, and what stopped it, if anything. The report is filled as far
/// as the import got.
pub struct ImportRun {
    pub report: data::ImportReport,
    /// The bases to keep (see [`apply_import`]).
    pub bases: Option<Bases>,
    error: Option<ImportError>,
}

impl ImportRun {
    /// What stopped the import, if anything.
    pub fn error(&self) -> Option<&ImportError> {
        self.error.as_ref()
    }

    /// The lines of the report ([`words::render`]).
    pub fn lines(&self) -> words::Lines {
        words::render(&self.report)
    }

    /// Print what was done, and give the bases to keep, or the error that stopped the
    /// import: that error comes before a failure to print.
    pub fn finish(
        self,
        out: &mut impl Write,
        err: &mut impl Write,
    ) -> Result<Option<Bases>, ImportError> {
        let printed = self.lines().print(out, err);
        match self.error {
            Some(error) => Err(error),
            None => printed.map(|()| self.bases).map_err(ImportError::from),
        }
    }
}

/// Everything after matching: summary, report, playlists, enrichment and energy.
/// Works on the collection of any input, and prints what it did.
///
/// With `enrich` (the energy merge, from the loaded bases) the facts and the energy are
/// written too, and the bases to keep are returned (none for a dry run, or without
/// `enrich`). The report, summaries, warnings and per-fact lines go to `out` and `err`,
/// worded by [`words`] from the data [`import_collection`] returns.
pub fn apply_import(
    collection: Collection<'_>,
    options: ImportOptions,
    library: &mdma_client::LibraryBackend,
    enrich: Option<EnergySync>,
    progress: &mut dyn FnMut(Progress),
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<Option<Bases>, ImportError> {
    let run = import_collection(collection, None, options, library, enrich, &mut *progress);
    done(progress);
    run.finish(out, err)
}

/// [`apply_import`] without the printing: what was done (or, with `dry_run`, would be) as an
/// [`data::ImportReport`]. `buckets` is how the input resolved its files, when it did.
/// `progress` is told how far the import is, as it goes.
pub fn import_collection(
    collection: Collection<'_>,
    buckets: Option<data::Buckets>,
    options: ImportOptions,
    library: &mdma_client::LibraryBackend,
    enrich: Option<EnergySync>,
    progress: &mut dyn FnMut(Progress),
) -> ImportRun {
    let mut report = data::ImportReport {
        dry_run: options.dry_run,
        buckets,
        ..data::ImportReport::default()
    };
    let (bases, error) =
        match import_into(&mut report, collection, options, library, enrich, progress) {
            Ok(bases) => (bases, None),
            Err(error) => (None, Some(error)),
        };
    ImportRun {
        report,
        bases,
        error,
    }
}

/// The problems of the match as the report states them (`words` decides which it says).
fn problems_of(problems: &[Problem<'_>]) -> Vec<data::Problem> {
    problems
        .iter()
        .map(|p| match p {
            Problem::Unmatched { track, .. } => data::Problem::Unmatched {
                track: track_ref(track),
            },
            Problem::Ambiguous {
                track, candidates, ..
            } => data::Problem::Ambiguous {
                track: track_ref(track),
                candidates: candidates
                    .iter()
                    .map(|c| c.hash.as_str().to_string())
                    .collect(),
            },
            Problem::Weak {
                track, candidate, ..
            } => data::Problem::Weak {
                track: track_ref(track),
                reason: p.reason(),
                library: candidate.hash.as_str().to_string(),
            },
            Problem::Shared {
                track, candidate, ..
            } => data::Problem::Shared {
                track: track_ref(track),
                reason: p.reason(),
                library: candidate.hash.as_str().to_string(),
            },
            Problem::GridConflict { track, .. } => data::Problem::GridConflict {
                track: track_ref(track),
            },
            Problem::VariableTempo { track, .. } => data::Problem::VariableTempo {
                track: track_ref(track),
                reason: p.reason(),
            },
        })
        .collect()
}

/// Every matched hash as the library's own hash of that track, asked once per distinct hash.
///
/// A hash can be spelled in more than one way (a short hash, a hash the library merged into
/// another); the library answers to all of them with the same track. Facts, grids, energy,
/// the summary and the report must all see one identity per library track, so the match
/// results are rewritten to the library's hash before anything is derived from them. A hash
/// the library cannot answer for stays as it is.
///
/// **Invariant:** from here on, everything is decided once per library track (a grid, an
/// energy, a dry-run plan), however many rekordbox tracks matched it.
pub(crate) fn canonical_results<'a>(
    results: &[(&'a RekordboxTrack, MatchResult)],
    library: &mdma_client::LibraryBackend,
) -> Vec<(&'a RekordboxTrack, MatchResult)> {
    let mut known: std::collections::HashMap<ContentHash, ContentHash> = Default::default();
    let mut canonical = |hash: &ContentHash| -> ContentHash {
        known
            .entry(hash.clone())
            .or_insert_with(|| {
                library
                    .get_track(hash)
                    .map_or_else(|_| hash.clone(), |track| track.content_hash)
            })
            .clone()
    };
    results
        .iter()
        .map(|(track, result)| {
            let mut result = result.clone();
            if let MatchResult::Definitive(hash, _) | MatchResult::Weak { hash, .. } = &mut result {
                *hash = canonical(hash);
            }
            (*track, result)
        })
        .collect()
}

fn import_into(
    doc: &mut data::ImportReport,
    collection: Collection<'_>,
    options: ImportOptions,
    library: &mdma_client::LibraryBackend,
    enrich: Option<EnergySync>,
    progress: &mut dyn FnMut(Progress),
) -> Result<Option<Bases>, ImportError> {
    let Collection {
        playlists,
        results,
        input,
        origin,
        skipped: left_out,
    } = collection;
    let ImportOptions {
        playlist,
        all_playlists,
        report: report_path,
        dry_run,
        selection,
    } = options;

    let canonical = canonical_results(results, library);
    let collection = canonical.as_slice();
    // One rule with the job: only the tracks the selection visits are decided (their grids, their
    // counts and problems, their facts); an excluded track, or one only in a playlist that is not
    // chosen, is none of it. The playlists still name every track (`entries` below).
    let visited: HashSet<u32> = selection::visit_order(
        &selection,
        playlists,
        collection.iter().map(|(track, _)| track.track_id),
    )
    .into_iter()
    .collect();
    let visited_results: Vec<(&RekordboxTrack, MatchResult)> = collection
        .iter()
        .filter(|(track, _)| visited.contains(&track.track_id))
        .cloned()
        .collect();
    let results = visited_results.as_slice();
    let summary = report::summarize(results);
    debug_assert_eq!(summary.total(), results.len());
    // Definitive and weak matches both go into playlists and get enriched.
    let matched = report::matched(results);
    doc.matches = data::MatchCounts {
        matched: matched.len(),
        ambiguous: summary.ambiguous,
        unmatched: summary.unmatched,
        weak: summary.weak,
        shared: summary.shared,
        variable_tempos: summary.variable_tempos,
        grid_conflicts: summary.grid_conflicts,
    };
    // The grid per library track: decided once, from all its rekordbox copies.
    let grid_choices = report::grid_choices(results);

    // The report rows, from the same match results. The candidates' details are
    // only fetched for a report: they are not needed otherwise.
    let problems = report::problems(results, |hash| {
        if report_path.is_none() {
            return Candidate::bare(hash.clone());
        }
        match library.get_track(hash) {
            Ok(info) => Candidate::from_track(&info),
            Err(e) => Candidate::failed(hash.clone(), e.to_string()),
        }
    });
    let lookup_failures = problems
        .iter()
        .flat_map(|p| p.candidates())
        .filter(|c| c.lookup_failed())
        .count();
    doc.problems = problems_of(&problems);
    // What `--all-playlists` would do with the selected playlists: written below, and the
    // source of the name problems in the report.
    let chosen = selection::selected_playlists(&selection.playlists, playlists);
    let mut plan = report::plan_playlists(playlists, &chosen, playlist.as_ref().map(|p| p.name()));
    let covers_playlists = all_playlists || report_path.is_some();
    let report_data = report::Report {
        problems,
        // The name problems of the playlists an `--all-playlists` import would write.
        issues: if covers_playlists {
            std::mem::take(&mut plan.issues)
        } else {
            report::NameIssues::default()
        },
    };

    if let Some(report_path) = &report_path {
        // Written with --dry-run too: it is a report, not a change to the library.
        std::fs::write(report_path, report::render_tsv(&report_data)).map_err(|error| {
            ImportError::Report {
                path: report_path.clone(),
                error,
            }
        })?;
        doc.tsv = Some(data::TsvReport {
            path: report_path.display().to_string(),
            lookup_failures,
        });
    }

    if all_playlists {
        doc.playlists.collisions = report_data.issues.collisions.clone();
    }

    let mut playlists_done = data::PlaylistTally::default();
    let write_all_playlists = all_playlists && selection.kinds().playlists;
    let wrote_playlists = playlist.is_some() || write_all_playlists;
    // Every playlist entry is classified once here; the counts, the report and the lines that
    // are written all come from these.
    let entries = report::Entries::new(collection, left_out, &selection.exclude);

    // Create --playlist if requested: one playlist of the whole collection, every track that
    // does not resolve a `# missing:` line, written as every playlist is.
    if let Some(arg) = playlist {
        if let Some(note) = arg.change_note() {
            doc.warnings.push(data::Warning {
                track: None,
                kind: data::WarningKind::PlaylistNameChanged { note },
            });
        }
        let name = arg.name();
        let collection = entries.collection();
        let (tracks, missing) = report::counts(&collection);
        let mut change = data::PlaylistChange {
            name: name.as_str().to_string(),
            from: None,
            tracks,
            replaces: None,
            missing,
        };

        if !dry_run {
            let created = playlist_lines(library, &collection, &origin)
                .and_then(|lines| write_playlist_lines(library, name, &lines))
                .map_err(ImportError::Playlist)?;
            change.replaces = Some(!created);
            playlists_done.replaced += usize::from(!created);
        }
        playlists_done.written += 1;
        doc.playlists.changes.push(change);
    }

    // Create --all-playlists
    if write_all_playlists {
        // The plan covers the selected playlists only, in selection order.
        for rb_playlist in &plan.empty {
            doc.playlists.skipped.push(data::SkippedPlaylist {
                playlist: rb_playlist.name.clone(),
                reason: "no entries".to_string(),
            });
            playlists_done.skipped += 1;
        }
        for skipped in &report_data.issues.skipped {
            doc.playlists.skipped.push(skipped.clone());
            playlists_done.skipped += 1;
        }
        for (done, planned) in plan.writes.iter().enumerate() {
            progress(Progress {
                phase: Phase::Playlists,
                done,
                total: plan.writes.len(),
            });
            let rb_playlist = planned.source;
            let target = &planned.target;
            let classified = entries.playlist(rb_playlist);
            let (tracks, missing) = report::counts(&classified);
            doc.playlists
                .unresolved
                .extend(report::unresolved(&rb_playlist.name, &classified));
            let mut change = data::PlaylistChange {
                name: target.name().as_str().to_string(),
                from: Some(rb_playlist.name.clone()),
                tracks,
                replaces: None,
                missing,
            };

            if dry_run {
                playlists_done.written += 1;
                doc.playlists.changes.push(change);
            } else {
                let written = playlist_lines(library, &classified, &origin)
                    .and_then(|lines| write_playlist_lines(library, target.name(), &lines));
                match written {
                    Ok(created) => {
                        change.replaces = Some(!created);
                        playlists_done.written += 1;
                        playlists_done.replaced += usize::from(!created);
                        doc.playlists.changes.push(change);
                    }
                    Err(e) => {
                        doc.warnings.push(data::Warning {
                            track: None,
                            kind: data::WarningKind::PlaylistWriteFailed {
                                playlist: change.name,
                                error: e.to_string(),
                            },
                        });
                        playlists_done.failed += 1;
                    }
                }
            }
        }
    }
    if wrote_playlists {
        doc.playlists.tally = Some(playlists_done);
    }

    // Enrich BPM/Key facts
    let mut bases = None;
    if let Some(mut energy) = enrich {
        // The tracks the selection picks, in the order it visits them.
        let by_id: HashMap<u32, &(&RekordboxTrack, ContentHash)> =
            matched.iter().map(|m| (m.0.track_id, m)).collect();
        let visited: Vec<(&RekordboxTrack, ContentHash)> = selection::visit_order(
            &selection,
            playlists,
            results.iter().map(|(track, _)| track.track_id),
        )
        .into_iter()
        .filter_map(|id| by_id.get(&id).map(|m| (*m).clone()))
        .collect();
        // With the energy kind off, nothing of the energy runs: the merge is not fed, not
        // finished, and no bases are handed back to be kept.
        let with_energy = selection.kinds().energy;
        let enriched = Enricher::new(library, input, dry_run, selection.mode).matched(
            &visited,
            &grid_choices,
            with_energy.then_some(&mut energy),
            &mut |done, total| {
                progress(Progress {
                    phase: Phase::Facts,
                    done,
                    total,
                })
            },
        );
        doc.changes.extend(enriched.changes.iter().cloned());
        doc.warnings.extend(enriched.warnings.iter().cloned());

        if with_energy {
            // Rating and energy (ADR-034): the merge's own report.
            let (merged, to_save) = energy.finish();
            doc.facts = Some(data::FactTallies {
                energy: merged.tally,
                ..enriched.facts
            });
            doc.changes.extend(merged.changes);
            doc.warnings.extend(merged.warnings);
            doc.energy_conflicts = merged.conflicts;
            bases = to_save;
        } else {
            doc.facts = Some(enriched.facts);
        }
    }

    Ok(bases)
}

/// `--enrich` against a library that keeps the facts it is sent and projects them back:
/// the summary must be exactly what was written, and an import repeated must write nothing.
#[cfg(test)]
mod enrich_tests {
    use super::*;
    use crate::enrich::EnrichReport;
    use crate::precision::Precision;
    use crate::test_support::FakeLibrary;
    use library_ipc_client::{rekordbox_source, LibraryRequest};
    use library_ipc_client::{Bpm, FactSource};
    use music_facts::{BeatGrid, CueKind, GridMethod, MusicValue};
    use pretty_assertions::assert_eq;
    use rekordbox_roundtrip::Stars;
    use rekordbox_xml::xml::PositionMark;
    use rekordbox_xml::xml::TempoSet;
    use rstest::rstest;
    use std::collections::HashMap;
    use track_matcher::MatchConfidence;

    fn hash() -> ContentHash {
        ContentHash::new(format!("sha256:{}", "a".repeat(64)))
    }

    /// The import-specific helpers of the shared fake library.
    impl FakeLibrary {
        /// The beat-grid facts the library holds for the test track.
        fn stored_grids(&self) -> Vec<MusicValue> {
            self.facts_of(&hash())
                .into_iter()
                .filter(|f| matches!(f, MusicValue::BeatGrid { .. }))
                .collect()
        }

        /// The XML input: its source and its precision.
        fn enrich(&self, tracks: &[RekordboxTrack], dry_run: bool) -> EnrichReport {
            self.enrich_from(tracks, dry_run, ImportInput::xml(env!("CARGO_PKG_VERSION")))
        }

        /// Every source the library was sent a write or retract as, in order.
        fn sources(&self) -> Vec<FactSource> {
            self.writes()
                .iter()
                .map(|request| match request {
                    LibraryRequest::WriteFact { source, .. }
                    | LibraryRequest::RetractFact { source, .. } => {
                        source.clone().expect("the import states its source")
                    }
                    other => panic!("not a write: {other:?}"),
                })
                .collect()
        }

        fn enrich_from(
            &self,
            tracks: &[RekordboxTrack],
            dry_run: bool,
            input: ImportInput,
        ) -> EnrichReport {
            let hashes = vec![hash(); tracks.len()];
            self.enrich_hashes(tracks, &hashes, dry_run, input)
        }

        /// `enrich_from` for tracks matched to the given library hashes, one each.
        fn enrich_hashes(
            &self,
            tracks: &[RekordboxTrack],
            hashes: &[ContentHash],
            dry_run: bool,
            input: ImportInput,
        ) -> EnrichReport {
            self.enrich_with(tracks, hashes, dry_run, input, None)
        }

        /// `enrich_hashes` that merges the ratings too, with `energy`.
        fn enrich_with(
            &self,
            tracks: &[RekordboxTrack],
            hashes: &[ContentHash],
            dry_run: bool,
            input: ImportInput,
            energy: Option<&mut EnergySync>,
        ) -> EnrichReport {
            let raw: Vec<(&RekordboxTrack, track_matcher::MatchResult)> = tracks
                .iter()
                .zip(hashes)
                .map(|(t, h)| {
                    (
                        t,
                        track_matcher::MatchResult::Definitive(
                            h.clone(),
                            MatchConfidence::ArtistTitleDuration,
                        ),
                    )
                })
                .collect();
            // As the import does, before anything is derived from the results.
            let results = canonical_results(&raw, &self.backend);
            let matched = report::matched(&results);
            let choices = report::grid_choices(&results);
            Enricher::new(
                &self.backend,
                input,
                dry_run,
                data::Mode::Import(kinds_without_metadata()),
            )
            .matched(&matched, &choices, energy, &mut |_, _| {})
        }

        /// What the energy merge of an XML import of `tracks` (matched to `hashes`) does.
        fn energy_of(
            &self,
            tracks: &[RekordboxTrack],
            hashes: &[ContentHash],
            dry_run: bool,
        ) -> crate::EnergyReport {
            let mut energy = fresh_energy(dry_run);
            self.enrich_with(
                tracks,
                hashes,
                dry_run,
                ImportInput::xml(env!("CARGO_PKG_VERSION")),
                Some(&mut energy),
            );
            energy.finish().0
        }
    }

    /// The lines the grid changes of a report are listed as.
    fn grid_lines(report: &EnrichReport) -> Vec<String> {
        report.grid_changes().filter_map(words::grid_line).collect()
    }

    /// The lines of stdout an enrichment `report` is worded as.
    fn said(report: &EnrichReport, dry_run: bool) -> words::Lines {
        words::render(&data::ImportReport {
            dry_run,
            facts: Some(report.facts),
            changes: report.changes.clone(),
            warnings: report.warnings.clone(),
            ..data::ImportReport::default()
        })
    }

    fn rb(artist: &str, first_beat_ms: i32) -> RekordboxTrack {
        RekordboxTrack {
            name: "Sunrise".to_string(),
            artist: artist.to_string(),
            total_time: 300,
            average_bpm: Some(128.0),
            tonality: Some("8A".to_string()),
            tempo: TempoSet::single(crate::test_support::tempo_on_downbeat(first_beat_ms, 128.0))
                .into(),
            cues: rekordbox_xml::Cues::Stated(vec![PositionMark {
                name: String::new(),
                mark_type: 0,
                start_seconds: 1.0,
                end_seconds: None,
                num: -1,
            }]),
            ..RekordboxTrack::default()
        }
    }

    type Tally = data::FactTally;

    fn tally(applied: usize, unchanged: usize) -> Tally {
        Tally {
            applied,
            unchanged,
            ..Tally::default()
        }
    }

    #[test]
    fn the_summary_counts_exactly_the_facts_written() {
        let lib = FakeLibrary::new();
        let report = lib.enrich(&[rb("Someone", 500)], false);
        assert_eq!(
            (
                report.facts.bpm,
                report.facts.key,
                report.facts.beat_grid,
                report.facts.cues
            ),
            (tally(1, 0), tally(1, 0), tally(1, 0), tally(1, 0))
        );
        assert_eq!(
            grid_lines(&report),
            vec![
                "Someone - Sunrise: no grid \u{2192} first beat 500 ms, 128.00 bpm, 4/bar (no \
                 grid in MDMA)"
                    .to_string()
            ]
        );
        assert_eq!(report.changes.len(), report.applied(), "one line per write");
        assert_eq!(report.applied(), lib.write_count());
    }

    /// A rekordbox grid at 0.000 replaces MDMA's 156 ms grid, and the report lists it.
    #[test]
    fn a_grid_at_zero_replaces_mdmas_and_the_report_lists_the_change() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 156)], false);
        let before = lib.write_count();

        let report = lib.enrich(&[rb("Someone", 0)], false);
        assert_eq!(report.facts.beat_grid, tally(1, 0));
        assert_eq!(lib.write_count() - before, 2, "one retract, one write");
        assert_eq!(
            grid_lines(&report),
            vec![
                "Someone - Sunrise: first beat 156 ms, 128.00 bpm, 4/bar \u{2192} first beat 0 \
                 ms, 128.00 bpm, 4/bar (edited in rekordbox)"
                    .to_string()
            ]
        );
        let summary = said(&report, false).out.join("\n");
        assert!(
            summary.contains("    grid: Someone - Sunrise: first beat 156 ms"),
            "{summary}"
        );

        // The same XML again: equal grid, nothing written, nothing listed.
        let again = lib.enrich(&[rb("Someone", 0)], false);
        assert_eq!(again.facts.beat_grid, tally(0, 1));
        assert_eq!(again.grid_changes().count(), 0);
    }

    #[test]
    fn a_key_that_does_not_parse_is_named_in_the_report() {
        let mut track = rb("Someone", 500);
        track.tonality = Some("H#m".to_string());
        let lib = FakeLibrary::new();
        let report = lib.enrich(&[track], false);
        let err = said(&report, false).err;
        assert!(
            err.contains(&"Someone - Sunrise: key \"H#m\" not understood".to_string()),
            "{err:?}"
        );
        assert_eq!(report.facts.key.failed, 1);
    }

    #[test]
    fn a_dry_run_lists_the_grid_changes_too() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 156)], false);
        let report = lib.enrich(&[rb("Someone", 0)], true);
        assert_eq!(report.grid_changes().count(), 1);
    }

    #[test]
    fn importing_the_same_xml_again_writes_nothing_and_applies_nothing() {
        let lib = FakeLibrary::new();
        let tracks = [rb("Someone", 500)];
        lib.enrich(&tracks, false);
        let written = lib.write_count();

        let again = lib.enrich(&tracks, false);
        assert_eq!(lib.write_count(), written, "no fact is written twice");
        assert_eq!(again.applied(), 0);
        assert_eq!(
            again,
            EnrichReport {
                facts: data::FactTallies {
                    bpm: tally(0, 1),
                    key: tally(0, 1),
                    beat_grid: tally(0, 1),
                    cues: tally(0, 1),
                    ..data::FactTallies::default()
                },
                ..EnrichReport::default()
            }
        );
    }

    /// `rb` with its one cue replaced by a memory cue named `name` at 32000 ms.
    fn rb_cue(name: &str) -> RekordboxTrack {
        let mut track = rb("Someone", 500);
        track.cues = rekordbox_xml::Cues::Stated(vec![PositionMark {
            name: name.to_string(),
            mark_type: 0,
            start_seconds: 32.0,
            end_seconds: None,
            num: -1,
        }]);
        track
    }

    /// Cue writes made by importing `second` after `first`.
    fn cue_writes_of_second(first: &str, second: &str) -> usize {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb_cue(first)], false);
        lib.enrich(&[rb_cue(second)], false).facts.cues.applied
    }

    #[test]
    fn an_unlabelled_cue_matches_a_labelled_one_at_the_same_position() {
        assert_eq!(cue_writes_of_second("Drop", ""), 0);
    }

    /// A relabelled cue is a new claim: the old one is retracted (an import restates rekordbox's
    /// cues), so one retract and one write.
    #[test]
    fn two_different_labels_at_one_position_are_still_a_write() {
        assert_eq!(cue_writes_of_second("Drop", "Break"), 2);
    }

    /// A dry run predicts the real run's retract, lists it, and writes nothing.
    #[test]
    fn a_dry_run_predicts_the_cue_retract_and_lists_it() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb_cue("Drop")], false);
        let before = lib.write_count();
        let dry = lib.enrich(&[rb_cue("Break")], true);
        assert_eq!(lib.write_count(), before, "a dry run writes nothing");
        assert_eq!(dry.facts.cues.applied, 2);
        let said = said(&dry, true).out.join("\n");
        assert!(said.contains("[dry-run] Would retract"), "{said}");
        let real = lib.enrich(&[rb_cue("Break")], false);
        assert_eq!(real.facts.cues, dry.facts.cues);
    }

    #[test]
    fn a_labelled_cue_over_an_unlabelled_one_is_a_write() {
        assert_eq!(cue_writes_of_second("", "Drop"), 2);
    }

    #[test]
    fn copies_of_one_track_write_each_fact_once() {
        let lib = FakeLibrary::new();
        let report = lib.enrich(&[rb("Someone", 500), rb("Someone", 500)], false);
        assert_eq!(report.applied(), lib.write_count());
        assert_eq!(report.applied(), 4);
        assert_eq!(report.facts.bpm, tally(1, 1));
    }

    #[test]
    fn a_changed_grid_retracts_the_old_one_and_counts_one_applied() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 500)], false);
        let before = lib.write_count();
        let report = lib.enrich(&[rb("Someone", 750)], false);
        assert_eq!(report.facts.beat_grid, tally(1, 0));
        assert_eq!(report.applied(), 1);
        assert_eq!(lib.write_count() - before, 2, "one retract, one write");
    }

    #[test]
    fn copies_that_disagree_on_the_grid_are_kept_local_and_write_no_grid() {
        let lib = FakeLibrary::new();
        let report = lib.enrich(&[rb("Someone", 500), rb("Someone", 750)], false);
        assert_eq!(
            report.facts.beat_grid,
            Tally {
                kept_local: 1,
                ..Tally::default()
            }
        );
        assert_eq!(report.applied(), lib.write_count());
    }

    #[test]
    fn a_dry_run_writes_nothing_and_says_what_it_would_apply() {
        let lib = FakeLibrary::new();
        let report = lib.enrich(&[rb("Someone", 500)], true);
        assert_eq!(lib.write_count(), 0);
        assert_eq!(report.applied(), 4);
        assert!(said(&report, true)
            .out
            .iter()
            .any(|line| line.contains("would apply 1")));
    }

    #[test]
    fn a_dry_run_counts_each_fact_of_duplicate_copies_once() {
        let lib = FakeLibrary::new();
        let report = lib.enrich(&[rb("Someone", 500), rb("Someone", 500)], true);
        assert_eq!(lib.write_count(), 0);
        assert_eq!(report.applied(), 4, "what the real import would write");
        assert_eq!(report.facts.bpm, tally(1, 1));
        assert_eq!(report.facts.cues, tally(1, 1));
        assert_eq!(
            report.applied(),
            {
                let real = FakeLibrary::new();
                real.enrich(&[rb("Someone", 500), rb("Someone", 500)], false)
                    .applied()
            },
            "the dry run predicts the real run"
        );
    }

    // ── #204: the counts and the change lines agree, dry run and real ────────────

    /// The grid change lines of a report, and how many grid writes it counts.
    fn grid_lines_and_count(report: &EnrichReport) -> (usize, usize) {
        (
            report.grid_changes().count(),
            report.facts.beat_grid.applied,
        )
    }

    /// A rekordbox track whose second TEMPO anchor is off the first one's grid: a
    /// variable tempo, whose first-anchor grid at `first_beat_ms` is only a truncation.
    fn rb_variable(first_beat_ms: i32) -> RekordboxTrack {
        let mut track = rb("Someone", first_beat_ms);
        let first = crate::test_support::tempo_on_downbeat(first_beat_ms, 128.0);
        let mut second = first.clone();
        second.inizio_seconds += 60.1;
        track.tempo = TempoSet::new(vec![first, second]).into();
        track
    }

    fn truncation(first_beat_ms: i32) -> MusicValue {
        grid_with(first_beat_ms, None)
    }

    /// Two rekordbox tracks matched to one library track by two spellings of its hash
    /// are one grid write, and the dry run counts and lists it once, as the real run does.
    #[test]
    fn a_library_track_met_by_two_hashes_is_written_and_listed_once_in_a_dry_run() {
        let tracks = [rb("Kohra", 500), rb("Kohra", 500)];
        let spellings = [hash(), hash_b()];
        let run = |dry_run| {
            let lib = FakeLibrary::new();
            lib.alias(&hash_b(), &hash());
            let report = lib.enrich_hashes(
                &tracks,
                &spellings,
                dry_run,
                ImportInput::xml(env!("CARGO_PKG_VERSION")),
            );
            (grid_lines_and_count(&report), report.applied())
        };
        let (dry, real) = (run(true), run(false));
        assert_eq!(real.0, (1, 1), "the real run writes and lists it once");
        assert_eq!(dry, real, "the dry run predicts the real run");
    }

    /// A truncation grid that another source asserted cannot be retracted by the
    /// import: it is not a write, in a real run or in a dry run, however often it runs.
    #[test]
    fn a_truncation_grid_of_another_source_is_never_counted_as_applied() {
        let lib = FakeLibrary::new();
        lib.seed(
            &hash(),
            truncation(500),
            library_ipc_client::user_fact_source("0"),
        );
        let tracks = [rb_variable(500)];

        for _ in 0..2 {
            let real = lib.enrich(&tracks, false);
            assert_eq!(
                real.facts.beat_grid,
                tally(0, 1),
                "the retract finds nothing"
            );
        }
        let dry = lib.enrich(&tracks, true);
        assert_eq!(
            grid_lines_and_count(&dry).1,
            0,
            "a dry run cannot tell whose grid it is: it counts no write"
        );
        assert_eq!(
            (
                dry.facts.beat_grid.unknown_source,
                grid_lines_and_count(&dry).0
            ),
            (1, 1),
            "it lists the retract as conditional, and counts it as unknown"
        );
        assert_eq!(lib.stored_grids(), vec![truncation(500)]);
    }

    /// A stored grid with a method was written by a rekordbox import (both inputs write as
    /// the rekordbox source), so a retract finds it: the dry run counts and lists it, as the
    /// real run does.
    #[test]
    fn a_truncation_grid_with_a_method_is_a_certain_retract_in_a_dry_run() {
        let tracks = [rb_variable(500)];
        let run = |dry_run| {
            let lib = FakeLibrary::new();
            lib.seed(
                &hash(),
                grid_with(500, Some(GridMethod::RekordboxXml)),
                rekordbox_source("any"),
            );
            grid_lines_and_count(&lib.enrich(&tracks, dry_run))
        };
        assert_eq!(run(true), (1, 1));
        assert_eq!(run(false), (1, 1));
    }

    /// Two spellings of one library track, whose rekordbox copies disagree on the grid:
    /// one conflict, nothing written, in a dry run as in a real run.
    #[test]
    fn spellings_of_one_track_with_disagreeing_grids_are_one_conflict() {
        let tracks = [rb("Kohra", 500), rb("Kohra", 750)];
        let spellings = [hash(), hash_b()];
        for dry_run in [true, false] {
            let lib = FakeLibrary::new();
            lib.alias(&hash_b(), &hash());
            let report = lib.enrich_hashes(
                &tracks,
                &spellings,
                dry_run,
                ImportInput::xml(env!("CARGO_PKG_VERSION")),
            );
            assert_eq!(report.facts.beat_grid.kept_local, 1, "dry_run {dry_run}");
            assert_eq!(report.facts.beat_grid.applied, 0);
            let conflicts = report
                .changes
                .iter()
                .filter(|c| c.action() == data::ChangeAction::Conflict)
                .count();
            assert_eq!(conflicts, 1);
            assert_eq!(lib.stored_grids(), vec![]);
        }
    }

    /// No `grid:` line is listed twice, whatever mix of spellings and copies matched a track.
    #[test]
    fn no_grid_line_is_listed_twice() {
        let tracks = [rb("Kohra", 500), rb("Kohra", 500), rb("Kohra", 500)];
        let spellings = [hash(), hash_b(), hash()];
        for dry_run in [true, false] {
            let lib = FakeLibrary::new();
            lib.alias(&hash_b(), &hash());
            let report = lib.enrich_hashes(
                &tracks,
                &spellings,
                dry_run,
                ImportInput::xml(env!("CARGO_PKG_VERSION")),
            );
            assert_eq!(grid_lines(&report).len(), 1, "dry_run {dry_run}");
        }
    }

    /// Energy is merged once per library track: a dry run predicts the real run when several
    /// rekordbox copies (and spellings) matched it.
    #[test]
    fn energy_of_copies_of_one_track_is_merged_once_and_a_dry_run_predicts_it() {
        let tracks = [rb("Someone", 500), rb("Someone", 500)];
        let spellings = [hash(), hash_b()];
        let with_rating = |rating| tracks.clone().map(|t| RekordboxTrack { rating, ..t });
        let run = |dry_run| {
            let lib = FakeLibrary::new();
            lib.alias(&hash_b(), &hash());
            let report = lib.energy_of(&with_rating(204), &spellings, dry_run);
            (
                report.tally.applied,
                report.tally.unchanged,
                report.changes.len(),
            )
        };
        assert_eq!(run(false), (1, 1, 1));
        assert_eq!(run(true), run(false));
    }

    /// Copies that rate a library track differently are a conflict: no energy is written.
    #[test]
    fn copies_rating_a_track_differently_are_an_energy_conflict() {
        let mut tracks = [rb("Someone", 500), rb("Someone", 500)];
        tracks[0].rating = 204;
        tracks[1].rating = 102;
        let spellings = [hash(), hash_b()];
        for dry_run in [true, false] {
            let lib = FakeLibrary::new();
            lib.alias(&hash_b(), &hash());
            let report = lib.energy_of(&tracks, &spellings, dry_run);
            assert_eq!(
                (report.tally.applied, report.tally.kept_local),
                (0, 1),
                "dry {dry_run}"
            );
            assert_eq!(report.conflicts.len(), 1);
            assert_eq!(report.conflicts[0].ours, None);
            let energy_writes = lib.writes().iter().filter(|r| {
                matches!(r, LibraryRequest::WriteFact { fact, .. }
                    if matches!(fact, library_ipc_client::OpenMusicValue::Known(MusicValue::Energy(_))))
            }).count();
            assert_eq!(energy_writes, 0);
        }
    }

    /// A truncation the import itself wrote is retracted: counted once, listed once, and
    /// a repeat finds nothing to do.
    #[test]
    fn a_truncation_retract_is_counted_and_listed_once_and_a_repeat_is_quiet() {
        let lib = FakeLibrary::new();
        lib.seed(&hash(), truncation(500), rekordbox_source("any"));
        let tracks = [rb_variable(500)];

        let real = lib.enrich(&tracks, false);
        assert_eq!(grid_lines_and_count(&real), (1, 1));
        assert_eq!(lib.stored_grids(), vec![]);

        for dry_run in [true, false] {
            let again = lib.enrich(&tracks, dry_run);
            assert_eq!(grid_lines_and_count(&again), (0, 0), "dry_run {dry_run}");
        }
    }

    #[test]
    fn a_bpm_that_does_not_parse_warns_and_counts_as_failed_but_zero_is_none() {
        let lib = FakeLibrary::new();
        let mut broken = rb("Someone", 500);
        broken.average_bpm = Some(5000.0);
        let report = lib.enrich(&[broken], false);
        assert_eq!(report.facts.bpm.failed, 1);
        assert_eq!(report.facts.bpm.applied, 0);

        // rekordbox writes AverageBpm="0.00" for a track it has not analysed: no BPM.
        let mut unanalysed = rb("Someone", 500);
        unanalysed.average_bpm = Some(0.0);
        let report = FakeLibrary::new().enrich(&[unanalysed], false);
        assert_eq!(report.facts.bpm, Tally::default());
    }

    // ── provenance: the input stage chooses the source ───────────────────────────

    fn usb_input() -> ImportInput {
        ImportInput::stick("test")
    }

    fn all_from(lib: &FakeLibrary, expected: &FactSource) -> bool {
        let sources = lib.sources();
        !sources.is_empty() && sources.iter().all(|s| s.same_source(expected))
    }

    #[test]
    fn the_xml_input_writes_every_fact_as_the_rekordbox_source() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 500)], false);
        // A changed grid: a retract and a write, both as the XML source.
        lib.enrich(&[rb("Someone", 750)], false);
        assert!(all_from(&lib, &rekordbox_source("any")));
    }

    #[test]
    fn a_stick_input_writes_and_retracts_every_fact_as_the_rekordbox_source() {
        let lib = FakeLibrary::new();
        lib.enrich_from(&[rb("Someone", 500)], false, usb_input());
        lib.enrich_from(&[rb("Someone", 750)], false, usb_input());
        assert!(all_from(&lib, &rekordbox_source("any")));
    }

    #[test]
    fn the_energy_is_written_as_the_source_the_input_chose() {
        let lib = FakeLibrary::new();
        let (_, _, exchange) =
            applied_from(&lib, usb_input(), options(false), Some(fresh_energy(false)));
        assert!(exchange.is_some());
        let energy_writes = lib
            .writes()
            .iter()
            .filter(|r| {
                matches!(r, LibraryRequest::WriteFact { fact, .. }
                    if matches!(fact, library_ipc_client::OpenMusicValue::Known(MusicValue::Energy(_))))
            })
            .count();
        assert_eq!(energy_writes, 1);
        assert!(all_from(&lib, &rekordbox_source("any")));
    }

    // ── precision: compare at the precision of the incoming input ────────────────

    /// A precision with the given steps, for inputs coarser than any real one.
    fn steps(time_ms: u32, bpm_hundredths: u32) -> Precision {
        Precision::new(time_ms, bpm_hundredths)
    }

    fn input_at(precision: Precision) -> ImportInput {
        ImportInput {
            precision,
            ..ImportInput::xml(env!("CARGO_PKG_VERSION"))
        }
    }

    #[rstest]
    // whole ms (the stick, and the XML's 3 decimals of seconds): exact
    #[case::whole_equal(1, 1234, 1234, true)]
    #[case::whole_one_off(1, 1234, 1235, false)]
    // 10 ms steps: the current fact is rounded to the nearest 10 first
    #[case::tens_rounds_down(10, 1230, 1234, true)]
    #[case::tens_rounds_up(10, 1240, 1236, true)]
    #[case::tens_half_rounds_up(10, 1240, 1235, true)]
    #[case::tens_beyond(10, 1230, 1236, false)]
    #[case::tens_far(10, 1250, 1234, false)]
    fn a_time_is_current_when_the_fact_rounded_to_the_precision_equals_it(
        #[case] step: u32,
        #[case] incoming: u32,
        #[case] current: u32,
        #[case] expected: bool,
    ) {
        assert_eq!(steps(step, 1).same_ms(incoming, current), expected);
    }

    #[rstest]
    #[case::hundredths_equal(1, 12800, 12800, true)]
    #[case::hundredths_one_off(1, 12800, 12801, false)]
    #[case::tenths_agree(10, 12800, 12804, true)]
    #[case::tenths_beyond(10, 12800, 12806, false)]
    fn a_tempo_is_current_when_the_fact_rounded_to_the_precision_equals_it(
        #[case] step: u32,
        #[case] incoming: u32,
        #[case] current: u32,
        #[case] expected: bool,
    ) {
        // `Bpm` is built from hundredths through its f32 form (exact, ADR-057 decision 2).
        let at = |h: u32| Bpm::from_f32(h as f32 / 100.0).unwrap();
        assert_eq!(steps(1, step).same_bpm(at(incoming), at(current)), expected);
    }

    #[test]
    fn the_xml_and_stick_precisions_are_whole_ms_and_hundredths() {
        assert_eq!(Precision::XML, steps(1, 1));
        // (a stick lists every beat, so its exact grids are compared by them: ADR-069 §5)
        assert_eq!(Precision::STICK, steps(1, 1).by_beats());
    }

    #[test]
    fn a_loop_is_the_same_cue_when_its_length_agrees_at_the_precision() {
        let at = steps(10, 1);
        let looped = |length_ms| CueKind::Loop { length_ms };
        assert!(at.same_cue_kind(&looped(2_000), &looped(2_004)));
        assert!(!at.same_cue_kind(&looped(2_000), &looped(2_006)));
        assert!(!at.same_cue_kind(&looped(2_000), &CueKind::Memory));
        assert!(at.same_cue_kind(&CueKind::Hot, &CueKind::Hot));
    }

    #[test]
    fn an_equal_grid_at_the_xml_precision_writes_nothing_and_a_different_one_is_listed() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 1234)], false);
        let before = lib.write_count();

        // XML Inizio "1.234" is 1234 ms: the fact is current.
        let same = lib.enrich(&[rb("Someone", 1234)], false);
        assert_eq!(same.facts.beat_grid, tally(0, 1));
        assert_eq!(lib.write_count(), before);

        // "1.235" is beyond the XML's precision: written, listed old -> new.
        let other = lib.enrich(&[rb("Someone", 1235)], false);
        assert_eq!(other.facts.beat_grid, tally(1, 0));
        assert_eq!(lib.write_count() - before, 2, "one retract, one write");
        assert_eq!(
            grid_lines(&other),
            vec![
                "Someone - Sunrise: first beat 1234 ms, 128.00 bpm, 4/bar \u{2192} first beat \
                 1235 ms, 128.00 bpm, 4/bar (edited in rekordbox)"
            ]
        );
    }

    fn grid_with(first_beat_ms: i32, method: Option<GridMethod>) -> MusicValue {
        MusicValue::BeatGrid(BeatGrid {
            method,
            ..BeatGrid::new(first_beat_ms, Bpm::from_f32(128.0).unwrap(), 4)
        })
    }

    #[test]
    fn each_input_writes_its_grid_with_its_method() {
        let xml = FakeLibrary::new();
        xml.enrich(&[rb("Someone", 500)], false);
        assert_eq!(
            xml.stored_grids(),
            vec![grid_with(500, Some(GridMethod::RekordboxXml))]
        );

        let stick = FakeLibrary::new();
        stick.enrich_from(&[rb("Someone", 500)], false, usb_input());
        assert_eq!(
            stick.stored_grids(),
            vec![grid_with(500, Some(GridMethod::RekordboxStick))]
        );
    }

    #[test]
    fn an_xml_grid_equal_to_a_stored_stick_grid_writes_nothing() {
        let lib = FakeLibrary::new();
        lib.enrich_from(&[rb("Someone", 1234)], false, usb_input());
        let before = lib.write_count();

        let report = lib.enrich(&[rb("Someone", 1234)], false);
        assert_eq!(report.facts.beat_grid, tally(0, 1));
        assert_eq!(report.grid_changes().count(), 0);
        assert_eq!(lib.write_count(), before, "0 writes");
        assert_eq!(
            lib.stored_grids(),
            vec![grid_with(1_234, Some(GridMethod::RekordboxStick))],
            "the stick grid stays, with its method"
        );
    }

    #[test]
    fn a_superseded_grid_is_retracted_by_its_stored_method_and_really_goes() {
        let lib = FakeLibrary::new();
        lib.enrich_from(&[rb("Someone", 500)], false, usb_input());
        // An XML grid that differs supersedes the stick grid: the retract names the
        // stored value, method included, so the fact goes.
        lib.enrich(&[rb("Someone", 750)], false);
        assert_eq!(
            lib.stored_grids(),
            vec![grid_with(750, Some(GridMethod::RekordboxXml))]
        );

        // A grid stored without a method (written before methods) is retracted as
        // stored, without one.
        let old = FakeLibrary::new();
        old.backend
            .write_fact_as(&hash(), grid_with(500, None), &rekordbox_source("any"))
            .unwrap();
        old.enrich(&[rb("Someone", 750)], false);
        assert_eq!(
            old.stored_grids(),
            vec![grid_with(750, Some(GridMethod::RekordboxXml))]
        );
    }

    #[test]
    fn a_grid_that_agrees_within_the_incoming_precision_writes_nothing() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 1234)], false);
        let before = lib.write_count();
        let coarse = input_at(steps(10, 1));

        // 1234 rounds to 1230 at 10 ms: the incoming 1230 is current, the finer fact stays.
        let agrees = lib.enrich_from(&[rb("Someone", 1230)], false, coarse.clone());
        assert_eq!(agrees.facts.beat_grid, tally(0, 1));
        assert_eq!(agrees.grid_changes().count(), 0);
        assert_eq!(lib.write_count(), before, "0 writes");

        // 1250 differs beyond the precision: written, old -> new.
        let differs = lib.enrich_from(&[rb("Someone", 1250)], false, coarse);
        assert_eq!(differs.facts.beat_grid, tally(1, 0));
        let lines = grid_lines(&differs);
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].contains("first beat 1234 ms, 128.00 bpm, 4/bar \u{2192} first beat 1250 ms"),
            "{}",
            lines[0]
        );
    }

    #[test]
    fn a_cue_that_agrees_within_the_incoming_precision_writes_nothing() {
        let at = |start_seconds: f64| {
            let mut track = rb("Someone", 500);
            track.cues = rekordbox_xml::Cues::Stated(vec![PositionMark {
                start_seconds,
                ..track.cues.marks()[0].clone()
            }]);
            track
        };
        let lib = FakeLibrary::new();
        lib.enrich(&[at(32.004)], false);
        let coarse = input_at(steps(10, 1));

        // 32004 rounds to 32000 at 10 ms.
        let agrees = lib.enrich_from(&[at(32.000)], false, coarse.clone());
        assert_eq!(agrees.facts.cues, tally(0, 1));
        let differs = lib.enrich_from(&[at(32.020)], false, coarse);
        // The old cue is no longer stated: retracted, and the new one written.
        assert_eq!(differs.facts.cues, tally(2, 0));
    }

    #[test]
    fn a_bpm_that_agrees_within_the_incoming_precision_writes_nothing() {
        let with_bpm = |bpm: f32| RekordboxTrack {
            average_bpm: Some(bpm),
            ..rb("Someone", 500)
        };
        let lib = FakeLibrary::new();
        lib.enrich(&[with_bpm(128.04)], false);
        let coarse = input_at(steps(1, 10));
        let before = lib.write_count();

        assert_eq!(
            lib.enrich_from(&[with_bpm(128.0)], false, coarse.clone())
                .facts
                .bpm,
            tally(0, 1)
        );
        assert_eq!(lib.write_count(), before, "0 writes");
        assert_eq!(
            lib.enrich_from(&[with_bpm(128.2)], false, coarse).facts.bpm,
            tally(1, 0)
        );
    }

    #[test]
    fn the_summary_names_every_kind_and_outcome() {
        let report = EnrichReport {
            facts: data::FactTallies {
                bpm: tally(3, 120),
                ..data::FactTallies::default()
            },
            ..EnrichReport::default()
        };
        let summary = said(&report, false).out.join("\n");
        assert!(summary.contains("Enrich (3 fact(s) written):"), "{summary}");
        assert!(
            summary.contains(
                "BPM          applied 3, unchanged 120, kept local 0 (conflict), kept MDMA edit 0, \
                 failed 0"
            ),
            "{summary}"
        );
        for kind in ["Key", "Beat grid", "Memory cues"] {
            assert!(summary.contains(kind), "{summary}");
        }
    }

    #[test]
    fn a_track_without_artist_is_named_by_its_title() {
        assert_eq!(report::who(&rb("", 0)), "Sunrise");
        assert_eq!(report::who(&rb("  ", 0)), "Sunrise");
        assert_eq!(report::who(&rb("Someone", 0)), "Someone - Sunrise");
    }

    /// One matched track (id 1, a rekordbox grid at 0 ms and four stars), one the library
    /// does not have (id 2), and a playlist of both.
    fn collection() -> (Vec<RekordboxTrack>, Vec<rekordbox_xml::RekordboxPlaylist>) {
        let mut matched = rb("Someone", 0);
        matched.track_id = 1;
        matched.rating = 204;
        let lost = RekordboxTrack {
            track_id: 2,
            name: "Lost".to_string(),
            artist: "Nobody".to_string(),
            location: "file://localhost/music/lost.mp3".to_string(),
            ..RekordboxTrack::default()
        };
        let playlist = rekordbox_xml::RekordboxPlaylist {
            name: "Warm up".to_string(),
            path: vec!["Warm up".to_string()],
            track_ids: vec![1, 2],
        };
        (vec![matched, lost], vec![playlist])
    }

    /// What `apply_import` printed to stdout and to stderr for `collection()`, and the
    /// bases it gave back to keep.
    fn applied(
        lib: &FakeLibrary,
        options: ImportOptions,
        enrich: Option<EnergySync>,
    ) -> (String, String, Option<Bases>) {
        applied_from(
            lib,
            ImportInput::xml(env!("CARGO_PKG_VERSION")),
            options,
            enrich,
        )
    }

    /// [`applied`] for a collection that came from `input`.
    fn applied_from(
        lib: &FakeLibrary,
        input: ImportInput,
        options: ImportOptions,
        enrich: Option<EnergySync>,
    ) -> (String, String, Option<Bases>) {
        let (tracks, playlists) = collection();
        let results = vec![
            (
                &tracks[0],
                MatchResult::Definitive(hash(), MatchConfidence::ArtistTitleDuration),
            ),
            (
                &tracks[1],
                MatchResult::NoMatch(track_matcher::NoMatchReason::NoTrackWithArtistTitle),
            ),
        ];
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let exchange = apply_import(
            Collection {
                playlists: &playlists,
                results: &results,
                input,
                origin: xml_origin(),
                skipped: &[],
            },
            options,
            &lib.backend,
            enrich,
            &mut no_progress,
            &mut out,
            &mut err,
        )
        .expect("the import");
        (
            String::from_utf8(out).expect("utf-8"),
            String::from_utf8(err).expect("utf-8"),
            exchange,
        )
    }

    fn options(dry_run: bool) -> ImportOptions {
        ImportOptions {
            playlist: None,
            all_playlists: false,
            report: None,
            dry_run,
            selection: data::Selection::default(),
        }
    }

    /// The default kinds but metadata: for the tests of the other kinds, which count their own
    /// writes and lines (the metadata kind has its own tests, `metadata::tests`).
    fn kinds_without_metadata() -> data::Kinds {
        data::Kinds {
            metadata: false,
            ..data::Kinds::default()
        }
    }

    /// `options` with the metadata kind off: for the goldens of the other kinds' lines.
    fn without_metadata(options: ImportOptions) -> ImportOptions {
        ImportOptions {
            selection: data::Selection {
                mode: data::Mode::Import(data::Kinds {
                    metadata: false,
                    ..options.selection.kinds()
                }),
                ..options.selection
            },
            ..options
        }
    }

    fn xml_origin() -> Origin {
        Origin::Xml {
            file: "test.xml".to_string(),
        }
    }

    fn stick_origin() -> Origin {
        Origin::Stick {
            label: "DJ".to_string(),
        }
    }

    /// A fresh energy merge: every base is 0 stars.
    fn fresh_energy(dry_run: bool) -> EnergySync {
        EnergySync::new(Bases::unrecorded(), dry_run)
    }

    #[test]
    fn an_import_with_enrich_prints_the_summary_the_unmatched_and_the_grid_change() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 156)], false);
        let before = lib.write_count();

        let (out, err, exchange) = applied(
            &lib,
            without_metadata(options(false)),
            Some(fresh_energy(false)),
        );
        assert_eq!(
            (out.as_str(), err.as_str()),
            (EXPECTED_OUT_ENRICH, EXPECTED_ERR_ENRICH)
        );
        // The grid is retracted and written, and the energy written.
        assert_eq!(lib.write_count() - before, 3);
        let exchange = exchange.expect("a real run gives the exchange to save");
        assert_eq!(exchange.base(&hash()), Stars::from_rating(204));
    }

    #[test]
    fn a_dry_run_names_the_playlist_and_the_energy_it_would_write() {
        let lib = FakeLibrary::new();
        let options = ImportOptions {
            playlist: Some(SanitizedPlaylistName::new("imported").unwrap()),
            all_playlists: true,
            ..without_metadata(options(true))
        };

        let (out, err, exchange) = applied(&lib, options, Some(fresh_energy(true)));
        assert_eq!(
            (out.as_str(), err.as_str()),
            (EXPECTED_OUT_DRY, EXPECTED_ERR_DRY)
        );
        assert_eq!(lib.write_count(), 0, "a dry run writes nothing");
        assert_eq!(exchange, None, "a dry run saves no base");
    }

    #[test]
    fn an_import_without_enrich_writes_no_facts_and_gives_no_exchange() {
        let lib = FakeLibrary::new();
        let (out, _, exchange) = applied(&lib, options(false), None);
        assert!(!out.contains("Enrich"), "{out}");
        assert_eq!(lib.write_count(), 0);
        assert_eq!(exchange, None);
    }

    // ── the stick input (ADR-057): a stick built in memory, the node's answers faked ─────

    use crate::ladder::Bucket;
    use crate::stick::{resolve, stick_keeping, stick_of, Skip};

    /// The node has this very file.
    fn same_file() -> Bucket {
        Bucket::SameFile {
            converted: false,
            entity: hash(),
        }
    }
    use cdj_media::anlz::{CueSpan, HotCueSlot};
    use cdj_media::encoding::{Bpm as StickBpm, Millis};
    use cdj_media::export::{Grid, NewTrack};

    fn hash_b() -> ContentHash {
        ContentHash::new(format!("sha256:{}", "b".repeat(64)))
    }

    fn path_of(title: &str) -> String {
        format!("/Contents/Artist/Album/{title}.aiff")
    }

    /// A four star track with a key, a tempo, a constant grid, a hot cue A and a memory cue.
    fn stick_track(title: &str) -> NewTrack {
        NewTrack {
            title: title.to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            file_name: format!("{title}.aiff"),
            sample_rate: 44_100,
            frames: 44_100 * 240,
            sample_depth: 16,
            file_size: 1_000,
            rating: 4,
            key: "8A".to_string(),
            tempo: Some(StickBpm::from_centi(12_800)),
            grid: Grid::Constant {
                first_beat: Millis::new(500),
                tempo: StickBpm::from_centi(12_800),
            },
            hot_cues: vec![(HotCueSlot::A, CueSpan::Point(Millis::new(1_234)))],
            memory_cues: vec![CueSpan::Point(Millis::new(777))],
            ..NewTrack::default()
        }
    }

    /// Five tracks, one in each bucket the node can put a file in, and what it says of them.
    fn stick_and_states() -> (pioneer_import::StickCollection, HashMap<String, Bucket>) {
        let stick = stick_of(
            ["Same", "Other", "Gone", "Bin", "Lost"]
                .map(stick_track)
                .to_vec(),
        );
        let new = || Bucket::New {
            hashes: library_scan::test_support::hashes(1),
        };
        let states = HashMap::from([
            (path_of("Same"), same_file()),
            (path_of("Other"), new()),
            (path_of("Gone"), Bucket::Skipped(Skip::Deleted)),
            (path_of("Bin"), Bucket::Skipped(Skip::Purged)),
            (path_of("Lost"), new()),
        ]);
        (stick, states)
    }

    /// The metadata ladder: the library has "Other" (as a different file), nothing else.
    fn ladder(track: &RekordboxTrack) -> MatchResult {
        if track.name == "Other" {
            MatchResult::Definitive(hash_b(), MatchConfidence::ArtistTitleDuration)
        } else {
            MatchResult::NoMatch(track_matcher::NoMatchReason::NoTrackWithArtistTitle)
        }
    }

    /// The plan of the stick of `stick_and_states()`: what went to stdout and stderr.
    fn plan_stick_of(lib: &FakeLibrary) -> (String, String) {
        let (stick, states) = stick_and_states();
        let resolution = resolve(&stick.tracks, &states, ladder);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        plan_resolved(
            &stick.playlists,
            &resolution,
            PlanOptions::default(),
            env!("CARGO_PKG_VERSION"),
            stick_origin(),
            &lib.backend,
            &mut no_progress,
            &mut out,
            &mut err,
        )
        .expect("the plan");
        (
            String::from_utf8(out).expect("utf-8"),
            String::from_utf8(err).expect("utf-8"),
        )
    }

    /// A real run of the stick of `stick_and_states()`: the job, in memory.
    fn run_stick_of(lib: &FakeLibrary) -> crate::test_support::StickRun {
        let (stick, states) = stick_and_states();
        crate::test_support::run_stick(lib, &stick, &states, ladder, data::Selection::default())
    }

    /// The library tracks a fact was written to, by hash.
    fn written_to(lib: &FakeLibrary) -> std::collections::BTreeSet<String> {
        lib.writes()
            .iter()
            .filter_map(|request| match request {
                LibraryRequest::WriteFact { hash, .. } => Some(hash.as_str().to_owned()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_stick_run_writes_to_the_tracks_the_library_has_only_as_the_rekordbox_source() {
        let lib = FakeLibrary::new();
        let run = run_stick_of(&lib);

        // The same file and the other file get facts; the skipped and the unmatched get none.
        assert_eq!(
            written_to(&lib),
            [hash(), hash_b()]
                .iter()
                .map(|h| h.as_str().to_owned())
                .collect(),
            "{}\n{}",
            run.out,
            run.err
        );
        assert!(all_from(&lib, &rekordbox_source("any")));
        assert_eq!(run.summary.counts.applied, 2);
    }

    #[test]
    fn the_plan_of_a_stick_says_its_buckets() {
        let lib = FakeLibrary::new();
        let (out, err) = plan_stick_of(&lib);
        assert_eq!(lib.write_count(), 0, "a plan writes nothing");

        // The buckets are said, each with the tier or the reason.
        for line in [
            "Stick: 5 tracks",
            "  1 same file (content)",
            "  1 matched by metadata (different file)",
            "  1 skipped (deleted on the node; not matched, not uploaded)",
            "  1 skipped (purged on the node; not matched, not uploaded)",
            "Matched:     2 tracks",
            "Unmatched:   1 tracks",
        ] {
            assert!(out.contains(line), "{line}\n{out}");
        }
        for line in [
            "Matched by metadata (different file):\n  Artist - Other",
            "Skipped (deleted on the node):\n  Artist - Gone",
            "Skipped (purged on the node):\n  Artist - Bin",
            "1 tracks are not in the library; their audio is not imported yet",
            "Unmatched tracks:\n  Artist - Lost (Lost.aiff)",
        ] {
            assert!(err.contains(line), "{line}\n{err}");
        }
    }

    #[test]
    fn a_stick_run_carries_every_fact_of_the_stick() {
        let lib = FakeLibrary::new();
        run_stick_of(&lib);
        let facts: Vec<MusicValue> = lib
            .writes()
            .iter()
            .filter_map(|request| match request {
                LibraryRequest::WriteFact {
                    hash: h,
                    fact: library_ipc_client::OpenMusicValue::Known(value),
                    ..
                } if *h == hash() => Some(value.clone()),
                _ => None,
            })
            .collect();
        assert!(facts.contains(&MusicValue::Bpm(Bpm::from_f32(128.0).unwrap())));
        // The stick's first bar start is at 500 ms: the grid is anchored there, as the stick
        // says it.
        let grids: Vec<BeatGrid> = facts
            .iter()
            .filter_map(|f| match f {
                MusicValue::BeatGrid(g) => Some(*g),
                _ => None,
            })
            .collect();
        let [grid] = grids.as_slice() else {
            panic!("one grid, got {grids:?}");
        };
        assert_eq!(downbeat_ms(Some(*grid)), Some(500));
        // Bar 1 is the bar of the stick's first beat (31 ms, the bar's beat 4), #250.
        assert_eq!((grid.first_beat_ms, grid.beat_one), (500, -4));
        assert_eq!(grid.bpm, Bpm::from_f32(128.0).unwrap());
        assert_eq!(grid.method, Some(GridMethod::RekordboxStick));
        // four stars: energy 8 (ADR-034)
        assert!(
            facts.contains(&MusicValue::Energy(
                library_ipc_client::EnergyLevel::new(8).unwrap()
            )),
            "{facts:?}"
        );
        let cues = facts
            .iter()
            .filter(|f| matches!(f, MusicValue::MemoryCue { .. }))
            .count();
        assert_eq!(cues, 2, "the hot cue and the memory cue");
    }

    #[test]
    fn the_plan_of_a_stick_writes_nothing_and_says_what_the_run_writes() {
        let lib = FakeLibrary::new();
        let (out, _) = plan_stick_of(&lib);
        assert_eq!(lib.write_count(), 0);
        assert!(out.contains("Enrich (dry run"), "{out}");
        // what it would do is what the real run does
        let real = FakeLibrary::new();
        run_stick_of(&real);
        // (energy has its own line, not the Enrich count: count the other writes)
        let not_energy = real
            .writes()
            .iter()
            .filter(|request| {
                !matches!(request, LibraryRequest::WriteFact { fact, .. }
                    if matches!(fact, library_ipc_client::OpenMusicValue::Known(MusicValue::Energy(_))))
            })
            .count();
        assert!(
            out.contains(&format!("{not_energy} fact(s) would be written")),
            "{out}"
        );
    }

    #[test]
    fn a_second_stick_run_writes_nothing() {
        let lib = FakeLibrary::new();
        run_stick_of(&lib);
        let written = lib.write_count();
        let out = run_stick_of(&lib).out;
        assert_eq!(lib.write_count(), written, "{out}");
        assert!(out.contains("Enrich (0 fact(s) written):"), "{out}");
        assert!(out.contains("Energy: applied 0, cleared 0, kept local 0 (conflict)"));
    }

    /// What the library holds of one track, for the round trip below: every family the stick
    /// carries (album artist and ISRC too), and a service fact the stick does not.
    fn seed_the_library_track(lib: &FakeLibrary) {
        use music_facts::{Album, Artist, DiscNumber, Isrc, Title, TrackNumber, Year};
        let user = library_ipc_client::user_fact_source("0");
        let seed = |fact: MusicValue| lib.seed(&hash(), fact, user.clone());
        seed(MusicValue::Title(Title::new("Roundtrip")));
        seed(MusicValue::Artist(Artist::new("Artist")));
        seed(MusicValue::Album(Album::new("Album")));
        seed(MusicValue::AlbumArtist(Artist::new("Various")));
        seed(MusicValue::TrackNumber(TrackNumber::new(3)));
        seed(MusicValue::DiscNumber(DiscNumber::new(2)));
        seed(MusicValue::Year(Year::new(2019)));
        seed(MusicValue::MainGenre("Techno".into()));
        seed(MusicValue::Label("Label".into()));
        seed(MusicValue::Comment("Nice".into()));
        seed(MusicValue::Isrc(Isrc::new("GBAAA1900001")));
        seed(MusicValue::Bpm(Bpm::from_f32(128.0).unwrap()));
        seed(MusicValue::Key("8A".parse().unwrap()));
        seed(MusicValue::BeatGrid(BeatGrid::new(
            500,
            Bpm::from_f32(128.0).unwrap(),
            4,
        )));
        seed(MusicValue::Energy(
            library_ipc_client::EnergyLevel::new(8).unwrap(),
        ));
        seed(MusicValue::MemoryCue {
            position_ms: 1_234,
            kind: CueKind::Hot,
            label: Some("Drop".into()),
            index: Some(0),
        });
        seed(MusicValue::MemoryCue {
            position_ms: 777,
            kind: CueKind::Memory,
            label: None,
            index: None,
        });
        lib.seed_service(&hash(), "rekordbox.composer", serde_json::json!("Comp"));
    }

    /// ROUND TRIP (ADR-057, ADR-063): the stick `pioneer_export` builds from a library track,
    /// read back and imported with every kind on into a library that holds the same track,
    /// changes nothing.
    #[test]
    fn a_stick_built_from_the_library_imports_back_as_nothing_to_write() {
        use pioneer_export::{map_track, AiffAudio, Day, KeyNotation, StickTrack};

        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        let info = lib.backend.get_track(&hash()).expect("the track");
        let audio = AiffAudio {
            channels: 2,
            frames: 44_100 * 240,
            sample_rate: 44_100,
            depth: 16,
            file_size: 1_000,
        };
        let today = Day {
            year: 2026,
            month: 12,
            day: 10,
        };
        let mapped = map_track(
            &StickTrack::tagged(info),
            &audio,
            today,
            KeyNotation::default(),
        )
        .expect("a track for the stick");
        let stick = stick_of(vec![mapped.track]);
        let states = HashMap::from([(path_of("Roundtrip"), same_file())]);

        let kinds = data::Kinds::default();
        assert!(kinds.metadata && kinds.cues && kinds.energy && kinds.playlists);
        let run = crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection::default(),
        );
        assert_eq!(run.summary.counts.applied, 1);
        assert_eq!(lib.write_count(), 0, "{}\n{}", run.out, run.err);
        assert!(run.out.contains("Metadata"), "the metadata kind ran");
    }

    /// The stick `pioneer_export` builds from the library track as it shows now, and the
    /// buckets that say the stick's one file is the library's.
    fn stick_of_library(
        lib: &FakeLibrary,
    ) -> (pioneer_import::StickCollection, HashMap<String, Bucket>) {
        stick_of_library_with(lib, |_| {})
    }

    /// [`stick_of_library`] with the stick's track changed by `edit` (its beat grid, say).
    fn stick_of_library_with(
        lib: &FakeLibrary,
        edit: impl FnOnce(&mut cdj_media::export::NewTrack),
    ) -> (pioneer_import::StickCollection, HashMap<String, Bucket>) {
        (
            stick_of(vec![stick_track_of_library(lib, edit)]),
            HashMap::from([(path_of("Roundtrip"), same_file())]),
        )
    }

    /// The stick's track `pioneer_export` makes of the library track as it shows now, changed by
    /// `edit`.
    fn stick_track_of_library(
        lib: &FakeLibrary,
        edit: impl FnOnce(&mut cdj_media::export::NewTrack),
    ) -> cdj_media::export::NewTrack {
        use pioneer_export::{map_track, AiffAudio, Day, KeyNotation, StickTrack};

        let info = lib.backend.get_track(&hash()).expect("the track");
        let mapped = map_track(
            &StickTrack::tagged(info),
            &AiffAudio {
                channels: 2,
                frames: 44_100 * 240,
                sample_rate: 44_100,
                depth: 16,
                file_size: 1_000,
            },
            Day {
                year: 2026,
                month: 12,
                day: 10,
            },
            KeyNotation::default(),
        )
        .expect("a track for the stick");
        let mut track = mapped.track;
        edit(&mut track);
        track
    }

    /// What a real rekordbox stick holds: the true fractional lattice (first beat at `t0` ms,
    /// `centi` hundredths of a BPM) with every beat rounded to whole ms on its own, the first
    /// on bar position `position` (not a downbeat when it is 2 to 4).
    fn real_stick_beats(
        t0: f64,
        centi: u32,
        position: u16,
        count: u16,
    ) -> cdj_media::anlz::BeatGrid {
        use cdj_media::anlz::Beat;
        use cdj_media::encoding::{BeatInBar, Bpm as StickBpm, Millis};
        let period = 6_000_000.0 / f64::from(centi);
        cdj_media::anlz::BeatGrid::new(
            (0..count)
                .map(|k| {
                    Beat::new(
                        BeatInBar::new((position - 1 + k) % 4 + 1).unwrap(),
                        StickBpm::from_centi(centi),
                        Millis::new((t0 + f64::from(k) * period).round() as u32),
                    )
                })
                .collect(),
        )
    }

    /// Imports a real-style stick over a library that holds what a pre-V3 import stored for it:
    /// the downbeat rebuilt from the first beat (`F + round(n · beat length)`), which a stick
    /// that rounds every beat itself can be 1 ms from. With `nudge`, the user moved that grid.
    /// `LegacyStickRebuild`: nothing is written; without a nudge the grid is unchanged, with
    /// one it stays, said so (unless the nudge lands on the stick's own downbeat: unchanged).
    fn real_stick_imports_with_no_write(
        t0: f64,
        centi: u32,
        position: u16,
        nudge: Option<i32>,
    ) -> Result<(), proptest::test_runner::TestCaseError> {
        let period = 6_000_000.0 / f64::from(centi);
        let first = (t0).round();
        let to_downbeat = f64::from((5 - u32::from(position)) % 4);
        // The pre-V3 import's arithmetic, in seconds.
        let legacy = ((first / 1000.0 + to_downbeat * (period / 1000.0)) * 1000.0).round() as i32;
        let bpm = Bpm::try_from(centi).unwrap();
        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        lib.seed(
            &hash(),
            MusicValue::Bpm(bpm),
            library_ipc_client::user_fact_source("0"),
        );
        lib.seed(
            &hash(),
            MusicValue::BeatGrid(BeatGrid {
                method: Some(GridMethod::RekordboxStick),
                ..BeatGrid::new(legacy, bpm, 4)
            }),
            library_ipc_client::rekordbox_source("0"),
        );
        if let Some(by) = nudge {
            lib.seed(
                &hash(),
                MusicValue::BeatGrid(BeatGrid::new(legacy + by, bpm, 4)),
                library_ipc_client::user_fact_source("0"),
            );
        }
        let (stick, states) = stick_of_library_with(&lib, |track| {
            track.grid = cdj_media::export::Grid::Beats(real_stick_beats(t0, centi, position, 16));
        });
        let run = crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection::default(),
        );
        // A nudge onto the downbeat the stick itself lists (the rebuild is up to 1 ms off it) is
        // the stick's grid: unchanged, not an edit.
        let stick_downbeat = real_stick_beats(t0, centi, position, 16)
            .beats()
            .get(to_downbeat as usize)
            .map(|b| i64::from(b.time().get()));
        let on_the_sticks_downbeat =
            nudge.is_some_and(|by| stick_downbeat == Some(i64::from(legacy + by)));
        let said = if nudge.is_some() && !on_the_sticks_downbeat {
            "unchanged 0, kept local 0 (conflict), kept MDMA edit 1"
        } else {
            "unchanged 1, kept local 0 (conflict), kept MDMA edit 0"
        };
        // The pre-V3 grid is the legacy rekordbox grid the stick gives in exact form: replaced once
        // (a retract and a write: ADR-069 §5), unless an edit in MDMA is shown above it.
        let upgrade = nudge.is_none();
        proptest::prop_assert_eq!(
            lib.write_count(),
            if upgrade { 2 } else { 0 },
            "t0 {} centi {} position {} nudge {:?}\n{}\n{}",
            t0,
            centi,
            position,
            nudge,
            run.out,
            run.err
        );
        proptest::prop_assert!(
            run.out.contains(said),
            "t0 {} centi {} position {} nudge {:?}\n{}",
            t0,
            centi,
            position,
            nudge,
            run.out
        );
        Ok(())
    }

    /// The case that needs the rule: 128 BPM, the first beat on bar position 3 listed at 63 ms
    /// (the lattice's 62.5), the downbeat the stick itself lists at 1 000 ms, where the pre-V3
    /// rebuild is 63 + 938 = 1 001.
    #[test]
    fn a_real_stick_whose_downbeat_is_a_ms_from_the_old_rebuild_is_unchanged_or_keeps_the_edit() {
        let beats = real_stick_beats(62.5, 12_800, 3, 16);
        let listed: Vec<u32> = beats.beats().iter().map(|b| b.time().get()).collect();
        assert_eq!(listed[..3], [63, 531, 1_000]);
        real_stick_imports_with_no_write(62.5, 12_800, 3, None).unwrap();
        real_stick_imports_with_no_write(62.5, 12_800, 3, Some(7)).unwrap();
    }

    /// A failing proptest seed: the 1 ms nudge lands exactly on the downbeat the stick lists
    /// (1 519), so the user's grid is the stick's grid and reads as unchanged.
    #[test]
    fn a_1_ms_user_nudge_onto_the_sticks_own_downbeat_is_unchanged() {
        real_stick_imports_with_no_write(112.34463856015557, 12_800, 2, Some(1)).unwrap();
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

        /// `LegacyStickRebuild` over tempos, offsets and bar positions.
        #[test]
        fn a_real_stick_imports_over_a_pre_v3_grid_with_no_write(
            t0 in 0.0f64..300.0,
            centi in any_tempo(),
            position in 2u16..=4,
            nudge in proptest::option::of(1i32..60),
        ) {
            real_stick_imports_with_no_write(t0, centi, position, nudge)?;
        }
    }

    /// The library track with rekordbox's stick grid at `first_beat_ms`, as an import wrote it.
    /// In exact form: the library after the grids-only re-read (ADR-069 §7), which a stick import
    /// finds as it is. (A legacy one is replaced once: `FinerPrecision`.) Beat 0 is the first
    /// downbeat and beat 1 starts the bar of the first beat in the track (#250, rule A).
    fn seed_rekordbox_grid(lib: &FakeLibrary, first_beat_ms: i32) {
        let grid = rekordbox_stick_grid(first_beat_ms);
        let first_in_track = grid.grid().unwrap().nearest_beat_on_track(0);
        let beat_one = i32::try_from(first_in_track.div_euclid(4) * 4).unwrap();
        seed_rekordbox(lib, BeatGrid { beat_one, ..grid });
    }

    /// Rekordbox's exact stick grid at `first_beat_ms`, 128 BPM, with beat 1 on beat 0: what an
    /// import before #250 wrote (bar 1 on the first downbeat).
    fn rekordbox_stick_grid(first_beat_ms: i32) -> BeatGrid {
        let bpm = Bpm::from_f32(128.0).unwrap();
        BeatGrid {
            method: Some(GridMethod::RekordboxStick),
            fine: Some(music_facts::FineLattice {
                nano_bpm: music_primitives::NanoBpm::from(bpm),
                first_beat_ns: i64::from(first_beat_ms) * 1_000_000,
            }),
            ..BeatGrid::new(first_beat_ms, bpm, 4)
        }
    }

    /// `grid` as rekordbox's, from an import.
    fn seed_rekordbox(lib: &FakeLibrary, grid: BeatGrid) {
        lib.seed(
            &hash(),
            MusicValue::BeatGrid(grid),
            library_ipc_client::rekordbox_source("0"),
        );
    }

    /// The user's grid edit (ADR-059): the whole grid, as the user's.
    fn seed_user_grid(lib: &FakeLibrary, first_beat_ms: i32) {
        lib.seed(
            &hash(),
            MusicValue::BeatGrid(BeatGrid::new(
                first_beat_ms,
                Bpm::from_f32(128.0).unwrap(),
                4,
            )),
            library_ipc_client::user_fact_source("0"),
        );
    }

    /// ADR-059 §5: a nudge in MDMA, then the import of the stick that gave rekordbox's grid
    /// (unchanged since): the edit stays, said so, and nothing is written.
    #[test]
    fn a_nudged_grid_is_kept_when_the_stick_is_the_one_that_gave_the_grid() {
        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        seed_rekordbox_grid(&lib, 500);
        let (stick, states) = stick_of_library(&lib);
        seed_user_grid(&lib, 520);

        let run = crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection::default(),
        );
        assert_eq!(lib.write_count(), 0, "{}\n{}", run.out, run.err);
        assert!(
            run.out.contains(
                "Beat grid    applied 0, unchanged 0, kept local 0 (conflict), \
                 kept MDMA edit 1, failed 0"
            ),
            "{}",
            run.out
        );
    }

    /// A user edit, then a stick whose rekordbox grid changed: the import's grid replaces the
    /// old rekordbox grid, which does not stay live beneath it (retracting the new one does
    /// not bring the old one back).
    #[test]
    fn a_changed_rekordbox_grid_after_a_user_edit_replaces_the_old_rekordbox_grid() {
        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        seed_rekordbox_grid(&lib, 500);
        seed_user_grid(&lib, 520);
        // The stick of a library whose rekordbox grid is 700.
        let other = FakeLibrary::new();
        seed_the_library_track(&other);
        seed_rekordbox_grid(&other, 700);
        let (stick, states) = stick_of_library(&other);

        let run = crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection::default(),
        );
        let track = lib.backend.get_track(&hash()).unwrap();
        let rekordbox = |t: &TrackInfo| downbeat_ms(t.rekordbox_beat_grid);
        assert_eq!(rekordbox(&track), Some(700), "{}\n{}", run.out, run.err);
        assert_eq!(downbeat_ms(track.beat_grid), Some(700));

        let new = track.rekordbox_beat_grid.unwrap();
        let retracted = lib
            .backend
            .retract_fact_as(&hash(), MusicValue::BeatGrid(new), &rekordbox_source("0"))
            .unwrap();
        assert!(retracted);
        let after = lib.backend.get_track(&hash()).unwrap();
        assert_eq!(
            rekordbox(&after),
            None,
            "the old rekordbox grid is not live"
        );
        assert_eq!(downbeat_ms(after.beat_grid), Some(520));
    }

    /// The grid's first downbeat in the track (its first bar start from the first beat a stick
    /// lists, `first_bar_start_ms`), whichever bar it counts as bar 1: where a stick or an XML
    /// puts its bars, compared without bar 1, which a re-read may move by whole bars (#250).
    fn downbeat_ms(grid: Option<BeatGrid>) -> Option<i64> {
        grid.and_then(|g| g.grid())
            .map(|g| i64::from(g.first_bar_start_ms()))
    }

    /// ADR-059 §4, §7, §8: a stick built from a grid whose beat 1 is off its anchor (a bar or phrase
    /// start set in MDMA) writes the downbeat from `beat_one`, and importing it back writes no grid
    /// fact.
    #[test]
    fn a_stick_built_from_a_grid_with_beat_one_off_the_anchor_imports_back_unchanged() {
        for (first, beat_one) in [(520, 3), (520, -1), (-80, 2), (100, 40)] {
            let lib = FakeLibrary::new();
            seed_the_library_track(&lib);
            seed_rekordbox_grid(&lib, 500);
            lib.seed(
                &hash(),
                MusicValue::BeatGrid(BeatGrid {
                    beat_one,
                    ..BeatGrid::new(first, Bpm::from_f32(128.0).unwrap(), 4)
                }),
                library_ipc_client::user_fact_source("0"),
            );
            let (stick, states) = stick_of_library(&lib);

            let run = crate::test_support::run_stick(
                &lib,
                &stick,
                &states,
                ladder,
                data::Selection::default(),
            );
            assert_eq!(
                lib.write_count(),
                0,
                "{first} {beat_one}\n{}\n{}",
                run.out,
                run.err
            );
        }
    }

    /// The writes an import of the stick built from a library whose grid is `first`, `beat_one`
    /// and `centi` (hundredths of a BPM, 4/4) makes, as a property result.
    fn round_trip_writes_nothing(
        first: i32,
        beat_one: i32,
        centi: u32,
    ) -> Result<(), proptest::test_runner::TestCaseError> {
        let bpm = Bpm::try_from(centi).unwrap();
        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        let user = library_ipc_client::user_fact_source("0");
        lib.seed(&hash(), MusicValue::Bpm(bpm), user.clone());
        lib.seed(
            &hash(),
            MusicValue::BeatGrid(BeatGrid {
                beat_one,
                ..BeatGrid::new(first, bpm, 4)
            }),
            user,
        );
        let (stick, states) = stick_of_library(&lib);
        let run = crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection::default(),
        );
        proptest::prop_assert_eq!(
            lib.write_count(),
            0,
            "first {} beat_one {} bpm {}\n{}\n{}",
            first,
            beat_one,
            centi,
            run.out,
            run.err
        );
        Ok(())
    }

    fn any_tempo() -> impl proptest::strategy::Strategy<Value = u32> {
        proptest::prop_oneof![
            proptest::strategy::Just(12_800u32),
            proptest::strategy::Just(12_000u32),
            6_000u32..=20_000,
        ]
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

        /// ADR-059 §7: whatever the anchor, beat 1 and tempo, the stick built from the library's
        /// grid reads back as the same bars: nothing is written. The reader anchors at the
        /// stick's own first downbeat, in the ms the stick gives it; rebuilding it from an
        /// earlier beat was 1 ms off the stored lattice at half-ms beats (first 937, beat_one 0,
        /// 128 BPM; first 1874, beat_one 10; first -470, beat_one 60; first 0, beat_one 10).
        #[test]
        fn a_stick_built_from_any_grid_imports_back_with_no_write(
            first in -2_000i32..5_000,
            beat_one in -8i32..64,
            centi in any_tempo(),
        ) {
            round_trip_writes_nothing(first, beat_one, centi)?;
        }
    }

    /// ADR-059 §7, §8: a stick built from a nudged grid, positive or negative, is the same
    /// lattice, so importing it back writes no grid fact.
    #[test]
    fn a_stick_built_from_a_nudged_grid_imports_back_as_the_same_lattice() {
        for nudged in [520, -80] {
            let lib = FakeLibrary::new();
            seed_the_library_track(&lib);
            seed_rekordbox_grid(&lib, 500);
            seed_user_grid(&lib, nudged);
            let (stick, states) = stick_of_library(&lib);

            let run = crate::test_support::run_stick(
                &lib,
                &stick,
                &states,
                ladder,
                data::Selection::default(),
            );
            assert_eq!(lib.write_count(), 0, "{nudged}\n{}\n{}", run.out, run.err);
            assert!(
                run.out.contains(
                    "Beat grid    applied 0, unchanged 1, kept local 0 (conflict), \
                     kept MDMA edit 0, failed 0"
                ),
                "{nudged}\n{}",
                run.out
            );
        }
    }

    /// rekordbox's cues, in rekordbox's terms (ADR-059 §3), under the rekordbox grid.
    fn seed_rekordbox_cues(lib: &FakeLibrary) {
        for (position_ms, kind, index) in [
            (2_000, CueKind::Hot, Some(1)),
            (3_001, CueKind::Memory, None),
        ] {
            lib.seed(
                &hash(),
                MusicValue::MemoryCue {
                    position_ms,
                    kind,
                    label: None,
                    index,
                },
                rekordbox_source("0"),
            );
        }
    }

    /// ADR-059 §3, §7, §8: the cues of a nudged grid follow their beats; a stick made
    /// afterwards names them where they now show, and importing it back writes nothing
    /// (not a second shift, not a cue fact).
    #[test]
    fn a_stick_of_a_shifted_grid_names_the_cues_where_they_show_and_reads_back_as_nothing() {
        for nudged in [520, 420] {
            let lib = FakeLibrary::new();
            seed_the_library_track(&lib);
            seed_rekordbox_grid(&lib, 500);
            seed_rekordbox_cues(&lib);
            seed_user_grid(&lib, nudged);
            let shown: Vec<u32> = lib
                .backend
                .get_track(&hash())
                .unwrap()
                .memory_cues
                .iter()
                .map(|c| c.position_ms)
                .collect();
            let by = nudged - 500;
            let moved = |ms: u32| u32::try_from(i64::from(ms) + i64::from(by)).unwrap();
            assert!(
                shown.contains(&moved(2_000)) && shown.contains(&moved(3_001)),
                "{nudged} {shown:?}"
            );
            let (stick, states) = stick_of_library(&lib);
            let before = shown_cues(&lib);

            let run = crate::test_support::run_stick(
                &lib,
                &stick,
                &states,
                ladder,
                data::Selection::default(),
            );
            assert_eq!(lib.write_count(), 0, "{nudged}\n{}\n{}", run.out, run.err);
            assert_eq!(
                shown_cues(&lib),
                before,
                "{nudged}: the cues show as before"
            );
            assert!(
                run.out.contains(
                    "Memory cues  applied 0, unchanged 4, kept local 0 (conflict), \
                     kept MDMA edit 0, failed 0"
                ),
                "{nudged}\n{}",
                run.out
            );
        }
    }

    /// The stick of the grid as rekordbox gave it, imported after the user shifted the grid:
    /// the grid edit stays and so do the cues, which show shifted; nothing is written.
    #[test]
    fn the_stick_that_gave_the_cues_reads_back_as_nothing_after_a_shift() {
        for nudged in [520, 420] {
            let lib = FakeLibrary::new();
            seed_the_library_track(&lib);
            seed_rekordbox_grid(&lib, 500);
            seed_rekordbox_cues(&lib);
            let (stick, states) = stick_of_library(&lib);
            seed_user_grid(&lib, nudged);
            let before = shown_cues(&lib);

            let run = crate::test_support::run_stick(
                &lib,
                &stick,
                &states,
                ladder,
                data::Selection::default(),
            );
            assert_eq!(lib.write_count(), 0, "{nudged}\n{}\n{}", run.out, run.err);
            assert_eq!(
                shown_cues(&lib),
                before,
                "{nudged}: the cues show as before"
            );
            assert!(
                run.out.contains(
                    "Beat grid    applied 0, unchanged 0, kept local 0 (conflict), \
                     kept MDMA edit 1, failed 0"
                ),
                "{nudged}\n{}",
                run.out
            );
        }
    }

    /// ADR-059 §3: a user's hot cue in slot B hides rekordbox's claim of it, but the claim is
    /// still live. Importing the stick that gave it again writes nothing and counts the cue
    /// unchanged, not rewritten on every import.
    #[test]
    fn a_rekordbox_cue_hidden_by_a_user_cue_is_current_on_reimport() {
        let lib = library_with_rekordbox_grid(500);
        seed_rekordbox_cues(&lib); // hot 1 at 2000 (slot B) and a memory cue at 3001
        let (stick, states) = stick_of_library(&lib);
        lib.seed(
            &hash(),
            MusicValue::CueOnBeat {
                beat: 4,
                kind: CueKind::Hot,
                label: None,
                index: Some(1),
                loop_beats: None,
                offset_ms: 0,
                loop_end_offset_ms: 0,
            },
            library_ipc_client::user_fact_source("0"),
        );
        let before = shown_cues(&lib);
        assert!(
            before.iter().all(|c| c.position_ms != 2_000),
            "rekordbox's B is hidden: {before:?}"
        );

        let run = crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection::default(),
        );
        assert_eq!(lib.write_count(), 0, "{}\n{}", run.out, run.err);
        assert_eq!(shown_cues(&lib), before);
        assert!(
            run.out.contains(
                "Memory cues  applied 0, unchanged 4, kept local 0 (conflict), \
                 kept MDMA edit 0, failed 0"
            ),
            "{}",
            run.out
        );
    }

    /// ADR-059 §3, ADR-067 C2: a user's memory cue is no claim of rekordbox's: importing a stick
    /// again neither retires it nor rewrites rekordbox's cues, and it shows as before.
    #[test]
    fn a_reimport_leaves_a_user_memory_cue_alone() {
        let lib = library_with_rekordbox_grid(500);
        seed_rekordbox_cues(&lib);
        let (stick, states) = stick_of_library(&lib);
        lib.seed(
            &hash(),
            MusicValue::CueOnBeat {
                beat: 6,
                kind: CueKind::Memory,
                label: None,
                index: None,
                loop_beats: None,
                offset_ms: 0,
                loop_end_offset_ms: 0,
            },
            library_ipc_client::user_fact_source("0"),
        );
        let before = shown_cues(&lib);
        assert!(
            before
                .iter()
                .any(|c| c.position_ms == 3_313 && c.kind == CueKind::Memory),
            "the user's memory cue shows on its beat: {before:?}"
        );

        let run = crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection::default(),
        );
        assert_eq!(lib.write_count(), 0, "{}\n{}", run.out, run.err);
        assert_eq!(shown_cues(&lib), before);
    }

    // ── #250: rekordbox's bar 1 re-read (`BarOne`) ──────────────────────────────────────

    /// Gloria as a stick lists it (Ludwig 1696): 400 beats at 130 BPM, the first at 461 ms on
    /// its bar's beat 2. Its cues are unread, so only the grid is at stake.
    fn gloria() -> RekordboxTrack {
        let beat_ms = 60_000.0 / 130.0;
        let beats = (0..400u32)
            .map(|n| rekordbox_xml::xml::StickBeat {
                time_ms: (461.0 + f64::from(n) * beat_ms).round() as u32,
                bar_position: ((n + 1) % 4 + 1) as u8,
                tempo_centi: 13_000,
            })
            .collect();
        RekordboxTrack {
            name: "Gloria".to_string(),
            artist: "Omiki".to_string(),
            total_time: 185,
            tempo: rekordbox_xml::xml::GridEvidence::Beats(beats),
            cues: rekordbox_xml::Cues::Unread,
            ..RekordboxTrack::default()
        }
    }

    /// Gloria's grid as the reader gives it now, and as an import before #250 wrote it: the same
    /// lattice with beat 1 on the first downbeat (1 846 ms).
    fn gloria_grids() -> (BeatGrid, BeatGrid) {
        let track = gloria();
        let rekordbox_xml::xml::TempoKind::Constant(constant) = track.tempo.classify(None) else {
            panic!("Gloria is a constant grid");
        };
        let now = BeatGrid {
            method: Some(GridMethod::RekordboxStick),
            ..rekordbox_roundtrip::grid_from_constant(&constant)
        };
        (now, BeatGrid { beat_one: 0, ..now })
    }

    /// A user's `CueOnBeat` hot cue in slot `index` on beat `beat`.
    fn user_cue_on_beat(beat: i32, index: u8) -> MusicValue {
        MusicValue::CueOnBeat {
            beat,
            kind: CueKind::Hot,
            label: None,
            index: Some(index),
            loop_beats: None,
            offset_ms: 0,
            loop_end_offset_ms: 0,
        }
    }

    fn import_gloria(lib: &FakeLibrary, dry_run: bool) -> EnrichReport {
        lib.enrich_from(
            &[gloria()],
            dry_run,
            ImportInput::stick(env!("CARGO_PKG_VERSION")),
        )
    }

    /// #250, rule A: a library whose rekordbox grid has bar 1 on the first downbeat gets the bar
    /// rekordbox's first beat sits in, counted as `BarOne` in the dry run and in the import.
    /// Beat 0 stays, so the beats and the cues on them stay; bar 1 and the first phrase line
    /// are at about 0 ms. A second import writes nothing.
    #[test]
    fn a_stick_import_re_reads_bar_one_once() {
        let (now, before) = gloria_grids();
        assert_eq!((now.first_beat_ms, now.beat_one), (1_846, -4));
        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        seed_rekordbox(&lib, before);

        let dry = import_gloria(&lib, true);
        assert_eq!(lib.write_count(), 0, "a dry run writes nothing");
        let whys: Vec<data::ChangeWhy> = dry
            .grid_changes()
            .filter_map(|change| match change {
                data::Change::Grid { why, .. } => Some(*why),
                _ => None,
            })
            .collect();
        assert_eq!(whys, [data::ChangeWhy::BarOne]);
        let out = said(&dry, true).out.join("\n");
        assert!(out.contains("    of which 1 with bar 1 re-read"), "{out}");
        assert!(out.contains("(bar 1 re-read: "), "{out}");

        let run = import_gloria(&lib, false);
        assert_eq!(run.facts.beat_grid.applied, 1, "{run:?}");
        let out = said(&run, false).out.join("\n");
        assert!(out.contains("    of which 1 with bar 1 re-read"), "{out}");
        let track = lib.backend.get_track(&hash()).unwrap();
        let shown = track.beat_grid.expect("a grid");
        assert_eq!(shown, now);
        assert_eq!(track.rekordbox_beat_grid, Some(now));
        let stored = lib.stored_grids();
        assert!(stored.contains(&MusicValue::BeatGrid(now)), "{stored:?}");
        assert!(
            !stored.contains(&MusicValue::BeatGrid(before)),
            "the old one is retracted: {stored:?}"
        );
        let lattice = shown.grid().unwrap();
        assert_eq!(lattice.beat_base_shift(&before.grid().unwrap()), 0);
        assert!(lattice.beat_one_ms().abs() <= 1, "{shown}");
        let phrases = lattice.phrases(185_000, music_primitives::BarsPerPhrase::DEFAULT);
        assert_eq!(phrases.first(), Some(&0), "{phrases:?}");

        let writes = lib.write_count();
        let again = import_gloria(&lib, false);
        assert_eq!(lib.write_count(), writes, "{again:?}");
        assert_eq!(again.facts.beat_grid.unchanged, 1);
        assert!(!said(&again, false).out.join("\n").contains("bar 1 re-read"));
    }

    /// #250, decision 3: a user's grid shown above rekordbox's is the user's (`p` fixes one): the
    /// import neither replaces nor hides it, whether it has bar 1 where the old import had it or
    /// where the user moved it.
    #[test]
    fn a_user_grid_is_left_alone_by_the_bar_one_re_read() {
        let (_, before) = gloria_grids();
        for beat_one in [0, 64] {
            let lib = FakeLibrary::new();
            seed_the_library_track(&lib);
            seed_rekordbox(&lib, before);
            let user = BeatGrid {
                method: None,
                beat_one,
                ..before
            };
            lib.seed(
                &hash(),
                MusicValue::BeatGrid(user),
                library_ipc_client::user_fact_source("0"),
            );
            let shown = lib.backend.get_track(&hash()).unwrap().beat_grid;

            let dry = import_gloria(&lib, true);
            let run = import_gloria(&lib, false);
            assert_eq!(lib.write_count(), 0, "{beat_one}: {run:?}");
            assert!(dry.grid_changes().next().is_none(), "{dry:?}");
            assert_eq!(lib.backend.get_track(&hash()).unwrap().beat_grid, shown);
        }
    }

    /// #250 with C4: a track whose cues were adopted shows the user's `CueOnBeat`s on rekordbox's
    /// grid. The bar 1 re-read keeps beat 0, so they show at the same ms after it.
    #[test]
    fn an_adopted_tracks_cues_on_beats_do_not_move_with_the_bar_one_re_read() {
        let (now, before) = gloria_grids();
        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        seed_rekordbox(&lib, before);
        let user = library_ipc_client::user_fact_source("0");
        lib.seed(&hash(), adoption(), user.clone());
        for (beat, index) in [(-3, 0), (64, 1), (128, 2)] {
            lib.seed(&hash(), user_cue_on_beat(beat, index), user.clone());
        }
        let before_cues = shown_positions(&lib);
        assert_eq!(before_cues.len(), 3, "{before_cues:?}");

        import_gloria(&lib, false);
        let track = lib.backend.get_track(&hash()).unwrap();
        assert_eq!(track.beat_grid, Some(now), "the re-read is written");
        assert_eq!(shown_positions(&lib), before_cues);
    }

    /// Gloria as a rekordbox XML with one `<TEMPO>`.
    fn gloria_xml(tempo: rekordbox_xml::xml::TempoAnchor) -> RekordboxTrack {
        RekordboxTrack {
            tempo: TempoSet::single(tempo).into(),
            ..gloria()
        }
    }

    fn import_xml(lib: &FakeLibrary, track: RekordboxTrack) -> EnrichReport {
        lib.enrich_from(&[track], false, ImportInput::xml(env!("CARGO_PKG_VERSION")))
    }

    /// The ping-pong of #250's review: an XML naming the first downbeat with `Battito` 1 (MDMA's
    /// export before #307) and a stick of the same grid say bar 1 a bar apart. Neither re-reads
    /// the other's: in either order, after the first grid nothing is written but the stick's one
    /// precision upgrade of an XML's legacy grid.
    #[test]
    fn xml_and_stick_imports_of_one_grid_do_not_take_turns_at_bar_one() {
        let downbeat_xml = || gloria_xml(crate::test_support::tempo_on_downbeat(1_846, 130.0));
        // the stick first
        let (now, _) = gloria_grids();
        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        seed_rekordbox(&lib, now);
        for _ in 0..2 {
            let xml = import_xml(&lib, downbeat_xml());
            let stick = import_gloria(&lib, false);
            assert_eq!(lib.write_count(), 0, "{xml:?}\n{stick:?}");
        }
        assert_eq!(lib.backend.get_track(&hash()).unwrap().beat_grid, Some(now));

        // the XML first
        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        import_xml(&lib, downbeat_xml());
        let upgrade = import_gloria(&lib, false);
        assert_eq!(
            upgrade
                .grid_changes()
                .filter_map(|change| match change {
                    data::Change::Grid { why, .. } => Some(*why),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            [data::ChangeWhy::PrecisionUpgrade]
        );
        let writes = lib.write_count();
        for _ in 0..2 {
            import_xml(&lib, downbeat_xml());
            import_gloria(&lib, false);
        }
        assert_eq!(lib.write_count(), writes);
    }

    /// #307: MDMA's XML export of a grid, imported back, writes nothing: the stick's grid of
    /// Gloria, and an XML's, whose first beat is not a downbeat.
    #[test]
    fn an_mdma_xml_export_reimported_writes_nothing() {
        let (now, _) = gloria_grids();
        let rekordbox_xml = rekordbox_roundtrip::grid_from_tempo(
            &rekordbox_xml::xml::TempoAnchor {
                inizio_seconds: 0.461,
                bpm: Some(130.0),
                metro_numerator: std::num::NonZeroU8::new(4),
                battito: Some(2),
            },
            None,
        )
        .unwrap();
        let from_xml = BeatGrid {
            method: Some(GridMethod::RekordboxXml),
            ..rekordbox_xml
        };
        for shown in [now, from_xml] {
            let lib = FakeLibrary::new();
            seed_the_library_track(&lib);
            seed_rekordbox(&lib, shown);
            let export = rekordbox_roundtrip::tempo_from_grid(&shown);
            assert_eq!((export.inizio_seconds, export.battito), (0.461, Some(2)));
            let run = import_xml(&lib, gloria_xml(export));
            assert_eq!(lib.write_count(), 0, "{shown}: {run:?}");
        }
    }

    /// The library track with Gloria's grid as the stick import gives it, and its tempo as the
    /// track's BPM (as a library whose BPM came from that grid has it).
    fn library_of_gloria() -> (BeatGrid, FakeLibrary) {
        let (now, _) = gloria_grids();
        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        lib.seed(
            &hash(),
            MusicValue::Bpm(now.bpm),
            library_ipc_client::user_fact_source("0"),
        );
        seed_rekordbox(&lib, now);
        (now, lib)
    }

    /// The beats MDMA's stick export lists for the library track, as (bar position, ms).
    fn exported_beats(lib: &FakeLibrary) -> Vec<(u16, u32)> {
        let track = stick_track_of_library(lib, |_| {});
        let cdj_media::export::Grid::Beats(grid) = track.grid else {
            panic!("the export lists beats: {:?}", track.grid);
        };
        grid.beats()
            .iter()
            .map(|b| (b.bar_position().number(), b.time().get()))
            .collect()
    }

    /// #308: MDMA's stick of Gloria (first downbeat at 1 845.6 ms, bar 1 at -0.54 ms) lists the
    /// beats rekordbox does, from 461 ms on beat 2, with none at 0 ms; imported back, it is the
    /// same grid and nothing is written.
    #[test]
    fn an_mdma_stick_of_gloria_imports_back_as_nothing() {
        let (now, lib) = library_of_gloria();
        assert_eq!(lib.backend.get_track(&hash()).unwrap().beat_grid, Some(now));
        let beats = exported_beats(&lib);
        assert_eq!(
            beats[..5],
            [(2, 461), (3, 923), (4, 1_384), (1, 1_846), (2, 2_307)]
        );
        let rekordbox: Vec<(u16, u32)> = match gloria().tempo {
            rekordbox_xml::xml::GridEvidence::Beats(beats) => beats
                .iter()
                .map(|b| (u16::from(b.bar_position), b.time_ms))
                .collect(),
            other => panic!("Gloria lists beats: {other:?}"),
        };
        assert_eq!(
            beats[..rekordbox.len()],
            rekordbox[..],
            "rekordbox's own beats"
        );

        let (stick, states) = stick_of_library(&lib);
        let run = crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection::default(),
        );
        assert_eq!(lib.write_count(), 0, "{}\n{}", run.out, run.err);
        assert_eq!(lib.backend.get_track(&hash()).unwrap().beat_grid, Some(now));
    }

    /// #308: a track whose cues were adopted keeps its `CueOnBeat`s where they show after its
    /// stick is imported back.
    #[test]
    fn an_mdma_stick_of_an_adopted_gloria_moves_no_cue() {
        let (now, lib) = library_of_gloria();
        let before_cues = adopt_cues_on_beats(&lib);

        let (stick, states) = stick_of_library(&lib);
        let run = crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection::default(),
        );
        assert_eq!(lib.write_count(), 0, "{}\n{}", run.out, run.err);
        let track = lib.backend.get_track(&hash()).unwrap();
        assert_eq!(track.beat_grid, Some(now));
        assert_eq!(shown_positions(&lib), before_cues);
    }

    /// The track's cues adopted, with the user's `CueOnBeat`s on beats -3, 64 and 128: the
    /// positions they show at.
    fn adopt_cues_on_beats(lib: &FakeLibrary) -> Vec<u32> {
        let user = library_ipc_client::user_fact_source("0");
        lib.seed(&hash(), adoption(), user.clone());
        for (beat, index) in [(-3, 0), (64, 1), (128, 2)] {
            lib.seed(&hash(), user_cue_on_beat(beat, index), user.clone());
        }
        let shown = shown_positions(lib);
        assert_eq!(shown.len(), 3, "{shown:?}");
        shown
    }

    /// The user's adoption of the track's cues from rekordbox (#250 C4): the marker.
    fn adoption() -> MusicValue {
        MusicValue::CuesAdopted(
            serde_json::from_value(serde_json::json!({
                "from": music_facts::CueOrigin::Rekordbox,
                "at": "2026-12-28T12:00:00Z",
            }))
            .unwrap(),
        )
    }

    // ── #250 C4 S2: a re-import leaves an adopted track's cues alone ─────────────────────

    /// The user's copy of the adopted cue: a memory cue on beat 64.
    fn adopted_copy() -> MusicValue {
        MusicValue::CueOnBeat {
            beat: 64,
            kind: CueKind::Memory,
            label: Some("Drop".into()),
            index: None,
            loop_beats: None,
            offset_ms: 0,
            loop_end_offset_ms: 0,
        }
    }

    /// The user adopts the track's cues: the marker and the copy, as the user's.
    fn adopt(lib: &FakeLibrary) {
        let user = library_ipc_client::user_fact_source("0");
        lib.seed(&hash(), adoption(), user.clone());
        lib.seed(&hash(), adopted_copy(), user);
    }

    /// The user reverts the adoption: the marker and the copy go, as the revert writes it.
    fn revert(lib: &FakeLibrary) {
        let user = library_ipc_client::user_fact_source("0");
        lib.unseed(&hash(), adoption(), &user);
        lib.unseed(&hash(), adopted_copy(), &user);
    }

    /// The writes and retracts of a cue the library was sent after the first `since` requests.
    fn cue_facts_since(lib: &FakeLibrary, since: usize) -> usize {
        use library_ipc_client::OpenMusicValue;
        lib.writes()[since..]
            .iter()
            .filter(|request| {
                matches!(
                    request,
                    LibraryRequest::WriteFact {
                        fact: OpenMusicValue::Known(MusicValue::MemoryCue { .. }),
                        ..
                    } | LibraryRequest::RetractFact {
                        fact: OpenMusicValue::Known(MusicValue::MemoryCue { .. }),
                        ..
                    }
                )
            })
            .count()
    }

    /// The XML rekordbox gave the track's cue in (`Drop`, a memory cue at 32 s), imported.
    fn library_with_rekordbox_drop() -> FakeLibrary {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb_cue("Drop")], false);
        lib
    }

    /// The XML after the user changed the cues and the BPM in rekordbox: the memory cue
    /// relabelled `Break` and moved to 40 s, a hot cue A at 12 s, a loop at 50 s, and 129 BPM.
    fn rb_changed_in_rekordbox() -> RekordboxTrack {
        let mut track = rb_cue("Drop");
        track.average_bpm = Some(129.0);
        track.cues = rekordbox_xml::Cues::Stated(vec![
            PositionMark {
                name: "Break".to_string(),
                ..cue_mark(-1, 40.0)
            },
            cue_mark(0, 12.0),
            PositionMark {
                end_seconds: Some(52.0),
                ..cue_mark(-1, 50.0)
            },
        ]);
        track
    }

    /// The changed XML imported, a dry run first: both reports, and the cue facts the real run
    /// sent.
    fn reimport_changed(lib: &FakeLibrary) -> (EnrichReport, EnrichReport, usize) {
        let before = lib.write_count();
        let dry = lib.enrich(&[rb_changed_in_rekordbox()], true);
        assert_eq!(lib.write_count(), before, "a dry run writes nothing");
        let run = lib.enrich(&[rb_changed_in_rekordbox()], false);
        (dry, run, cue_facts_since(lib, before))
    }

    /// #250 C4 (ADR-059 §5, ADR-063 §4.4): an adopted track re-imported with cues changed in
    /// rekordbox writes and retracts no cue, and the dry run and the import count it and say
    /// so. The BPM is written as on any track, and the cues show as before.
    #[test]
    fn a_reimport_of_an_adopted_track_writes_no_cue_and_says_so() {
        let lib = library_with_rekordbox_drop();
        adopt(&lib);
        let shown = shown_cues(&lib);
        assert_eq!(shown.len(), 1, "only the user's copy shows: {shown:?}");

        let (dry, run, cue_facts) = reimport_changed(&lib);
        assert_eq!(cue_facts, 0, "{run:?}");
        assert_eq!(run.facts.cues, Tally::default());
        assert_eq!(run.facts.bpm, tally(1, 0), "the other facts as before");
        assert_eq!(
            (dry.facts, &dry.changes),
            (run.facts, &run.changes),
            "the dry run counts and lists what the import does"
        );
        assert_eq!(shown_cues(&lib), shown);
        let out = said(&run, false).out;
        assert!(
            out.contains(&"    1 track kept MDMA cues (adopted)".to_string()),
            "{out:#?}"
        );
        let dry_out = said(&dry, true).out;
        assert!(
            dry_out.contains(&"    1 track would keep MDMA cues (adopted)".to_string()),
            "{dry_out:#?}"
        );
        assert!(
            dry_out.contains(
                &"[dry-run] Would keep MDMA's cues for Someone - Sunrise (adopted)".to_string()
            ),
            "{dry_out:#?}"
        );
    }

    /// A track that is not adopted is restated as before: the old claim retracted, the three
    /// new ones written, and no track is said to keep MDMA's cues.
    #[test]
    fn a_reimport_of_a_track_that_is_not_adopted_restates_rekordboxs_cues() {
        let lib = library_with_rekordbox_drop();
        let (dry, run, cue_facts) = reimport_changed(&lib);
        assert_eq!(cue_facts, 4, "{run:?}");
        assert_eq!(run.facts.cues, tally(4, 0));
        assert_eq!(dry.facts, run.facts);
        let out = said(&run, false).out.join("\n");
        assert!(!out.contains("MDMA cues"), "{out}");
    }

    /// `track` imported from an XML with every kind, metadata and energy too: the report and
    /// the energy's.
    fn import_every_kind(
        lib: &FakeLibrary,
        track: &RekordboxTrack,
    ) -> (EnrichReport, crate::EnergyReport) {
        let mut energy = fresh_energy(false);
        let report = crate::enrich::apply_entity(
            &lib.backend,
            ImportInput::xml(env!("CARGO_PKG_VERSION")),
            false,
            data::Mode::Import(data::Kinds::default()),
            Some(&mut energy),
            &hash(),
            &[],
            &[track],
        );
        (report, energy.finish().0)
    }

    /// The exception is the cues alone (ADR-063 §4.4): an adopted track re-imported with a
    /// changed grid, key, BPM, title and rating gets every one of them as a track that is not
    /// adopted does, the grid rewritten too.
    #[test]
    fn an_adopted_track_takes_every_change_of_rekordboxs_but_the_cues() {
        let changed = RekordboxTrack {
            name: "Sunset".to_string(),
            tonality: Some("9A".to_string()),
            tempo: TempoSet::single(crate::test_support::tempo_on_downbeat(520, 128.0)).into(),
            rating: 204,
            ..rb_changed_in_rekordbox()
        };
        let import = |adopted: bool| {
            let lib = library_with_rekordbox_drop();
            if adopted {
                adopt(&lib);
            }
            let before = lib.backend.get_track(&hash()).unwrap();
            let (report, energy) = import_every_kind(&lib, &changed);
            let after = lib.backend.get_track(&hash()).unwrap();
            assert_ne!(after.beat_grid, before.beat_grid, "adopted {adopted}");
            assert_ne!(after.key, before.key, "adopted {adopted}");
            (report, energy, (after.beat_grid, after.key, after.title))
        };
        let (adopted, adopted_energy, adopted_track) = import(true);
        let (plain, plain_energy, plain_track) = import(false);

        let but_cues = |report: &EnrichReport| data::FactTallies {
            cues: Tally::default(),
            ..report.facts
        };
        assert_eq!(but_cues(&adopted), but_cues(&plain));
        assert_eq!(
            (adopted.facts.beat_grid.applied, adopted.facts.key.applied),
            (1, 1),
            "{adopted:?}"
        );
        assert!(adopted.facts.metadata.applied > 0, "{adopted:?}");
        assert_eq!(adopted_energy, plain_energy);
        assert!(adopted_energy.tally.applied > 0, "{adopted_energy:?}");
        assert_eq!(adopted_track, plain_track);
        let not_cues = |report: &EnrichReport| -> Vec<data::Change> {
            report
                .changes
                .iter()
                .filter(|c| c.kind() != data::FactKind::Cue)
                .cloned()
                .collect()
        };
        assert_eq!(not_cues(&adopted), not_cues(&plain));
        assert_eq!(plain.facts.cues.applied, 4, "{plain:?}");
        assert_eq!(adopted.facts.cues, Tally::default());
    }

    /// The job applies a track's copies in batches. A track the user adopts between them is
    /// counted and listed by the batch that sees it adopted, and once however many do.
    #[test]
    fn a_track_adopted_between_batches_of_its_copies_is_counted_once() {
        let lib = FakeLibrary::new();
        let copy = |n: u32, label: &str| RekordboxTrack {
            location: format!("file://localhost/copy{n}.mp3"),
            ..rb_cue(label)
        };
        let (first, second, third) = (copy(1, "Drop"), copy(2, "Break"), copy(3, "Break"));
        let apply = |settled: &[&RekordboxTrack], fresh: &[&RekordboxTrack]| {
            crate::enrich::apply_entity(
                &lib.backend,
                ImportInput::xml(env!("CARGO_PKG_VERSION")),
                false,
                data::Mode::Import(kinds_without_metadata()),
                None,
                &hash(),
                settled,
                fresh,
            )
        };
        let mut report = apply(&[], &[&first]);
        assert!(!report.changes.iter().any(data::Change::keeps_adopted_cues));
        adopt(&lib);
        let before = lib.write_count();
        report.absorb(apply(&[&first], &[&second]));
        report.absorb(apply(&[&first, &second], &[&third]));

        assert_eq!(cue_facts_since(&lib, before), 0, "{report:?}");
        let kept: Vec<_> = report
            .changes
            .iter()
            .filter(|c| c.keeps_adopted_cues())
            .collect();
        assert_eq!(kept.len(), 1, "listed once: {kept:?}");
        let out = said(&report, false).out;
        assert!(
            out.contains(&"    1 track kept MDMA cues (adopted)".to_string()),
            "{out:#?}"
        );
    }

    /// A track the library does not give (it may be adopted) gets none of rekordbox's cues,
    /// and the report says its cues were left alone.
    #[test]
    fn a_track_the_library_does_not_give_gets_no_cue_and_a_warning() {
        let lib = library_with_rekordbox_drop();
        lib.answer(|request| match request {
            LibraryRequest::GetTrack { .. } => Some(library_ipc_client::LibraryResponse::Error(
                library_ipc_client::ProtocolError::Internal {
                    message: "busy".into(),
                },
            )),
            _ => None,
        });
        let before = lib.write_count();
        let run = lib.enrich(&[rb_changed_in_rekordbox()], false);
        assert_eq!(cue_facts_since(&lib, before), 0, "{run:?}");
        assert_eq!(run.facts.cues, Tally::default());
        assert_eq!(run.facts.bpm.applied, 1, "the other facts are written");
        let said = said(&run, false);
        let lines = [said.out, said.err].concat();
        assert!(
            lines.iter().any(|line| line
                .starts_with("Failed to read Someone - Sunrise from the library: ")
                && line.ends_with("; its memory cues were left alone")),
            "{lines:#?}"
        );
    }

    /// After a revert the next import restates rekordbox's cues as on a track never adopted.
    #[test]
    fn after_a_revert_a_reimport_restates_rekordboxs_cues() {
        let lib = library_with_rekordbox_drop();
        adopt(&lib);
        revert(&lib);
        let (dry, run, cue_facts) = reimport_changed(&lib);
        assert_eq!(cue_facts, 4, "{run:?}");
        assert_eq!(run.facts.cues, tally(4, 0));
        assert_eq!(dry.facts, run.facts);
    }

    /// From a stick too: an adopted track whose stick states other cues writes nothing, and
    /// the import's summary says it kept MDMA's cues.
    #[test]
    fn a_stick_import_of_an_adopted_track_writes_no_cue() {
        let lib = library_with_rekordbox_grid(500);
        seed_rekordbox_cues(&lib);
        lib.seed(
            &hash(),
            adoption(),
            library_ipc_client::user_fact_source("0"),
        );
        let other = library_with_rekordbox_grid(500);
        other.seed(
            &hash(),
            MusicValue::MemoryCue {
                position_ms: 2_020,
                kind: CueKind::Memory,
                label: None,
                index: None,
            },
            rekordbox_source("0"),
        );
        let shown = shown_cues(&lib);

        let run = import_stick_of(&lib, &other);
        assert_eq!(lib.write_count(), 0, "{}\n{}", run.out, run.err);
        assert_eq!(shown_cues(&lib), shown);
        assert!(
            run.out.contains("    1 track kept MDMA cues (adopted)"),
            "{}",
            run.out
        );
    }

    /// #308, pinned as it is today (#309): a stick MDMA exported of Gloria before
    /// v0.69.0, a constant grid from the whole-ms downbeat (1 846 ms), lists a beat at 0 ms on
    /// bar position 1, so the import reads another grid, writes it, and the cues on beats move.
    #[test]
    fn an_mdma_stick_of_gloria_from_before_v0_69_re_imports_as_another_grid() {
        let (now, lib) = library_of_gloria();
        let before_cues = adopt_cues_on_beats(&lib);
        let (stick, states) = stick_of_library_with(&lib, |track| {
            track.grid = cdj_media::export::Grid::Constant {
                first_beat: cdj_media::encoding::Millis::new(1_846),
                tempo: cdj_media::encoding::Bpm::from_centi(13_000),
            };
        });
        let run = crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection::default(),
        );
        // Today: the old grid retracted and the stick's written, with beat 0 at the beat it lists
        // at 0 ms (-0.15 ms) and bar 1 there.
        assert_eq!(lib.write_count(), 2, "{}\n{}", run.out, run.err);
        assert!(
            run.out.contains("Beat grid    applied 1, unchanged 0"),
            "{}",
            run.out
        );
        let shown = lib.backend.get_track(&hash()).unwrap().beat_grid.unwrap();
        assert_ne!(shown, now);
        assert_eq!((shown.first_beat_ms, shown.beat_one), (0, 0));
        // The cues on beats move a bar (4 beats, 1 846 ms) earlier; beat -3 is now before the
        // track, so its cue shows at 0.
        assert_eq!(before_cues, [461, 31_384, 60_923]);
        assert_eq!(shown_positions(&lib), [0, 29_538, 59_077]);
    }

    /// #308: bar 1 0.3 ms before 0 rounds onto 0 ms. Rekordbox lists it there, on beat 1; the
    /// import of rekordbox's stick takes that grid, and MDMA's stick of it lists the same beats
    /// and imports back as nothing.
    #[test]
    fn an_mdma_stick_of_a_bar_one_just_before_zero_imports_back_as_nothing() {
        let beat_ms = 60_000.0 / 130.0;
        let beats = (0..400u32)
            .map(|n| rekordbox_xml::xml::StickBeat {
                time_ms: (-0.3 + f64::from(n) * beat_ms).round().max(0.0) as u32,
                bar_position: (n % 4 + 1) as u8,
                tempo_centi: 13_000,
            })
            .collect::<Vec<_>>();
        let rekordbox: Vec<(u16, u32)> = beats
            .iter()
            .map(|b| (u16::from(b.bar_position), b.time_ms))
            .collect();
        assert_eq!(rekordbox[..3], [(1, 0), (2, 461), (3, 923)]);
        let track = RekordboxTrack {
            tempo: rekordbox_xml::xml::GridEvidence::Beats(beats),
            ..gloria()
        };
        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        lib.seed(
            &hash(),
            MusicValue::Bpm(Bpm::from_f32(130.0).unwrap()),
            library_ipc_client::user_fact_source("0"),
        );
        let first = lib.enrich_from(
            &[track],
            false,
            ImportInput::stick(env!("CARGO_PKG_VERSION")),
        );
        assert_eq!(first.facts.beat_grid.applied, 1, "{first:?}");
        let shown = lib.backend.get_track(&hash()).unwrap().beat_grid;
        assert_eq!(exported_beats(&lib)[..rekordbox.len()], rekordbox[..]);

        let writes = lib.write_count();
        let (stick, states) = stick_of_library(&lib);
        let run = crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection::default(),
        );
        assert_eq!(lib.write_count(), writes, "{}\n{}", run.out, run.err);
        assert_eq!(lib.backend.get_track(&hash()).unwrap().beat_grid, shown);
    }

    /// #308: a grid whose first downbeat is on a whole ms, and whose bar 1 is in the track, is
    /// listed from the first beat at or after 0 ms and imports back as nothing.
    #[test]
    fn an_mdma_stick_of_a_whole_ms_downbeat_imports_back_as_nothing() {
        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        seed_rekordbox_grid(&lib, 1_000);
        // 128 BPM: 468.75 ms a beat, so beats at 62.5 (63) and 531.25 (531) before 1 000.
        assert_eq!(exported_beats(&lib)[..3], [(3, 63), (4, 531), (1, 1_000)]);
        let (stick, states) = stick_of_library(&lib);
        let run = crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection::default(),
        );
        assert_eq!(lib.write_count(), 0, "{}\n{}", run.out, run.err);
    }

    /// The library track with Gloria's rekordbox grid anchored a bar later, with bar 1 on that
    /// anchor (a bar late), on another beat base than the stick's.
    fn library_of_gloria_a_bar_late() -> FakeLibrary {
        let (now, _) = gloria_grids();
        let lattice = now.grid().unwrap();
        let later = BeatGrid {
            method: Some(GridMethod::RekordboxStick),
            ..BeatGrid::from_lattice(
                &lattice
                    .with_first_beat_ns(lattice.first_beat_ns() + 4 * 461_538_462)
                    .with_beat_one(0),
            )
        };
        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        seed_rekordbox(&lib, later);
        lib
    }

    /// #250, #304: a rekordbox grid whose bar 1 is late but which the library numbers from
    /// another beat 0 is not re-read (its cues on beats would move): it is counted, in the dry
    /// run and in the import, and nothing is written.
    #[test]
    fn a_late_bar_one_on_another_beat_base_is_counted_not_re_read() {
        let lib = library_of_gloria_a_bar_late();

        let dry = import_gloria(&lib, true);
        assert_eq!(dry.facts.beat_grid.bar_one_late, 1, "{dry:?}");
        let out = said(&dry, true).out.join("\n");
        assert!(
            out.contains("    1 with bar 1 left late (beat base differs)"),
            "{out}"
        );
        assert!(!out.contains('#'), "no issue numbers: {out}");
        let run = import_gloria(&lib, false);
        assert_eq!(run.facts.beat_grid.bar_one_late, 1);
        assert_eq!(lib.write_count(), 0);
    }

    /// The same through a stick import, whose job adds up the reports of its tracks: the late
    /// bar 1 is still counted and said.
    #[test]
    fn a_stick_import_says_a_late_bar_one_on_another_beat_base() {
        let lib = library_of_gloria_a_bar_late();
        let (_, gloria) = library_of_gloria();

        let run = import_stick_of(&lib, &gloria);
        assert!(
            run.out
                .contains("    1 with bar 1 left late (beat base differs)"),
            "{}\n{}",
            run.out,
            run.err
        );
    }

    /// The cues the library shows now, in its order.
    fn shown_cues(lib: &FakeLibrary) -> Vec<library_ipc_client::CueInfo> {
        lib.backend.get_track(&hash()).unwrap().memory_cues
    }

    /// The positions the library shows its cues at now, sorted.
    fn shown_positions(lib: &FakeLibrary) -> Vec<u32> {
        let mut shown: Vec<u32> = shown_cues(lib).iter().map(|c| c.position_ms).collect();
        shown.sort_unstable();
        shown
    }

    /// Imports the stick of `other` into `lib`.
    fn import_stick_of(lib: &FakeLibrary, other: &FakeLibrary) -> crate::test_support::StickRun {
        let (stick, states) = stick_of_library(other);
        crate::test_support::run_stick(lib, &stick, &states, ladder, data::Selection::default())
    }

    /// A library with the track, rekordbox's grid at `first_beat_ms` and no cue of rekordbox's.
    fn library_with_rekordbox_grid(first_beat_ms: i32) -> FakeLibrary {
        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        seed_rekordbox_grid(&lib, first_beat_ms);
        lib
    }

    /// Understanding as the stick lists it: 363 beats, the first (520 ms) on bar position 3, at
    /// the real 81.2166 BPM, which the stated 81.22 drifts 11 ms from by the end.
    fn understanding_stick_beats() -> cdj_media::anlz::BeatGrid {
        use cdj_media::anlz::Beat;
        use cdj_media::encoding::{BeatInBar, Bpm as StickBpm, Millis};
        const MS: &str =
            include_str!("../../pioneer_import/tests/fixtures/understanding_beat_ms.txt");
        cdj_media::anlz::BeatGrid::new(
            MS.split_whitespace()
                .enumerate()
                .map(|(n, ms)| {
                    Beat::new(
                        BeatInBar::new((n as u16 + 2) % 4 + 1).unwrap(),
                        StickBpm::from_centi(8_122),
                        Millis::new(ms.parse().unwrap()),
                    )
                })
                .collect(),
        )
    }

    /// ADR-069 §7 with a grid that really drifts: the legacy 81.22 stored, the stick carrying the
    /// exact 81.2166, and rekordbox's cues late in the track (beats 270 and 330, where the
    /// legacy grid is 8 to 10 ms off). The first import upgrades the grid and restates the claims
    /// once, so the cues show at the ms rekordbox stated; the next import changes nothing.
    #[test]
    fn a_drifting_grid_restates_late_cues_once_onto_the_exact_grid() {
        let cues = [
            (200_000, CueKind::Memory, None),
            (230_000, CueKind::Hot, Some(2)),
        ];
        let seed_cues = |lib: &FakeLibrary| {
            for (position_ms, kind, index) in cues.clone() {
                lib.seed(
                    &hash(),
                    MusicValue::MemoryCue {
                        position_ms,
                        kind,
                        label: None,
                        index,
                    },
                    rekordbox_source("0"),
                );
            }
        };
        let other = library_with_rekordbox_grid(500);
        seed_cues(&other);
        let (stick, states) = stick_of_library_with(&other, |track| {
            track.grid = cdj_media::export::Grid::Beats(understanding_stick_beats());
        });
        // what a release before ADR-069 stored for this stick: the same grid, in hundredths
        let evidence = &stick.tracks[0].track;
        let rekordbox_xml::xml::TempoKind::Constant(constant) =
            evidence.tempo.classify(evidence.average_bpm)
        else {
            panic!("Understanding is a constant grid");
        };
        let legacy = BeatGrid {
            fine: None,
            method: Some(GridMethod::RekordboxStick),
            ..rekordbox_roundtrip::grid_from_constant(&constant)
        };
        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        lib.seed(
            &hash(),
            MusicValue::BeatGrid(legacy),
            library_ipc_client::rekordbox_source("0"),
        );
        seed_cues(&lib);
        let cue_writes = |lib: &FakeLibrary| {
            lib.writes()
                .iter()
                .filter(|request| {
                    matches!(
                        request,
                        LibraryRequest::RetractFact {
                            fact: library_ipc_client::OpenMusicValue::Known(
                                MusicValue::MemoryCue { .. }
                            ),
                            ..
                        } | LibraryRequest::WriteFact {
                            fact: library_ipc_client::OpenMusicValue::Known(
                                MusicValue::MemoryCue { .. }
                            ),
                            ..
                        }
                    )
                })
                .count()
        };

        let first = crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection::default(),
        );

        assert!(first.out.contains("precision upgrade"), "{}", first.out);
        // the claims are restated once (retracted and written), onto the exact grid ...
        assert!(
            cue_writes(&lib) > 0,
            "the claims were restated\n{}",
            first.out
        );
        // ... so every claim shows at the very ms rekordbox stated, drift or not
        let claims = lib.backend.get_track(&hash()).unwrap().rekordbox_cues;
        // (the cues of the fixture track's own 128 BPM grid are not Understanding's: left out)
        let late: Vec<_> = claims
            .iter()
            .filter(|claim| matches!(claim.claimed.position_ms, 200_000 | 230_000))
            .collect();
        assert_eq!(late.len(), 2, "{claims:?}\n{}", first.out);
        for claim in late {
            assert_eq!(
                claim.shown.position_ms, claim.claimed.position_ms,
                "{claim:?}"
            );
        }
        let shown = shown_positions(&lib);

        let writes = lib.write_count();
        let second = crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection::default(),
        );
        assert_eq!(lib.write_count(), writes, "{}", second.out);
        assert_eq!(shown_positions(&lib), shown);
    }

    /// ADR-069 §7, the first import after an upgrade: the legacy rekordbox grid is replaced by the
    /// stick's exact one (`rewrites_grid`, so claims and incoming cues meet by raw position and
    /// are restated once), and the import after that changes nothing, cues included.
    #[test]
    fn the_first_import_after_an_upgrade_restates_once_and_the_next_changes_nothing() {
        let legacy = FakeLibrary::new();
        seed_the_library_track(&legacy);
        legacy.seed(
            &hash(),
            MusicValue::BeatGrid(BeatGrid {
                method: Some(GridMethod::RekordboxStick),
                ..BeatGrid::new(500, Bpm::from_f32(128.0).unwrap(), 4)
            }),
            library_ipc_client::rekordbox_source("0"),
        );
        seed_rekordbox_cues(&legacy);
        let exact = library_with_rekordbox_grid(500);
        seed_rekordbox_cues(&exact);
        let shown_before = shown_positions(&legacy);

        let first = import_stick_of(&legacy, &exact);

        let grids: Vec<BeatGrid> = legacy
            .facts_of(&hash())
            .into_iter()
            .filter_map(|fact| match fact {
                MusicValue::BeatGrid(grid) => Some(grid),
                _ => None,
            })
            .collect();
        // (the library track also holds the user's grid it was seeded with)
        let rekordbox: Vec<&BeatGrid> = grids
            .iter()
            .filter(|grid| grid.method == Some(GridMethod::RekordboxStick))
            .collect();
        assert_eq!(rekordbox.len(), 1, "{}", first.out);
        assert_eq!(rekordbox[0].precision(), music_facts::GridPrecision::Fine);
        assert!(first.out.contains("precision upgrade"), "{}", first.out);
        assert_eq!(shown_positions(&legacy), shown_before, "{}", first.out);

        let writes = legacy.write_count();
        let second = import_stick_of(&legacy, &exact);
        assert_eq!(legacy.write_count(), writes, "{}", second.out);
        assert_eq!(shown_positions(&legacy), shown_before);
    }

    /// V4 finding 1: the rekordbox grid and rekordbox's cues change in one import. The old cues
    /// were claimed under the old grid; resolved against the new one they would slide back to
    /// their raw positions. An import restates rekordbox's cues: the ones it no longer states go.
    #[test]
    fn a_changed_rekordbox_grid_and_cues_in_one_import_do_not_unshift_the_old_cues() {
        let lib = library_with_rekordbox_grid(500);
        seed_rekordbox_cues(&lib); // rekordbox cues 2000 (hot 1) and 3001 (memory)
        seed_user_grid(&lib, 520); // they show at 2020 and 3021
                                   // The stick of a library whose rekordbox grid is 530 and cues 2020 / 3021.
        let other = library_with_rekordbox_grid(530);
        for (position_ms, kind, index) in [
            (2_020, CueKind::Hot, Some(1)),
            (3_021, CueKind::Memory, None),
        ] {
            other.seed(
                &hash(),
                MusicValue::MemoryCue {
                    position_ms,
                    kind,
                    label: None,
                    index,
                },
                rekordbox_source("0"),
            );
        }
        let run = import_stick_of(&lib, &other);
        let shown = shown_positions(&lib);
        assert!(
            shown.contains(&2_020) && shown.contains(&3_021),
            "{shown:?}\n{}\n{}",
            run.out,
            run.err
        );
        // The old cues were at 2020 / 3021 before the import; they must not fall back to raw
        // 2000 / 3001.
        assert!(
            !shown.contains(&2_000) && !shown.contains(&3_001),
            "{shown:?}"
        );
    }

    /// A rekordbox cue the stick does not have is retracted, as the rekordbox source.
    #[test]
    fn a_rekordbox_cue_absent_from_the_stick_is_retracted() {
        let lib = library_with_rekordbox_grid(500);
        seed_rekordbox_cues(&lib);
        let other = library_with_rekordbox_grid(500);
        other.seed(
            &hash(),
            MusicValue::MemoryCue {
                position_ms: 3_001,
                kind: CueKind::Memory,
                label: None,
                index: None,
            },
            rekordbox_source("0"),
        );

        let run = import_stick_of(&lib, &other);
        assert_eq!(
            shown_positions(&lib),
            vec![777, 1_234, 3_001],
            "{}",
            run.out
        );
        let writes = lib.writes();
        assert_eq!(writes.len(), 1, "{writes:?}\n{}", run.out);
        assert!(
            matches!(
                &writes[0],
                LibraryRequest::RetractFact {
                    fact: library_ipc_client::OpenMusicValue::Known(MusicValue::MemoryCue {
                        position_ms: 2_000,
                        ..
                    }),
                    source: Some(source),
                    ..
                } if source.same_source(&rekordbox_source("0"))
            ),
            "{writes:?}"
        );
        assert!(
            run.out.contains("Memory cues  applied 1,"),
            "the retract is reported with the cue changes\n{}",
            run.out
        );
    }

    /// Only rekordbox's claims are restated: the user's cues (and any other source's) stay,
    /// whatever the stick holds.
    #[test]
    fn a_cue_of_another_source_survives_an_import_that_retracts_rekordboxs() {
        let lib = library_with_rekordbox_grid(500);
        seed_rekordbox_cues(&lib);
        let before_user: Vec<u32> = vec![777, 1_234];
        // The stick's library has the user's cues and none of rekordbox's.
        let other = library_with_rekordbox_grid(500);

        import_stick_of(&lib, &other);
        let shown = shown_positions(&lib);
        assert_eq!(shown, before_user, "only the user's cues are left");
        assert!(
            lib.writes().iter().all(|request| matches!(
                request,
                LibraryRequest::RetractFact { source: Some(source), .. }
                    if source.same_source(&rekordbox_source("0"))
            )),
            "only rekordbox's claims are retracted: {:?}",
            lib.writes()
        );
        assert_eq!(lib.write_count(), 2);
    }

    /// An import is idempotent: the stick the library's cues came from retracts nothing, and
    /// after the import of a changed stick, the same stick again writes nothing.
    #[test]
    fn an_unchanged_stick_reimported_retracts_nothing() {
        let lib = library_with_rekordbox_grid(500);
        seed_rekordbox_cues(&lib);
        let run = import_stick_of(&lib, &lib);
        assert_eq!(lib.write_count(), 0, "{}\n{}", run.out, run.err);

        let other = library_with_rekordbox_grid(530);
        other.seed(
            &hash(),
            MusicValue::MemoryCue {
                position_ms: 2_020,
                kind: CueKind::Memory,
                label: None,
                index: None,
            },
            rekordbox_source("0"),
        );
        import_stick_of(&lib, &other);
        let written = lib.write_count();
        let shown = shown_cues(&lib);
        let again = import_stick_of(&lib, &other);
        assert_eq!(lib.write_count(), written, "{}\n{}", again.out, again.err);
        assert_eq!(shown_cues(&lib), shown);
    }

    /// How many cues the library was sent a retract of.
    fn cue_retracts(lib: &FakeLibrary) -> usize {
        use library_ipc_client::OpenMusicValue;
        lib.writes()
            .iter()
            .filter(|request| {
                matches!(
                    request,
                    LibraryRequest::RetractFact {
                        fact: OpenMusicValue::Known(MusicValue::MemoryCue { .. }),
                        ..
                    }
                )
            })
            .count()
    }

    /// A copy of the one library track at rekordbox grid `first_beat_ms`, stating `marks`.
    fn copy_stating(first_beat_ms: i32, marks: Vec<PositionMark>) -> RekordboxTrack {
        RekordboxTrack {
            cues: rekordbox_xml::Cues::Stated(marks),
            ..rb("Someone", first_beat_ms)
        }
    }

    /// A hot cue (`num` is its slot) or, with `num` -1, a memory cue, at `start_seconds`.
    fn cue_mark(num: i32, start_seconds: f64) -> PositionMark {
        PositionMark {
            name: String::new(),
            mark_type: 0,
            start_seconds,
            end_seconds: None,
            num,
        }
    }

    /// Not being able to read a stick track's cues is not rekordbox saying it has none: a stick
    /// track whose analysis file is missing retracts none of rekordbox's cues, and the warning
    /// is still there.
    #[test]
    fn a_stick_track_whose_analysis_file_is_missing_retracts_no_rekordbox_cue() {
        let lib = library_with_rekordbox_grid(500);
        seed_rekordbox_cues(&lib);
        let track = stick_track_of_library(&lib, |_| {});
        let stick = stick_keeping(vec![track], |path| !path.as_str().ends_with(".DAT"));
        assert!(
            matches!(
                stick.warnings.as_slice(),
                [pioneer_import::StickWarning::MissingAnalysis { .. }]
            ),
            "{:?}",
            stick.warnings
        );
        let states = HashMap::from([(path_of("Roundtrip"), same_file())]);

        let run = crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection::default(),
        );
        assert_eq!(
            run.summary.counts.applied, 1,
            "the track is imported all the same\n{}\n{}",
            run.out, run.err
        );
        assert_eq!(cue_retracts(&lib), 0, "{}\n{}", run.out, run.err);
        assert_eq!(shown_positions(&lib), vec![777, 1_234, 2_000, 3_001]);
    }

    /// A copy whose cues could not be read, next to copies that state theirs.
    fn copy_unread(first_beat_ms: i32) -> RekordboxTrack {
        RekordboxTrack {
            cues: rekordbox_xml::Cues::Unread,
            ..rb("Someone", first_beat_ms)
        }
    }

    /// An unread copy does not block the restating by the others: the stated copy that has no
    /// cues says rekordbox has none, so both claims go.
    #[test]
    fn an_unread_copy_next_to_a_copy_stating_no_cues_retracts_the_claims() {
        let lib = library_with_rekordbox_grid(500);
        seed_rekordbox_cues(&lib);
        let copies = [copy_unread(500), copy_stating(500, vec![])];
        lib.enrich_from(&copies, false, stick_input());
        assert_eq!(cue_retracts(&lib), 2, "{:?}", lib.writes());
    }

    /// An unread copy takes nothing away from what the others state.
    #[test]
    fn an_unread_copy_next_to_a_copy_stating_the_cues_retracts_nothing() {
        let lib = library_with_rekordbox_grid(500);
        seed_rekordbox_cues(&lib);
        let copies = [
            copy_unread(500),
            copy_stating(500, vec![cue_mark(1, 2.0), cue_mark(-1, 3.001)]),
        ];
        lib.enrich_from(&copies, false, stick_input());
        assert_eq!(cue_retracts(&lib), 0, "{:?}", lib.writes());
    }

    /// The library track has two copies on the stick and only one states the cues: a cue any
    /// copy states stays (the cues shown on the user's grid).
    #[test]
    fn a_cue_one_of_two_copies_states_is_not_retracted_where_it_shows() {
        let lib = library_with_rekordbox_grid(500);
        seed_rekordbox_cues(&lib); // claimed 2000 (hot 1) and 3001 (memory)
        seed_user_grid(&lib, 520); // shown 2020 and 3021
        let copies = [
            copy_stating(500, vec![]),
            copy_stating(500, vec![cue_mark(1, 2.02), cue_mark(-1, 3.021)]),
        ];
        let report = lib.enrich_from(&copies, false, stick_input());
        assert_eq!(cue_retracts(&lib), 0, "{:?}", lib.writes());
        assert_eq!(report.facts.cues, tally(0, 2));
    }

    /// The same where this import rewrites the grid: the cues meet the claims raw.
    #[test]
    fn a_cue_one_of_two_copies_states_is_not_retracted_when_the_grid_is_rewritten() {
        let lib = library_with_rekordbox_grid(500);
        seed_rekordbox_cues(&lib);
        let copies = [
            copy_stating(530, vec![]),
            copy_stating(530, vec![cue_mark(1, 2.0), cue_mark(-1, 3.001)]),
        ];
        lib.enrich_from(&copies, false, stick_input());
        assert!(
            writes_of(&lib, |v| matches!(v, MusicValue::BeatGrid(_))) > 0,
            "the grid is rewritten: {:?}",
            lib.writes()
        );
        assert_eq!(cue_retracts(&lib), 0, "{:?}", lib.writes());
    }

    /// The same, one field stated differently on the stick: exactly that tag is written.
    #[test]
    fn a_tag_changed_on_the_stick_is_the_only_write_of_the_round_trip() {
        use pioneer_export::{map_track, AiffAudio, Day, KeyNotation, StickTrack};

        let lib = FakeLibrary::new();
        seed_the_library_track(&lib);
        let info = lib.backend.get_track(&hash()).expect("the track");
        let mut mapped = map_track(
            &StickTrack::tagged(info),
            &AiffAudio {
                channels: 2,
                frames: 44_100 * 240,
                sample_rate: 44_100,
                depth: 16,
                file_size: 1_000,
            },
            Day {
                year: 2026,
                month: 12,
                day: 10,
            },
            KeyNotation::default(),
        )
        .expect("a track for the stick");
        mapped.track.label = "Other Label".to_string();
        let stick = stick_of(vec![mapped.track]);
        let states = HashMap::from([(path_of("Roundtrip"), same_file())]);
        crate::test_support::run_stick(&lib, &stick, &states, ladder, data::Selection::default());
        let writes = lib.writes();
        assert_eq!(writes.len(), 1, "{writes:?}");
        assert!(matches!(
            &writes[0],
            LibraryRequest::WriteFact {
                fact: library_ipc_client::OpenMusicValue::Known(MusicValue::Label(label)),
                ..
            } if label == "Other Label"
        ));
    }

    /// With the metadata kind off nothing of it is written, whatever the stick says.
    #[test]
    fn the_metadata_kind_off_writes_no_tag_and_no_service_fact() {
        let tracks = [RekordboxTrack {
            composer: Some("Comp".into()),
            ..numbered(1, "One")
        }];
        let run = |metadata: bool| {
            let lib = FakeLibrary::new();
            let report = import_selected(
                &lib,
                &tracks,
                vec![found('a')],
                &[],
                data::Selection {
                    mode: data::Mode::Import(data::Kinds {
                        metadata,
                        ..data::Kinds::default()
                    }),
                    ..data::Selection::default()
                },
                stick_input(),
            );
            (lib, report)
        };
        let (on, on_report) = run(true);
        let (off, off_report) = run(false);
        assert_eq!(
            on.service_facts_of(&lib_hash('a'), "rekordbox.composer"),
            vec!["\"Comp\""]
        );
        assert!(on_report.facts.unwrap().metadata.applied > 0);
        assert_eq!(
            off.service_facts_of(&lib_hash('a'), "rekordbox.composer"),
            Vec::<String>::new()
        );
        assert_eq!(
            writes_of(&off, |v| matches!(
                v,
                MusicValue::Title(_) | MusicValue::Artist(_)
            )),
            0
        );
        assert_eq!(
            off_report.facts.unwrap().metadata,
            data::FactTally::default()
        );
    }

    /// No base is kept for a stick: an energy that disagrees is reported again on every run.
    #[test]
    fn a_stick_energy_conflict_is_reported_on_every_run() {
        let lib = FakeLibrary::new();
        lib.backend
            .write_fact_as(
                &hash(),
                MusicValue::Energy(library_ipc_client::EnergyLevel::new(2).unwrap()),
                &rekordbox_source("any"),
            )
            .unwrap();
        for _ in 0..2 {
            let crate::test_support::StickRun { out, err, .. } = run_stick_of(&lib);
            assert!(out.contains("kept local 1 (conflict)"), "{out}");
            assert!(err.contains("Energy conflicts (kept MDMA):"), "{err}");
        }
    }

    /// Hot cues A to H are all editable, so a stick states every slot (ADR-059 §5): a rekordbox
    /// hot cue in D to H that the stick no longer carries is retracted, as A to C are.
    #[test]
    fn a_stick_import_retracts_a_rekordbox_hot_cue_in_slot_d_to_h_the_stick_dropped() {
        let hot = |num: i32, start_seconds: f64| PositionMark {
            name: String::new(),
            mark_type: 0,
            start_seconds,
            end_seconds: None,
            num,
        };
        let with_cues = |marks: Vec<PositionMark>| RekordboxTrack {
            cues: rekordbox_xml::Cues::Stated(marks),
            ..rb("Someone", 500)
        };
        let lib = FakeLibrary::new();
        // The XML has hot cues A and D (`Num` 0 and 3).
        lib.enrich(&[with_cues(vec![hot(0, 1.0), hot(3, 2.0)])], false);
        let before = lib.write_count();

        // The stick has A, and moved it.
        let report = lib.enrich_from(
            &[with_cues(vec![hot(0, 1.5)])],
            false,
            ImportInput::stick(env!("CARGO_PKG_VERSION")),
        );
        assert_eq!(
            report.facts.cues,
            tally(3, 0),
            "the old A and the dropped D are retracted and the moved A written"
        );
        let requests = lib.writes();
        let retracted: Vec<u32> = requests[before..]
            .iter()
            .filter_map(|request| match request {
                LibraryRequest::RetractFact {
                    fact:
                        library_ipc_client::OpenMusicValue::Known(MusicValue::MemoryCue {
                            position_ms,
                            ..
                        }),
                    ..
                } => Some(*position_ms),
                _ => None,
            })
            .collect();
        assert_eq!(retracted, vec![1_000, 2_000], "the old A and the dropped D");
    }

    // ── progress, canonical hashes, the stick's warnings ─────────────────────────

    #[test]
    fn progress_counts_the_playlists_and_the_tracks() {
        let lib = FakeLibrary::new();
        let (tracks, playlists) = collection();
        let results = vec![
            (
                &tracks[0],
                MatchResult::Definitive(hash(), MatchConfidence::ArtistTitleDuration),
            ),
            (
                &tracks[1],
                MatchResult::NoMatch(track_matcher::NoMatchReason::NoTrackWithArtistTitle),
            ),
        ];
        let mut seen = Vec::new();
        let run = import_collection(
            Collection {
                playlists: &playlists,
                results: &results,
                input: ImportInput::xml(env!("CARGO_PKG_VERSION")),
                origin: xml_origin(),
                skipped: &[],
            },
            None,
            ImportOptions {
                all_playlists: true,
                ..options(true)
            },
            &lib.backend,
            Some(fresh_energy(true)),
            &mut |p| seen.push((p.phase, p.done, p.total)),
        );
        assert!(run.report.facts.is_some());
        assert_eq!(
            seen,
            [
                (Phase::Playlists, 0, 1),
                (Phase::Facts, 0, 1),
                (Phase::Facts, 1, 1)
            ]
        );
    }

    #[test]
    fn an_import_that_prints_says_when_it_is_done_and_phases_have_names() {
        let lib = FakeLibrary::new();
        let (tracks, playlists) = collection();
        let results = vec![(
            &tracks[0],
            MatchResult::Definitive(hash(), MatchConfidence::ArtistTitleDuration),
        )];
        let mut phases = Vec::new();
        apply_import(
            Collection {
                playlists: &playlists,
                results: &results,
                input: ImportInput::xml(env!("CARGO_PKG_VERSION")),
                origin: xml_origin(),
                skipped: &[],
            },
            options(true),
            &lib.backend,
            None,
            &mut |p| phases.push(p.phase),
            &mut Vec::new(),
            &mut Vec::new(),
        )
        .expect("the import");
        assert_eq!(phases, [Phase::Done]);
        let names: Vec<String> = [Phase::Playlists, Phase::Facts, Phase::Done]
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(names, ["playlists", "tracks", "done"]);
        no_progress(Progress {
            phase: Phase::Done,
            done: 0,
            total: 0,
        });
    }

    #[test]
    fn a_hash_is_the_librarys_own_and_one_it_cannot_answer_for_stays() {
        let lib = FakeLibrary::with(&[('a', None)]);
        let (tracks, _) = collection();
        let results = vec![
            (
                &tracks[0],
                MatchResult::Definitive(hash(), MatchConfidence::ArtistTitleDuration),
            ),
            (
                &tracks[1],
                MatchResult::Weak {
                    hash: hash_b(),
                    library_secs: 1,
                },
            ),
        ];
        let canonical = canonical_results(&results, &lib.backend);
        assert_eq!(canonical[0].1, results[0].1);
        assert_eq!(canonical[1].1, results[1].1, "the library does not know it");
    }

    #[test]
    fn the_warnings_of_a_stick_read_lead_the_report_of_its_import() {
        let lib = FakeLibrary::new();
        let (mut stick, states) = stick_and_states();
        stick
            .warnings
            .push(pioneer_import::StickWarning::NoAnalysisPath { track_id: 3 });
        let resolution = resolve(&stick.tracks, &states, ladder).with_warnings_of(&stick);
        assert_eq!(resolution.warnings().len(), 1);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        plan_resolved(
            &stick.playlists,
            &resolution,
            PlanOptions::default(),
            env!("CARGO_PKG_VERSION"),
            stick_origin(),
            &lib.backend,
            &mut no_progress,
            &mut out,
            &mut err,
        )
        .expect("the import");
        let err = String::from_utf8(err).unwrap();
        assert!(err.starts_with("warning: "), "{err}");
    }

    #[test]
    fn an_error_is_returned_whatever_the_printing_does() {
        struct Broken;
        impl std::io::Write for Broken {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("closed"))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let lib = FakeLibrary::new();
        let (tracks, playlists) = collection();
        let results = vec![(
            &tracks[0],
            MatchResult::Definitive(hash(), MatchConfidence::ArtistTitleDuration),
        )];
        let failed = |report: Option<std::path::PathBuf>| {
            apply_import(
                Collection {
                    playlists: &playlists,
                    results: &results,
                    input: ImportInput::xml(env!("CARGO_PKG_VERSION")),
                    origin: xml_origin(),
                    skipped: &[],
                },
                ImportOptions {
                    report,
                    ..options(true)
                },
                &lib.backend,
                None,
                &mut no_progress,
                &mut Broken,
                &mut Broken,
            )
        };
        // Nothing failed but the printing: that is the error.
        assert!(matches!(failed(None), Err(ImportError::Io(_))));
        // The import failed (no such directory for the report file): that is the error.
        let missing = std::path::PathBuf::from("/nonexistent-dir-for-the-test/report.tsv");
        assert!(matches!(
            failed(Some(missing)),
            Err(ImportError::Report { .. })
        ));
    }

    // ── selection: which tracks, in which order, which kinds, and the missing lines ──────

    fn lib_hash(c: char) -> ContentHash {
        crate::test_support::hash(c)
    }

    fn found(c: char) -> MatchResult {
        MatchResult::Definitive(lib_hash(c), MatchConfidence::ArtistTitleDuration)
    }

    fn not_found() -> MatchResult {
        MatchResult::NoMatch(track_matcher::NoMatchReason::NoTrackWithArtistTitle)
    }

    fn numbered(id: u32, title: &str) -> RekordboxTrack {
        RekordboxTrack {
            track_id: id,
            name: title.to_string(),
            rating: 204,
            ..rb("Art", 500)
        }
    }

    fn list(name: &str, ids: &[u32]) -> rekordbox_xml::RekordboxPlaylist {
        rekordbox_xml::RekordboxPlaylist {
            name: name.to_string(),
            path: vec![name.to_string()],
            track_ids: ids.to_vec(),
        }
    }

    /// Import `tracks` (each with its match) and `playlists` as `input`, all playlists and
    /// all facts on, with `selection`.
    fn import_selected(
        lib: &FakeLibrary,
        tracks: &[RekordboxTrack],
        outcomes: Vec<MatchResult>,
        playlists: &[rekordbox_xml::RekordboxPlaylist],
        selection: data::Selection,
        input: ImportInput,
    ) -> data::ImportReport {
        import_run(lib, tracks, outcomes, playlists, selection, input, false)
    }

    /// [`import_selected`], or its dry run.
    fn import_run(
        lib: &FakeLibrary,
        tracks: &[RekordboxTrack],
        outcomes: Vec<MatchResult>,
        playlists: &[rekordbox_xml::RekordboxPlaylist],
        selection: data::Selection,
        input: ImportInput,
        dry_run: bool,
    ) -> data::ImportReport {
        let results: Vec<(&RekordboxTrack, MatchResult)> = tracks.iter().zip(outcomes).collect();
        import_collection(
            Collection {
                playlists,
                results: &results,
                input,
                origin: stick_origin(),
                skipped: &[],
            },
            None,
            ImportOptions {
                all_playlists: true,
                selection,
                ..options(dry_run)
            },
            &lib.backend,
            Some(fresh_energy(false)),
            &mut no_progress,
        )
        .report
    }

    /// Three matched tracks a, b, c (ids 1 to 3, one playlist each) and an orphaned d (id 4).
    fn three_playlists_and_an_orphan() -> (
        Vec<RekordboxTrack>,
        Vec<MatchResult>,
        Vec<rekordbox_xml::RekordboxPlaylist>,
    ) {
        (
            vec![
                numbered(1, "One"),
                numbered(2, "Two"),
                numbered(3, "Three"),
                numbered(4, "Four"),
            ],
            vec![found('a'), found('b'), found('c'), found('d')],
            vec![list("P1", &[1]), list("P2", &[2]), list("P3", &[3])],
        )
    }

    fn stick_input() -> ImportInput {
        ImportInput::stick(env!("CARGO_PKG_VERSION"))
    }

    /// The library tracks facts were written to, in the order the writes began.
    fn written_order(lib: &FakeLibrary) -> Vec<char> {
        let mut order = Vec::new();
        for request in lib.writes() {
            if let LibraryRequest::WriteFact { hash, .. } = request {
                let c = hash.as_str().chars().nth("sha256:".len()).unwrap();
                if !order.contains(&c) {
                    order.push(c);
                }
            }
        }
        order
    }

    fn selection(playlists: data::PlaylistSelection, orphaned: data::Orphaned) -> data::Selection {
        data::Selection {
            playlists,
            orphaned,
            ..data::Selection::default()
        }
    }

    #[test]
    fn the_fast_lane_playlists_are_visited_first_then_the_rest_then_the_orphans() {
        let (tracks, outcomes, playlists) = three_playlists_and_an_orphan();
        let lib = FakeLibrary::new();
        import_selected(
            &lib,
            &tracks,
            outcomes,
            &playlists,
            selection(
                data::PlaylistSelection::All {
                    first: vec![data::PlaylistId::new(["P3"]), data::PlaylistId::new(["P2"])],
                },
                data::Orphaned::All,
            ),
            stick_input(),
        );
        assert_eq!(written_order(&lib), ['c', 'b', 'a', 'd']);
    }

    #[test]
    fn only_skips_the_playlists_and_tracks_it_does_not_choose() {
        let (tracks, outcomes, playlists) = three_playlists_and_an_orphan();
        let lib = FakeLibrary::new();
        let report = import_selected(
            &lib,
            &tracks,
            outcomes,
            &playlists,
            selection(
                data::PlaylistSelection::Only(vec![data::PlaylistId::new(["P2"])]),
                data::Orphaned::None,
            ),
            stick_input(),
        );
        assert_eq!(written_order(&lib), ['b']);
        assert!(lib.playlist("P2").is_some());
        assert_eq!((lib.playlist("P1"), lib.playlist("P3")), (None, None));
        let names: Vec<&str> = report
            .playlists
            .changes
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(names, ["P2"]);
    }

    #[test]
    fn orphaned_tracks_are_all_none_or_some() {
        let written_with = |orphaned: data::Orphaned| {
            let (tracks, outcomes, playlists) = three_playlists_and_an_orphan();
            let mut tracks = tracks;
            tracks.push(numbered(5, "Five"));
            let mut outcomes = outcomes;
            outcomes.push(found('e'));
            let lib = FakeLibrary::new();
            import_selected(
                &lib,
                &tracks,
                outcomes,
                &playlists,
                selection(
                    data::PlaylistSelection::Only(vec![data::PlaylistId::new(["P1"])]),
                    orphaned,
                ),
                stick_input(),
            );
            written_order(&lib)
        };
        assert_eq!(written_with(data::Orphaned::All), ['a', 'd', 'e']);
        assert_eq!(written_with(data::Orphaned::None), ['a']);
        assert_eq!(written_with(data::Orphaned::Only(vec![5])), ['a', 'e']);
    }

    #[test]
    fn an_excluded_track_gets_no_facts_and_its_place_in_a_playlist_says_excluded() {
        // 1 and 2 in P1; 3 an orphan the library lacks. 2 and 3 are left out.
        let tracks = [numbered(1, "One"), numbered(2, "Two"), numbered(3, "Three")];
        let outcomes = || vec![found('a'), found('b'), not_found()];
        let playlists = [list("P1", &[1, 2])];
        let selection = data::Selection {
            exclude: vec![2, 3],
            ..data::Selection::default()
        };
        let lib = FakeLibrary::new();
        let report = import_selected(
            &lib,
            &tracks,
            outcomes(),
            &playlists,
            selection.clone(),
            stick_input(),
        );
        assert_eq!(written_order(&lib), ['a'], "no fact for the excluded track");
        let p1 = lib.playlist("P1").expect("written");
        let lines: Vec<&str> = p1.lines().collect();
        assert_eq!(lines.len(), 2, "{p1}");
        assert_eq!(
            lines[1],
            "# missing: Art - Two (excluded; rekordbox stick DJ)"
        );
        let change = &report.playlists.changes[0];
        assert_eq!((change.tracks, change.missing), (1, 1));
        // only the visited tracks are counted: the excluded orphan is not unmatched, in a real
        // run and in a dry run alike
        for dry_run in [false, true] {
            let report = import_run(
                &FakeLibrary::new(),
                &tracks,
                outcomes(),
                &playlists,
                selection.clone(),
                stick_input(),
                dry_run,
            );
            assert_eq!(
                (report.matches.matched, report.matches.unmatched),
                (1, 0),
                "dry run: {dry_run}"
            );
            assert!(report.problems.is_empty(), "{:?}", report.problems);
        }
    }

    #[test]
    fn an_excluded_copy_with_another_grid_does_not_hold_back_the_grid_of_the_copy_imported() {
        // two copies of one library track whose grids disagree
        let one = numbered(1, "One");
        let copy = RekordboxTrack {
            track_id: 2,
            name: "One".to_string(),
            ..rb("Art", 900)
        };
        let tracks = [one, copy];
        let playlists = [list("P1", &[1, 2])];
        let is_grid = |v: &MusicValue| matches!(v, MusicValue::BeatGrid { .. });
        let grids_with = |exclude: Vec<u32>| {
            let lib = FakeLibrary::new();
            import_selected(
                &lib,
                &tracks,
                vec![found('a'), found('a')],
                &playlists,
                data::Selection {
                    exclude,
                    ..data::Selection::default()
                },
                stick_input(),
            );
            writes_of(&lib, is_grid)
        };
        assert_eq!(grids_with(vec![]), 0, "the copies disagree: no grid");
        assert_eq!(
            grids_with(vec![2]),
            1,
            "the excluded copy is not decided with"
        );
    }

    fn writes_of(lib: &FakeLibrary, wanted: impl Fn(&MusicValue) -> bool) -> usize {
        lib.writes()
            .iter()
            .filter(|request| {
                matches!(request, LibraryRequest::WriteFact {
                    fact: library_ipc_client::OpenMusicValue::Known(value), ..
                } if wanted(value))
            })
            .count()
    }

    #[test]
    fn each_kind_switched_off_writes_none_of_its_facts_while_bpm_key_and_grid_apply() {
        let is_cue = |v: &MusicValue| matches!(v, MusicValue::MemoryCue { .. });
        let is_energy = |v: &MusicValue| matches!(v, MusicValue::Energy(_));
        let run = |kinds: data::Kinds| {
            let (tracks, outcomes, playlists) = three_playlists_and_an_orphan();
            let lib = FakeLibrary::new();
            import_selected(
                &lib,
                &tracks[..1],
                outcomes[..1].to_vec(),
                &playlists[..1],
                data::Selection {
                    mode: data::Mode::Import(kinds),
                    ..data::Selection::default()
                },
                stick_input(),
            );
            lib
        };
        let all = run(data::Kinds::default());
        assert_eq!(writes_of(&all, is_cue), 1);
        assert_eq!(writes_of(&all, is_energy), 1);
        assert!(all.playlist("P1").is_some());

        let no_cues = run(data::Kinds {
            cues: false,
            ..data::Kinds::default()
        });
        assert_eq!(writes_of(&no_cues, is_cue), 0);
        assert_eq!(writes_of(&no_cues, is_energy), 1);

        let no_energy = run(data::Kinds {
            energy: false,
            ..data::Kinds::default()
        });
        assert_eq!(writes_of(&no_energy, is_energy), 0);
        assert_eq!(writes_of(&no_energy, is_cue), 1);

        let no_playlists = run(data::Kinds {
            playlists: false,
            ..data::Kinds::default()
        });
        assert_eq!(no_playlists.playlist("P1"), None);

        // Whatever is off, BPM, key and grid are applied.
        for lib in [&no_cues, &no_energy, &no_playlists] {
            assert_eq!(writes_of(lib, |v| matches!(v, MusicValue::Bpm(_))), 1);
            assert_eq!(writes_of(lib, |v| matches!(v, MusicValue::Key(_))), 1);
            assert_eq!(writes_of(lib, |v| matches!(v, MusicValue::BeatGrid(_))), 1);
        }
        let everything_off = run(data::Kinds {
            playlists: false,
            cues: false,
            energy: false,
            metadata: false,
            audio: false,
        });
        assert_eq!(
            writes_of(&everything_off, |v| matches!(v, MusicValue::BeatGrid(_))),
            1
        );
        assert_eq!(writes_of(&everything_off, is_cue), 0);
    }

    fn ambiguous() -> MatchResult {
        MatchResult::Ambiguous(
            vec![lib_hash('x'), lib_hash('y')],
            track_matcher::AmbiguityReason::WithinTolerance,
        )
    }

    /// Entries: a found track, one the library lacks, a found track, an ambiguous one, and an
    /// id the collection does not have.
    fn playlist_with_unresolved_entries(
        arrived: bool,
    ) -> (
        Vec<RekordboxTrack>,
        Vec<MatchResult>,
        Vec<rekordbox_xml::RekordboxPlaylist>,
    ) {
        (
            vec![
                numbered(1, "One"),
                numbered(2, "Lost"),
                numbered(3, "Three"),
                numbered(4, "Vague"),
            ],
            vec![
                found('a'),
                if arrived { found('d') } else { not_found() },
                found('c'),
                ambiguous(),
            ],
            vec![list("Set", &[1, 2, 3, 4, 99])],
        )
    }

    #[test]
    fn an_unresolved_entry_is_a_missing_line_at_its_position() {
        let (tracks, outcomes, playlists) = playlist_with_unresolved_entries(false);
        let lib = FakeLibrary::new();
        let report = import_selected(
            &lib,
            &tracks,
            outcomes,
            &playlists,
            data::Selection::default(),
            stick_input(),
        );
        let content = lib.playlist("Set").expect("written");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 5, "{content}");
        assert!(lines[0].starts_with("aaaaaaaaaaaa"), "{content}");
        assert_eq!(
            lines[1],
            "# missing: Art - Lost (not in library; rekordbox stick DJ)"
        );
        assert!(lines[2].starts_with("cccccccccccc"), "{content}");
        assert_eq!(
            lines[3],
            "# missing: Art - Vague (ambiguous; rekordbox stick DJ) {xxxxxxxxxxxx|yyyyyyyyyyyy}"
        );
        assert_eq!(
            lines[4],
            "# missing: rekordbox track 99 (file not on stick; rekordbox stick DJ)"
        );
        let change = &report.playlists.changes[0];
        assert_eq!((change.tracks, change.missing), (2, 3));
    }

    /// A playlist of `count` entries that the library lacks, then the same playlist once
    /// every entry is there.
    fn big_playlist(count: u32, arrived: bool) -> (Vec<RekordboxTrack>, Vec<MatchResult>) {
        (
            (1..=count).map(|id| numbered(id, "T")).collect(),
            (1..=count)
                .map(|_| if arrived { found('a') } else { not_found() })
                .collect(),
        )
    }

    #[test]
    fn a_playlist_keeps_twenty_missing_lines_and_counts_the_rest_while_the_report_lists_all() {
        for (count, comments, closing) in [
            (20, 20, None),
            (21, 20, Some("# and 1 more missing (see the import report)")),
            (
                45,
                20,
                Some("# and 25 more missing (see the import report)"),
            ),
        ] {
            let (tracks, outcomes) = big_playlist(count, false);
            let ids: Vec<u32> = (1..=count).collect();
            let lib = FakeLibrary::new();
            let report = import_selected(
                &lib,
                &tracks,
                outcomes,
                &[list("Big", &ids)],
                data::Selection::default(),
                stick_input(),
            );
            let content = lib.playlist("Big").expect("written");
            let lines: Vec<&str> = content.lines().collect();
            let in_place = lines.iter().filter(|l| l.starts_with("# missing:")).count();
            assert_eq!(in_place, comments, "{count}");
            assert_eq!(
                lines.last().copied().filter(|l| l.starts_with("# and")),
                closing
            );
            assert_eq!(
                lines.len(),
                comments + usize::from(closing.is_some()),
                "{count}"
            );
            let change = &report.playlists.changes[0];
            assert_eq!(change.missing, count as usize, "the count is every entry");
            assert_eq!(
                report.playlists.unresolved[0].missing.len(),
                count as usize,
                "the report lists every entry"
            );
        }
    }

    #[test]
    fn a_rerun_where_everything_resolves_leaves_no_comments() {
        let (tracks, outcomes) = big_playlist(45, true);
        let ids: Vec<u32> = (1..=45).collect();
        let lib = FakeLibrary::new();
        import_selected(
            &lib,
            &tracks,
            outcomes,
            &[list("Big", &ids)],
            data::Selection::default(),
            stick_input(),
        );
        let content = lib.playlist("Big").expect("written");
        assert_eq!(content.lines().count(), 45);
        assert!(!content.contains('#'), "{content}");
    }

    #[test]
    fn an_xml_import_names_its_file_and_says_not_in_library_for_an_unknown_entry() {
        let (tracks, outcomes, playlists) = playlist_with_unresolved_entries(false);
        let results: Vec<(&RekordboxTrack, MatchResult)> = tracks.iter().zip(outcomes).collect();
        let lib = FakeLibrary::new();
        import_collection(
            Collection {
                playlists: &playlists,
                results: &results,
                input: ImportInput::xml(env!("CARGO_PKG_VERSION")),
                origin: Origin::Xml {
                    file: "export.xml".to_string(),
                },
                skipped: &[],
            },
            None,
            ImportOptions {
                all_playlists: true,
                ..options(false)
            },
            &lib.backend,
            None,
            &mut no_progress,
        );
        let content = lib.playlist("Set").expect("written");
        assert!(
            content.contains("# missing: Art - Lost (not in library; rekordbox xml export.xml)"),
            "{content}"
        );
        assert!(
            content.contains(
                "# missing: rekordbox track 99 (not in collection; rekordbox xml export.xml)"
            ),
            "{content}"
        );
    }

    #[test]
    fn a_playlist_of_only_unresolved_entries_is_still_written() {
        let tracks = [numbered(1, "Lost")];
        let lib = FakeLibrary::new();
        import_selected(
            &lib,
            &tracks,
            vec![not_found()],
            &[list("Later", &[1])],
            data::Selection::default(),
            stick_input(),
        );
        assert_eq!(
            lib.playlist("Later").as_deref(),
            Some("# missing: Art - Lost (not in library; rekordbox stick DJ)\n")
        );
    }

    #[test]
    fn running_again_after_the_track_arrived_leaves_the_real_entry_and_no_comment() {
        let lib = FakeLibrary::new();
        for arrived in [false, true] {
            let (tracks, outcomes, playlists) = playlist_with_unresolved_entries(arrived);
            import_selected(
                &lib,
                &tracks,
                outcomes,
                &playlists,
                data::Selection::default(),
                stick_input(),
            );
        }
        let content = lib.playlist("Set").expect("written");
        let lines: Vec<&str> = content.lines().collect();
        assert!(lines[1].starts_with("dddddddddddd"), "{content}");
        assert_eq!(
            lines.iter().filter(|l| l.starts_with("# missing:")).count(),
            2,
            "only the ambiguous entry and the unknown id remain: {content}"
        );
        assert!(!content.contains("Lost"), "{content}");
    }

    #[test]
    fn a_stick_always_applies_bpm_key_and_grid_whatever_else_is_off() {
        let lib = FakeLibrary::new();
        let (stick, states) = stick_and_states();
        crate::test_support::run_stick(
            &lib,
            &stick,
            &states,
            ladder,
            data::Selection {
                mode: data::Mode::Import(data::Kinds {
                    playlists: false,
                    cues: false,
                    energy: false,
                    metadata: false,
                    audio: false,
                }),
                ..data::Selection::default()
            },
        );
        // Two matched tracks (the same file and the other file), one of each fact.
        for wanted in [
            (|v: &MusicValue| matches!(v, MusicValue::Bpm(_))) as fn(&MusicValue) -> bool,
            |v| matches!(v, MusicValue::Key(_)),
            |v| matches!(v, MusicValue::BeatGrid(_)),
        ] {
            assert_eq!(writes_of(&lib, wanted), 2);
        }
        assert_eq!(
            writes_of(&lib, |v| matches!(v, MusicValue::MemoryCue { .. })),
            0
        );
        assert_eq!(writes_of(&lib, |v| matches!(v, MusicValue::Energy(_))), 0);
    }

    #[test]
    fn the_playlist_option_is_written_like_every_playlist_with_missing_lines() {
        let (tracks, outcomes, _) = playlist_with_unresolved_entries(false);
        let results: Vec<(&RekordboxTrack, MatchResult)> = tracks.iter().zip(outcomes).collect();
        let lib = FakeLibrary::new();
        let run = import_collection(
            Collection {
                playlists: &[],
                results: &results,
                input: stick_input(),
                origin: stick_origin(),
                skipped: &[],
            },
            None,
            ImportOptions {
                playlist: Some(SanitizedPlaylistName::new("everything").unwrap()),
                ..options(false)
            },
            &lib.backend,
            None,
            &mut no_progress,
        );
        let content = lib.playlist("everything").expect("written");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 4, "{content}");
        assert!(lines[0].starts_with("aaaaaaaaaaaa"), "{content}");
        assert_eq!(
            lines[1],
            "# missing: Art - Lost (not in library; rekordbox stick DJ)"
        );
        assert!(lines[2].starts_with("cccccccccccc"), "{content}");
        assert_eq!(
            lines[3],
            "# missing: Art - Vague (ambiguous; rekordbox stick DJ) {xxxxxxxxxxxx|yyyyyyyyyyyy}"
        );
        let change = &run.report.playlists.changes[0];
        assert_eq!((change.tracks, change.missing), (2, 2));
    }

    #[test]
    fn a_deleted_or_purged_stick_track_is_named_in_the_missing_line() {
        let tracks = [numbered(1, "One"), numbered(2, "Gone"), numbered(3, "Bin")];
        let results = [(&tracks[0], found('a'))];
        let skipped = [
            (&tracks[1], stick::Skip::Deleted),
            (&tracks[2], stick::Skip::Purged),
        ];
        let lib = FakeLibrary::new();
        import_collection(
            Collection {
                playlists: &[list("Set", &[1, 2, 3, 77])],
                results: &results,
                input: stick_input(),
                origin: stick_origin(),
                skipped: &skipped,
            },
            None,
            ImportOptions {
                all_playlists: true,
                ..options(false)
            },
            &lib.backend,
            None,
            &mut no_progress,
        );
        let content = lib.playlist("Set").expect("written");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(
            lines[1..],
            [
                "# missing: Art - Gone (deleted on the node; rekordbox stick DJ)",
                "# missing: Art - Bin (purged on the node; rekordbox stick DJ)",
                "# missing: rekordbox track 77 (file not on stick; rekordbox stick DJ)",
            ],
            "{content}"
        );
    }

    const EXPECTED_OUT_ENRICH: &str = concat!(
        "Matched:     1 tracks\n",
        "Ambiguous:   0 tracks (need manual resolution)\n",
        "Unmatched:   1 tracks\n",
        "0 variable tempos, 0 grid conflicts (no grid imported for those)\n",
        "Enrich (1 fact(s) written):\n",
        "  BPM          applied 0, unchanged 1, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "  Key          applied 0, unchanged 1, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "  Beat grid    applied 1, unchanged 0, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "    grid: Someone - Sunrise: first beat 156 ms, 128.00 bpm, 4/bar \u{2192} first beat 0 ms, \
         128.00 bpm, 4/bar (edited in rekordbox)\n",
        "  Memory cues  applied 0, unchanged 1, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "Energy: applied 1, cleared 0, kept local 0 (conflict), unchanged 0, failed 0\n",
    );
    const EXPECTED_ERR_ENRICH: &str =
        concat!("\n", "Unmatched tracks:\n", "  Nobody - Lost (lost.mp3)\n");
    const EXPECTED_OUT_DRY: &str = concat!(
        "Matched:     1 tracks\n",
        "Ambiguous:   0 tracks (need manual resolution)\n",
        "Unmatched:   1 tracks\n",
        "0 variable tempos, 0 grid conflicts (no grid imported for those)\n",
        "[dry-run] Would create playlist 'imported' with 1 tracks\n",
        "  1 missing (written as '# missing:' lines in 'imported')\n",
        "[dry-run] Would create playlist 'Warm-up' (from 'Warm up') with 1 tracks\n",
        "  1 missing (written as '# missing:' lines in 'Warm-up')\n",
        "Playlists (dry run): would write 2, skipped 0\n",
        "[dry-run] Would write BPM 128 for Someone - Sunrise\n",
        "[dry-run] Would write Key 8A for Someone - Sunrise\n",
        "[dry-run] Would write beat grid first beat 0 ms, 128.00 bpm, 4/bar (rekordbox xml) \
         for Someone - Sunrise\n",
        "[dry-run] Would write Cue Memory @1000ms for Someone - Sunrise\n",
        "Enrich (dry run, nothing written; 4 fact(s) would be written):\n",
        "  BPM          would apply 1, unchanged 0, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "  Key          would apply 1, unchanged 0, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "  Beat grid    would apply 1, unchanged 0, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "    grid: Someone - Sunrise: no grid \u{2192} first beat 0 ms, 128.00 bpm, 4/bar \
         (no grid in MDMA)\n",
        "  Memory cues  would apply 1, unchanged 0, kept local 0 (conflict), kept MDMA edit 0, failed 0\n",
        "[dry-run] Would apply energy 8 (4\u{2605}) for Someone - Sunrise\n",
        "Energy: would apply 1, would clear 0, kept local 0 (conflict), unchanged 0, failed 0\n",
    );
    const EXPECTED_ERR_DRY: &str = concat!(
        "\n",
        "Unmatched tracks:\n",
        "  Nobody - Lost (lost.mp3)\n",
        "\n",
        "Playlist entries not resolved (would be written as '# missing:' lines):\n",
        "  Warm up: 1 of 2 entries (1 not in library)\n",
    );
}
