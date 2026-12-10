//! The apply stage: everything after matching, for the collection of any input.

use crate::energy::{Bases, EnergySync};
use crate::enrich::{Enricher, GridChange, PlaylistTally};
use crate::precision::ImportInput;
use crate::report::{self, who, Candidate, Problem};
use crate::stick;
use crate::ImportError;
use library_ipc_client::{ContentHash, TrackInfo};
use library_search::TrackQuery;
use playlist_import::{
    format_write_outcome, write_playlist, LibraryTrackLookup, LookupError, SanitizedPlaylistName,
};
use rekordbox_xml::RekordboxTrack;
use std::io::Write;
use track_matcher::{CandidateTrack, MatchResult};

/// Say what the resolution decided, then apply the stick like any collection. The stick has
/// no exchange state: energy is merged against fresh bases (every base 0 stars) that are
/// never loaded or saved (ADR-057 decision 6). The facts are written as the stick source
/// of `writer_version`.
#[allow(clippy::too_many_arguments)]
pub fn apply_resolved(
    playlists: &[rekordbox_xml::RekordboxPlaylist],
    resolution: &stick::Resolution<'_>,
    options: ImportOptions,
    enrich: bool,
    writer_version: &str,
    library: &mdma_client::LibraryBackend,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<(), ImportError> {
    for line in resolution.summary_lines() {
        writeln!(out, "{line}")?;
    }
    for line in resolution.detail_lines() {
        writeln!(err, "{line}")?;
    }
    let energy = enrich.then(|| EnergySync::new(Bases::unrecorded(), options.dry_run));
    // The bases it gives back are dropped, not kept: nothing is remembered of a stick.
    apply_import(
        Collection {
            playlists,
            results: &resolution.results,
            input: ImportInput::stick(writer_version),
        },
        options,
        library,
        energy,
        out,
        err,
    )?;
    Ok(())
}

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
}

/// Everything after matching: summary, report, playlists, enrichment and energy.
/// Works on the collection of any input.
///
/// With `enrich` (the energy merge, from the loaded bases) the facts and the energy are
/// written too, and the bases to keep are returned (none for a dry run, or without
/// `enrich`). The report, summaries, warnings and per-fact lines go to `out` and `err`.
pub fn apply_import(
    collection: Collection<'_>,
    options: ImportOptions,
    library: &mdma_client::LibraryBackend,
    enrich: Option<EnergySync>,
    out: &mut impl Write,
    err: &mut impl Write,
) -> Result<Option<Bases>, ImportError> {
    let Collection {
        playlists,
        results,
        input,
    } = collection;
    let ImportOptions {
        playlist,
        all_playlists,
        report,
        dry_run,
    } = options;

    let summary = report::summarize(results);
    debug_assert_eq!(summary.total(), results.len());
    // Definitive and weak matches both go into playlists and get enriched.
    let matched = report::matched(results);
    writeln!(out, "Matched:   {:3} tracks", matched.len())?;
    writeln!(
        out,
        "Ambiguous: {:3} tracks (need manual resolution)",
        summary.ambiguous
    )?;
    writeln!(out, "Unmatched: {:3} tracks", summary.unmatched)?;
    writeln!(
        out,
        "{} variable tempos, {} grid conflicts (no grid imported for those)",
        summary.variable_tempos, summary.grid_conflicts
    )?;
    // The grid per library track: decided once, from all its rekordbox copies.
    let grid_choices = report::grid_choices(results);

    // The report rows, from the same match results. The candidates' details are
    // only fetched for a report: they are not needed otherwise.
    let problems = report::problems(results, |hash| {
        if report.is_none() {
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
    // What `--all-playlists` would do with the playlists: written below, and the
    // source of the name problems in the report.
    let mut plan = report::plan_playlists(playlists, results, playlist.as_ref().map(|p| p.name()));
    let covers_playlists = all_playlists || report.is_some();
    let report_data = report::Report {
        problems,
        // What each playlist loses; the report covers every playlist of the collection.
        playlists: if covers_playlists {
            report::tally_playlists(playlists, results)
        } else {
            vec![]
        },
        // The playlists an `--all-playlists` import would write.
        issues: if covers_playlists {
            std::mem::take(&mut plan.issues)
        } else {
            report::NameIssues::default()
        },
    };

    if let Some(report_path) = &report {
        // Written with --dry-run too: it is a report, not a change to the library.
        std::fs::write(report_path, report::render_tsv(&report_data)).map_err(|error| {
            ImportError::Report {
                path: report_path.clone(),
                error,
            }
        })?;
        writeln!(
            out,
            "{} unmatched, {} ambiguous, {} weak, {} shared, \
             {} variable tempos, {} grid conflicts \u{2192} report written to {}",
            summary.unmatched,
            summary.ambiguous,
            summary.weak,
            summary.shared,
            summary.variable_tempos,
            summary.grid_conflicts,
            report_path.display()
        )?;
        if lookup_failures > 0 {
            writeln!(
                err,
                "{lookup_failures} candidate lookup(s) failed; marked `<lookup failed: ..>` in the report"
            )?;
        }
    } else {
        // Print unmatched tracks to stderr
        let unmatched: Vec<&RekordboxTrack> = report_data
            .problems
            .iter()
            .filter_map(|p| match p {
                Problem::Unmatched { track, .. } => Some(*track),
                _ => None,
            })
            .collect();
        if !unmatched.is_empty() {
            writeln!(err)?;
            writeln!(err, "Unmatched tracks:")?;
            for t in &unmatched {
                let location = report::location_path(t);
                let filename = std::path::Path::new(&location)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&location);
                writeln!(err, "  {} ({})", who(t), filename)?;
            }
        }

        // Print ambiguous tracks to stderr
        let ambiguous: Vec<(&RekordboxTrack, &[Candidate])> = report_data
            .problems
            .iter()
            .filter_map(|p| match p {
                Problem::Ambiguous {
                    track, candidates, ..
                } => Some((*track, candidates.as_slice())),
                _ => None,
            })
            .collect();
        if !ambiguous.is_empty() {
            writeln!(err)?;
            writeln!(err, "Ambiguous tracks (multiple candidates):")?;
            for (t, candidates) in &ambiguous {
                writeln!(err, "  {}", who(t))?;
                for c in candidates.iter().take(3) {
                    let h = c.hash.as_str();
                    writeln!(err, "    candidate: {}", h.get(..16).unwrap_or(h))?;
                }
            }
        }
        if summary.weak + summary.shared > 0 {
            writeln!(err)?;
            writeln!(
                err,
                "{} weak (duration differs) and {} shared (several tracks, one library track) \
                 matches are not listed; use --report to see them",
                summary.weak, summary.shared
            )?;
        }
        // Grid conflicts change what the import writes, so they are listed.
        let conflicts: Vec<&Problem> = report_data
            .problems
            .iter()
            .filter(|p| matches!(p, Problem::GridConflict { .. }))
            .collect();
        if !conflicts.is_empty() {
            writeln!(err)?;
            writeln!(err, "Grid conflicts (copies disagree; no grid imported):")?;
            for p in conflicts {
                writeln!(err, "  {}", who(p.track()))?;
            }
        }
    }

    let losing: Vec<_> = report_data
        .playlists
        .iter()
        .filter(|d| d.dropped() > 0)
        .collect();
    if !losing.is_empty() {
        writeln!(err)?;
        writeln!(
            err,
            "Playlist entries dropped (track unmatched, ambiguous or not in the collection):"
        )?;
        for d in losing {
            writeln!(err, "  {}: {}", d.playlist, d.describe())?;
        }
    }
    for c in report_data
        .issues
        .collisions
        .iter()
        .filter(|_| all_playlists)
    {
        writeln!(
            err,
            "Playlists {} all become '{}'; each replaces the one before",
            c.playlists
                .iter()
                .map(|p| format!("'{p}'"))
                .collect::<Vec<_>>()
                .join(", "),
            c.name
        )?;
    }

    let mut playlists_done = PlaylistTally::default();
    let wrote_playlists = playlist.is_some() || all_playlists;

    // Create --playlist if requested
    if let Some(arg) = playlist {
        if let Some(note) = arg.change_note() {
            writeln!(err, "{note}")?;
        }
        let name = arg.name();
        let sanitized = name.as_str();
        let hashes: Vec<ContentHash> = matched.iter().map(|(_, h)| h.clone()).collect();

        if dry_run {
            writeln!(
                out,
                "[dry-run] Would create playlist '{}' with {} tracks",
                sanitized,
                hashes.len()
            )?;
            playlists_done.written += 1;
        } else {
            let created = write_playlist(library, name, &hashes).map_err(ImportError::Playlist)?;
            writeln!(
                out,
                "{}",
                format_write_outcome(sanitized, hashes.len(), created)
            )?;
            playlists_done.written += 1;
            playlists_done.replaced += usize::from(!created);
        }
    }

    // Create --all-playlists
    if all_playlists {
        for rb_playlist in &plan.nothing_matched {
            writeln!(
                err,
                "Skipping playlist '{}': no matched tracks",
                rb_playlist.name
            )?;
            playlists_done.skipped += 1;
        }
        for skipped in &report_data.issues.skipped {
            writeln!(
                err,
                "Skipping playlist '{}': {}",
                skipped.playlist, skipped.reason
            )?;
            playlists_done.skipped += 1;
        }
        for planned in &plan.writes {
            let rb_playlist = planned.source;
            let target = &planned.target;
            let resolved = &planned.hashes;
            let sanitized = target.name().as_str();

            if dry_run {
                writeln!(
                    out,
                    "[dry-run] Would create playlist '{}' (from '{}') with {} tracks",
                    sanitized,
                    rb_playlist.name,
                    resolved.len()
                )?;
                playlists_done.written += 1;
            } else {
                match write_playlist(library, target.name(), resolved) {
                    Ok(created) => {
                        writeln!(
                            out,
                            "{}",
                            format_write_outcome(sanitized, resolved.len(), created)
                        )?;
                        playlists_done.written += 1;
                        playlists_done.replaced += usize::from(!created);
                    }
                    Err(e) => {
                        writeln!(err, "Failed to write playlist '{}': {}", sanitized, e)?;
                        playlists_done.failed += 1;
                    }
                }
            }
        }
    }
    if wrote_playlists {
        writeln!(out, "{}", playlists_done.summary(dry_run))?;
    }

    // Enrich BPM/Key facts
    let mut bases = None;
    if let Some(mut energy) = enrich {
        let report = {
            let enricher = Enricher::new(library, input, dry_run, &mut *out, &mut *err);
            enricher.matched(&matched, &grid_choices, Some(&mut energy))
        };

        // What was written (or, with --dry-run, would be), per kind of fact.
        writeln!(out, "{}", report.summary(dry_run))?;
        let grid_conflicts: Vec<&GridChange> = report
            .grid_changes
            .iter()
            .filter(|c| c.is_conflict())
            .collect();
        if !grid_conflicts.is_empty() {
            writeln!(err)?;
            writeln!(err, "Grid conflicts (rekordbox taken):")?;
            for conflict in grid_conflicts {
                writeln!(err, "{}", conflict.line())?;
            }
        }

        // Rating ↔ energy (ADR-034): stdout gets the summary, stderr the conflicts.
        let (report, to_save) = energy.finish();
        for line in &report.would {
            writeln!(out, "[dry-run] {line}")?;
        }
        writeln!(out, "{}", report.summary(dry_run))?;
        if !report.conflicts.is_empty() {
            writeln!(err)?;
            writeln!(err, "Energy conflicts (kept MDMA):")?;
            for conflict in &report.conflicts {
                writeln!(err, "{}", conflict.line())?;
            }
        }
        bases = to_save;
    }

    Ok(bases)
}

/// `--enrich` against a library that keeps the facts it is sent and projects them back:
/// the summary must be exactly what was written, and an import repeated must write nothing.
#[cfg(test)]
mod enrich_tests {
    use super::*;
    use crate::enrich::{EnrichReport, Tally};
    use crate::grid::GridCase;
    use crate::precision::Precision;
    use library_ipc_client::{
        rekordbox_source, CueInfo, LibraryRequest, LibraryResponse, ProtocolError,
    };
    use library_ipc_client::{Bpm, FactSource};
    use mdma_client::test_support::{serve, track};
    use mdma_client::LibraryBackend;
    use music_facts::{BeatGrid, CueKind, GridMethod, MusicValue};
    use pretty_assertions::assert_eq;
    use rekordbox_roundtrip::Stars;
    use rekordbox_xml::xml::PositionMark;
    use rekordbox_xml::xml::TempoSet;
    use rstest::rstest;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use track_matcher::MatchConfidence;

    fn hash() -> ContentHash {
        ContentHash::new(format!("sha256:{}", "a".repeat(64)))
    }

    /// Projects what was written the way the library does: the last BPM, key, grid and
    /// energy, every distinct cue.
    fn project(facts: &[MusicValue]) -> TrackInfo {
        let mut t = track(hash().as_str());
        for fact in facts {
            match fact.clone() {
                MusicValue::Bpm(b) => t.bpm = Some(b),
                MusicValue::Key(k) => t.key = Some(k),
                MusicValue::BeatGrid(grid) => t.beat_grid = Some(grid),
                MusicValue::Energy(energy) => t.energy = Some(energy),
                MusicValue::MemoryCue {
                    position_ms,
                    kind,
                    label,
                    index,
                } => {
                    let cue = CueInfo {
                        position_ms,
                        kind,
                        label,
                        index,
                    };
                    if !t.memory_cues.contains(&cue) {
                        t.memory_cues.push(cue);
                    }
                }
                _ => {}
            }
        }
        t
    }

    /// The value of a fact the fake library was sent: rekordbox writes known values only.
    fn known(fact: library_ipc_client::OpenMusicValue) -> MusicValue {
        match fact {
            library_ipc_client::OpenMusicValue::Known(value) => value,
            other => panic!("rekordbox wrote a fact this build does not know: {other:?}"),
        }
    }

    type Stored = Arc<Mutex<HashMap<String, Vec<MusicValue>>>>;

    struct FakeLibrary {
        backend: LibraryBackend,
        /// Every write and retract the library was sent.
        writes: Arc<Mutex<Vec<LibraryRequest>>>,
        /// The facts the library holds now: a retract removes a fact equal to the
        /// value it names, as the real store does.
        stored: Stored,
    }

    impl FakeLibrary {
        fn new() -> Self {
            let stored: Stored = Arc::new(Mutex::new(HashMap::new()));
            let facts = stored.clone();
            let writes = Arc::new(Mutex::new(Vec::new()));
            let log = writes.clone();
            let address = nng_transport::unique_inproc("rekordbox-library");
            serve(&address, move |request| {
                let request: LibraryRequest = serde_json::from_slice(request).expect("a request");
                let mut facts = facts.lock().unwrap();
                let response = match request.clone() {
                    LibraryRequest::GetTrack { hash } => LibraryResponse::Track(Box::new(project(
                        facts.get(hash.as_str()).map_or(&[][..], Vec::as_slice),
                    ))),
                    LibraryRequest::WriteFact { hash, fact, .. } => {
                        let fact = known(fact);
                        log.lock().unwrap().push(request);
                        facts
                            .entry(hash.as_str().to_owned())
                            .or_default()
                            .push(fact);
                        LibraryResponse::FactWritten
                    }
                    LibraryRequest::RetractFact { hash, fact, .. } => {
                        let fact = known(fact);
                        log.lock().unwrap().push(request);
                        let stored = facts.entry(hash.as_str().to_owned()).or_default();
                        match stored.iter().position(|f| *f == fact) {
                            Some(at) => {
                                stored.remove(at);
                                LibraryResponse::FactRetracted
                            }
                            None => LibraryResponse::NothingToRetract,
                        }
                    }
                    other => LibraryResponse::Error(ProtocolError::Internal {
                        message: format!("unexpected {other:?}"),
                    }),
                };
                serde_json::to_vec(&response).expect("a response")
            });
            Self {
                backend: LibraryBackend::connect_direct(&address).expect("connect"),
                writes,
                stored,
            }
        }

        fn writes(&self) -> usize {
            self.writes.lock().unwrap().len()
        }

        /// The beat-grid facts the library holds for the test track.
        fn stored_grids(&self) -> Vec<MusicValue> {
            self.stored
                .lock()
                .unwrap()
                .get(hash().as_str())
                .map_or_else(Vec::new, |facts| {
                    facts
                        .iter()
                        .filter(|f| matches!(f, MusicValue::BeatGrid { .. }))
                        .cloned()
                        .collect()
                })
        }

        /// The XML input: its source and its precision.
        fn enrich(&self, tracks: &[RekordboxTrack], dry_run: bool) -> EnrichReport {
            self.enrich_from(tracks, dry_run, ImportInput::xml(env!("CARGO_PKG_VERSION")))
        }

        /// Every source the library was sent a write or retract as, in order.
        fn sources(&self) -> Vec<FactSource> {
            self.writes
                .lock()
                .unwrap()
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
            self.enrich_to(
                tracks,
                dry_run,
                input,
                &mut std::io::sink(),
                &mut std::io::sink(),
            )
        }

        /// What an XML import of `tracks` writes to `err`.
        fn err_of(&self, tracks: &[RekordboxTrack]) -> String {
            let mut err = Vec::new();
            self.enrich_to(
                tracks,
                false,
                ImportInput::xml(env!("CARGO_PKG_VERSION")),
                &mut std::io::sink(),
                &mut err,
            );
            String::from_utf8(err).expect("utf-8")
        }

        fn enrich_to(
            &self,
            tracks: &[RekordboxTrack],
            dry_run: bool,
            input: ImportInput,
            out: &mut dyn std::io::Write,
            err: &mut dyn std::io::Write,
        ) -> EnrichReport {
            let results: Vec<(&RekordboxTrack, track_matcher::MatchResult)> = tracks
                .iter()
                .map(|t| {
                    (
                        t,
                        track_matcher::MatchResult::Definitive(
                            hash(),
                            MatchConfidence::ArtistTitleDuration,
                        ),
                    )
                })
                .collect();
            let matched = report::matched(&results);
            let choices = report::grid_choices(&results);
            Enricher::new(&self.backend, input, dry_run, out, err).matched(&matched, &choices, None)
        }
    }

    fn rb(artist: &str, first_beat_ms: u32) -> RekordboxTrack {
        RekordboxTrack {
            name: "Sunrise".to_string(),
            artist: artist.to_string(),
            total_time: 300,
            average_bpm: Some(128.0),
            tonality: Some("8A".to_string()),
            tempo: TempoSet::single(rekordbox_roundtrip::tempo_from_grid(
                first_beat_ms,
                Bpm::from_f32(128.0).unwrap(),
                4,
            )),
            position_marks: vec![PositionMark {
                name: String::new(),
                mark_type: 0,
                start_seconds: 1.0,
                end_seconds: None,
                num: -1,
            }],
            ..RekordboxTrack::default()
        }
    }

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
            report,
            EnrichReport {
                bpm: tally(1, 0),
                key: tally(1, 0),
                beat_grid: tally(1, 0),
                memory_cues: tally(1, 0),
                grid_changes: vec![GridChange {
                    case: GridCase::New,
                    line: "Someone - Sunrise: no grid \u{2192} first beat 500 ms, 128.00 bpm, \
                           4/bar (no grid in MDMA)"
                        .to_string()
                }],
            }
        );
        assert_eq!(report.applied(), lib.writes());
    }

    /// A rekordbox grid at 0.000 replaces MDMA's 156 ms grid, and the report lists it.
    #[test]
    fn a_grid_at_zero_replaces_mdmas_and_the_report_lists_the_change() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 156)], false);
        let before = lib.writes();

        let report = lib.enrich(&[rb("Someone", 0)], false);
        assert_eq!(report.beat_grid, tally(1, 0));
        assert_eq!(lib.writes() - before, 2, "one retract, one write");
        assert_eq!(
            report.grid_changes,
            vec![GridChange {
                case: GridCase::NoEarlierImport,
                line: "Someone - Sunrise: first beat 156 ms, 128.00 bpm, 4/bar \u{2192} first \
                       beat 0 ms, 128.00 bpm, 4/bar (rekordbox is the source of truth)"
                    .to_string()
            }]
        );
        let summary = report.summary(false);
        assert!(
            summary.contains("    grid: Someone - Sunrise: first beat 156 ms"),
            "{summary}"
        );

        // The same XML again: equal grid, nothing written, nothing listed.
        let again = lib.enrich(&[rb("Someone", 0)], false);
        assert_eq!(again.beat_grid, tally(0, 1));
        assert!(again.grid_changes.is_empty());
    }

    #[test]
    fn a_key_that_does_not_parse_is_named_in_the_report() {
        let mut track = rb("Someone", 500);
        track.tonality = Some("H#m".to_string());
        let lib = FakeLibrary::new();
        let err = lib.err_of(&[track.clone()]);
        assert!(
            err.contains("Someone - Sunrise: key \"H#m\" not understood"),
            "{err}"
        );
        assert_eq!(lib.enrich(&[track], false).key.failed, 1);
    }

    #[test]
    fn a_dry_run_lists_the_grid_changes_too() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 156)], false);
        let report = lib.enrich(&[rb("Someone", 0)], true);
        assert_eq!(report.grid_changes.len(), 1);
    }

    #[test]
    fn importing_the_same_xml_again_writes_nothing_and_applies_nothing() {
        let lib = FakeLibrary::new();
        let tracks = [rb("Someone", 500)];
        lib.enrich(&tracks, false);
        let written = lib.writes();

        let again = lib.enrich(&tracks, false);
        assert_eq!(lib.writes(), written, "no fact is written twice");
        assert_eq!(again.applied(), 0);
        assert_eq!(
            again,
            EnrichReport {
                bpm: tally(0, 1),
                key: tally(0, 1),
                beat_grid: tally(0, 1),
                memory_cues: tally(0, 1),
                grid_changes: vec![],
            }
        );
    }

    /// `rb` with its one cue replaced by a memory cue named `name` at 32000 ms.
    fn rb_cue(name: &str) -> RekordboxTrack {
        let mut track = rb("Someone", 500);
        track.position_marks = vec![PositionMark {
            name: name.to_string(),
            mark_type: 0,
            start_seconds: 32.0,
            end_seconds: None,
            num: -1,
        }];
        track
    }

    /// Cue writes made by importing `second` after `first`.
    fn cue_writes_of_second(first: &str, second: &str) -> usize {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb_cue(first)], false);
        lib.enrich(&[rb_cue(second)], false).memory_cues.applied
    }

    #[test]
    fn an_unlabelled_cue_matches_a_labelled_one_at_the_same_position() {
        assert_eq!(cue_writes_of_second("Drop", ""), 0);
    }

    #[test]
    fn two_different_labels_at_one_position_are_still_a_write() {
        assert_eq!(cue_writes_of_second("Drop", "Break"), 1);
    }

    #[test]
    fn a_labelled_cue_over_an_unlabelled_one_is_a_write() {
        assert_eq!(cue_writes_of_second("", "Drop"), 1);
    }

    #[test]
    fn copies_of_one_track_write_each_fact_once() {
        let lib = FakeLibrary::new();
        let report = lib.enrich(&[rb("Someone", 500), rb("Someone", 500)], false);
        assert_eq!(report.applied(), lib.writes());
        assert_eq!(report.applied(), 4);
        assert_eq!(report.bpm, tally(1, 1));
    }

    #[test]
    fn a_changed_grid_retracts_the_old_one_and_counts_one_applied() {
        let lib = FakeLibrary::new();
        lib.enrich(&[rb("Someone", 500)], false);
        let before = lib.writes();
        let report = lib.enrich(&[rb("Someone", 750)], false);
        assert_eq!(report.beat_grid, tally(1, 0));
        assert_eq!(report.applied(), 1);
        assert_eq!(lib.writes() - before, 2, "one retract, one write");
    }

    #[test]
    fn copies_that_disagree_on_the_grid_are_kept_local_and_write_no_grid() {
        let lib = FakeLibrary::new();
        let report = lib.enrich(&[rb("Someone", 500), rb("Someone", 750)], false);
        assert_eq!(
            report.beat_grid,
            Tally {
                kept_local: 1,
                ..Tally::default()
            }
        );
        assert_eq!(report.applied(), lib.writes());
    }

    #[test]
    fn a_dry_run_writes_nothing_and_says_what_it_would_apply() {
        let lib = FakeLibrary::new();
        let report = lib.enrich(&[rb("Someone", 500)], true);
        assert_eq!(lib.writes(), 0);
        assert_eq!(report.applied(), 4);
        assert!(report.summary(true).contains("would apply 1"));
    }

    #[test]
    fn a_dry_run_counts_each_fact_of_duplicate_copies_once() {
        let lib = FakeLibrary::new();
        let report = lib.enrich(&[rb("Someone", 500), rb("Someone", 500)], true);
        assert_eq!(lib.writes(), 0);
        assert_eq!(report.applied(), 4, "what the real import would write");
        assert_eq!(report.bpm, tally(1, 1));
        assert_eq!(report.memory_cues, tally(1, 1));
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

    #[test]
    fn a_bpm_that_does_not_parse_warns_and_counts_as_failed_but_zero_is_none() {
        let lib = FakeLibrary::new();
        let mut broken = rb("Someone", 500);
        broken.average_bpm = Some(5000.0);
        let report = lib.enrich(&[broken], false);
        assert_eq!(report.bpm.failed, 1);
        assert_eq!(report.bpm.applied, 0);

        // rekordbox writes AverageBpm="0.00" for a track it has not analysed: no BPM.
        let mut unanalysed = rb("Someone", 500);
        unanalysed.average_bpm = Some(0.0);
        let report = FakeLibrary::new().enrich(&[unanalysed], false);
        assert_eq!(report.bpm, Tally::default());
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
            .writes
            .lock()
            .unwrap()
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
        assert_eq!(Precision::STICK, steps(1, 1));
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
        let before = lib.writes();

        // XML Inizio "1.234" is 1234 ms: the fact is current.
        let same = lib.enrich(&[rb("Someone", 1234)], false);
        assert_eq!(same.beat_grid, tally(0, 1));
        assert_eq!(lib.writes(), before);

        // "1.235" is beyond the XML's precision: written, listed old -> new.
        let other = lib.enrich(&[rb("Someone", 1235)], false);
        assert_eq!(other.beat_grid, tally(1, 0));
        assert_eq!(lib.writes() - before, 2, "one retract, one write");
        assert_eq!(
            other
                .grid_changes
                .iter()
                .map(GridChange::line)
                .collect::<Vec<_>>(),
            vec![
                "Someone - Sunrise: first beat 1234 ms, 128.00 bpm, 4/bar \u{2192} first beat \
                 1235 ms, 128.00 bpm, 4/bar (rekordbox is the source of truth)"
            ]
        );
    }

    fn grid_with(first_beat_ms: u32, method: Option<GridMethod>) -> MusicValue {
        MusicValue::BeatGrid(BeatGrid {
            first_beat_ms,
            bpm: Bpm::from_f32(128.0).unwrap(),
            beats_per_bar: 4,
            method,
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
        let before = lib.writes();

        let report = lib.enrich(&[rb("Someone", 1234)], false);
        assert_eq!(report.beat_grid, tally(0, 1));
        assert!(report.grid_changes.is_empty());
        assert_eq!(lib.writes(), before, "0 writes");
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
        let before = lib.writes();
        let coarse = input_at(steps(10, 1));

        // 1234 rounds to 1230 at 10 ms: the incoming 1230 is current, the finer fact stays.
        let agrees = lib.enrich_from(&[rb("Someone", 1230)], false, coarse.clone());
        assert_eq!(agrees.beat_grid, tally(0, 1));
        assert!(agrees.grid_changes.is_empty());
        assert_eq!(lib.writes(), before, "0 writes");

        // 1250 differs beyond the precision: written, old -> new.
        let differs = lib.enrich_from(&[rb("Someone", 1250)], false, coarse);
        assert_eq!(differs.beat_grid, tally(1, 0));
        assert_eq!(differs.grid_changes.len(), 1);
        assert!(
            differs.grid_changes[0]
                .line()
                .contains("first beat 1234 ms, 128.00 bpm, 4/bar \u{2192} first beat 1250 ms"),
            "{}",
            differs.grid_changes[0].line()
        );
    }

    #[test]
    fn a_cue_that_agrees_within_the_incoming_precision_writes_nothing() {
        let at = |start_seconds: f64| {
            let mut track = rb("Someone", 500);
            track.position_marks[0].start_seconds = start_seconds;
            track
        };
        let lib = FakeLibrary::new();
        lib.enrich(&[at(32.004)], false);
        let coarse = input_at(steps(10, 1));

        // 32004 rounds to 32000 at 10 ms.
        let agrees = lib.enrich_from(&[at(32.000)], false, coarse.clone());
        assert_eq!(agrees.memory_cues, tally(0, 1));
        let differs = lib.enrich_from(&[at(32.020)], false, coarse);
        assert_eq!(differs.memory_cues, tally(1, 0));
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
        let before = lib.writes();

        assert_eq!(
            lib.enrich_from(&[with_bpm(128.0)], false, coarse.clone())
                .bpm,
            tally(0, 1)
        );
        assert_eq!(lib.writes(), before, "0 writes");
        assert_eq!(
            lib.enrich_from(&[with_bpm(128.2)], false, coarse).bpm,
            tally(1, 0)
        );
    }

    #[test]
    fn the_playlist_line_counts_written_replaced_skipped_and_failed() {
        let playlists = PlaylistTally {
            written: 3,
            replaced: 1,
            skipped: 2,
            failed: 0,
        };
        assert_eq!(
            playlists.summary(false),
            "Playlists: written 3 (replaced 1), skipped 2, failed 0"
        );
        assert_eq!(
            playlists.summary(true),
            "Playlists (dry run): would write 3, skipped 2"
        );
    }

    #[test]
    fn the_summary_names_every_kind_and_outcome() {
        let report = EnrichReport {
            bpm: tally(3, 120),
            ..EnrichReport::default()
        };
        let summary = report.summary(false);
        assert!(
            summary.starts_with("Enrich (3 fact(s) written):"),
            "{summary}"
        );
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
        assert_eq!(who(&rb("", 0)), "Sunrise");
        assert_eq!(who(&rb("  ", 0)), "Sunrise");
        assert_eq!(who(&rb("Someone", 0)), "Someone - Sunrise");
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
            },
            options,
            &lib.backend,
            enrich,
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
        let before = lib.writes();

        let (out, err, exchange) = applied(&lib, options(false), Some(fresh_energy(false)));
        assert_eq!(
            (out.as_str(), err.as_str()),
            (EXPECTED_OUT_ENRICH, EXPECTED_ERR_ENRICH)
        );
        // The grid is retracted and written, and the energy written.
        assert_eq!(lib.writes() - before, 3);
        let exchange = exchange.expect("a real run gives the exchange to save");
        assert_eq!(exchange.base(&hash()), Stars::from_rating(204));
    }

    #[test]
    fn a_dry_run_names_the_playlist_and_the_energy_it_would_write() {
        let lib = FakeLibrary::new();
        let options = ImportOptions {
            playlist: Some(SanitizedPlaylistName::new("imported").unwrap()),
            all_playlists: true,
            ..options(true)
        };

        let (out, err, exchange) = applied(&lib, options, Some(fresh_energy(true)));
        assert_eq!(
            (out.as_str(), err.as_str()),
            (EXPECTED_OUT_DRY, EXPECTED_ERR_DRY)
        );
        assert_eq!(lib.writes(), 0, "a dry run writes nothing");
        assert_eq!(exchange, None, "a dry run saves no base");
    }

    #[test]
    fn an_import_without_enrich_writes_no_facts_and_gives_no_exchange() {
        let lib = FakeLibrary::new();
        let (out, _, exchange) = applied(&lib, options(false), None);
        assert!(!out.contains("Enrich"), "{out}");
        assert_eq!(lib.writes(), 0);
        assert_eq!(exchange, None);
    }

    // ── the stick input (ADR-057): a stick built in memory, the node's answers faked ─────

    use crate::stick::{resolve, stick_of, FileState, Skip};
    use cdj_media::anlz::{CueSpan, HotCueSlot};
    use cdj_media::encoding::{Bpm as StickBpm, Millis};
    use cdj_media::export::{Grid, NewTrack};
    use library_ipc_client::MatchTier;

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
    fn stick_and_states() -> (pioneer_import::StickCollection, HashMap<String, FileState>) {
        let stick = stick_of(
            ["Same", "Other", "Gone", "Bin", "Lost"]
                .map(stick_track)
                .to_vec(),
        );
        let states = HashMap::from([
            (
                path_of("Same"),
                FileState::Live {
                    tier: MatchTier::Content,
                    entity: hash(),
                },
            ),
            (path_of("Other"), FileState::New),
            (path_of("Gone"), FileState::Skipped(Skip::Deleted)),
            (path_of("Bin"), FileState::Skipped(Skip::Purged)),
            (path_of("Lost"), FileState::New),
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

    /// Import the stick of `stick_and_states()` with `--enrich`; what went to stdout and stderr.
    fn import_stick_into(lib: &FakeLibrary, dry_run: bool) -> (String, String) {
        let (stick, states) = stick_and_states();
        let resolution = resolve(&stick.tracks, &states, ladder);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        apply_resolved(
            &stick.playlists,
            &resolution,
            options(dry_run),
            true,
            env!("CARGO_PKG_VERSION"),
            &lib.backend,
            &mut out,
            &mut err,
        )
        .expect("the import");
        (
            String::from_utf8(out).expect("utf-8"),
            String::from_utf8(err).expect("utf-8"),
        )
    }

    /// The library tracks a fact was written to, by hash.
    fn written_to(lib: &FakeLibrary) -> std::collections::BTreeSet<String> {
        lib.writes
            .lock()
            .unwrap()
            .iter()
            .filter_map(|request| match request {
                LibraryRequest::WriteFact { hash, .. } => Some(hash.as_str().to_owned()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_stick_import_writes_to_the_matched_tracks_only_as_the_rekordbox_source() {
        let lib = FakeLibrary::new();
        let (out, err) = import_stick_into(&lib, false);

        // The same file and the other file get facts; the skipped and the unmatched get none.
        assert_eq!(
            written_to(&lib),
            [hash(), hash_b()]
                .iter()
                .map(|h| h.as_str().to_owned())
                .collect()
        );
        assert!(all_from(&lib, &rekordbox_source("any")));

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
    fn a_stick_import_carries_every_fact_of_the_stick() {
        let lib = FakeLibrary::new();
        import_stick_into(&lib, false);
        let facts: Vec<MusicValue> = lib
            .writes
            .lock()
            .unwrap()
            .iter()
            .filter_map(|request| match request {
                LibraryRequest::WriteFact { hash: h, fact, .. } if *h == hash() => {
                    Some(known(fact.clone()))
                }
                _ => None,
            })
            .collect();
        assert!(facts.contains(&MusicValue::Bpm(Bpm::from_f32(128.0).unwrap())));
        assert!(facts.contains(&MusicValue::BeatGrid(BeatGrid {
            first_beat_ms: 500,
            bpm: Bpm::from_f32(128.0).unwrap(),
            beats_per_bar: 4,
            method: Some(GridMethod::RekordboxStick),
        })));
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
    fn a_stick_dry_run_writes_nothing() {
        let lib = FakeLibrary::new();
        let (out, _) = import_stick_into(&lib, true);
        assert_eq!(lib.writes(), 0);
        assert!(out.contains("Enrich (dry run"), "{out}");
        // what it would do is what the real run does
        let real = FakeLibrary::new();
        import_stick_into(&real, false);
        // (energy has its own line, not the Enrich count: count the other writes)
        let not_energy = real
            .writes
            .lock()
            .unwrap()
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
    fn a_second_stick_import_writes_nothing() {
        let lib = FakeLibrary::new();
        import_stick_into(&lib, false);
        let written = lib.writes();
        let (out, _) = import_stick_into(&lib, false);
        assert_eq!(lib.writes(), written, "{out}");
        assert!(out.contains("Enrich (0 fact(s) written):"), "{out}");
        assert!(out.contains("Energy: applied 0, cleared 0, kept local 0 (conflict)"));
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
            let (out, err) = import_stick_into(&lib, false);
            assert!(out.contains("kept local 1 (conflict)"), "{out}");
            assert!(err.contains("Energy conflicts (kept MDMA):"), "{err}");
        }
    }

    /// A stick holds hot cues A to C only (ADR-057): importing it must not take away the cues
    /// D to H an XML import gave the track. The import never retracts a cue.
    #[test]
    fn a_stick_import_never_retracts_the_cues_it_cannot_express() {
        let hot = |num: i32, start_seconds: f64| PositionMark {
            name: String::new(),
            mark_type: 0,
            start_seconds,
            end_seconds: None,
            num,
        };
        let with_cues = |marks: Vec<PositionMark>| RekordboxTrack {
            position_marks: marks,
            ..rb("Someone", 500)
        };
        let lib = FakeLibrary::new();
        // The XML has hot cues A and D (`Num` 0 and 3).
        lib.enrich(&[with_cues(vec![hot(0, 1.0), hot(3, 2.0)])], false);
        let before = lib.writes();

        // The stick has A, and moved it.
        let report = lib.enrich_from(
            &[with_cues(vec![hot(0, 1.5)])],
            false,
            ImportInput::stick(env!("CARGO_PKG_VERSION")),
        );
        assert_eq!(report.memory_cues, tally(1, 0), "the moved cue is written");
        let requests = lib.writes.lock().unwrap();
        assert!(
            requests[before..].iter().all(|request| !matches!(
                request,
                LibraryRequest::RetractFact { fact, .. }
                    if matches!(fact, library_ipc_client::OpenMusicValue::Known(MusicValue::MemoryCue { .. }))
            )),
            "no cue is retracted: {requests:?}"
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
         128.00 bpm, 4/bar (rekordbox is the source of truth)\n",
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
        "[dry-run] Would create playlist 'Warm-up' (from 'Warm up') with 1 tracks\n",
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
        "Playlist entries dropped (track unmatched, ambiguous or not in the collection):\n",
        "  Warm up: 1 of 2 entries (1 unmatched, 0 ambiguous, 0 not in collection)\n",
    );
}
