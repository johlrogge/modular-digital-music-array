//! The one wording of a rekordbox import report: what the CLI prints, and what a host
//! that shows lines (the node's job status) sends, are these lines. The report itself
//! ([`ImportReport`]) is data; nothing else in this crate words it.
//!
//! [`render`] gives the lines for stdout and for stderr, each in the order the import
//! has always printed them.

use playlist_import::format_write_outcome;
use rekordbox_import_report::{
    BeatBaseShift, Buckets, Change, ChangeAction, ChangeWhy, EnergyConflict, EnergyTally, FactKind,
    FactTally, GridVerdict, GridView, ImportReport, MetadataField, MissingReason, PlaylistTally,
    Problem, Section, SkipKind, UnresolvedEntries, Warning, WarningKind,
};
use std::io::Write;

/// How a track found by its metadata, under a file the node does not have, is reported.
const DIFFERENT_FILE: &str = "matched by metadata (different file)";

/// The lines of a report, for the two streams.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Lines {
    pub out: Vec<String>,
    pub err: Vec<String>,
}

impl Lines {
    /// Write the lines, one per line, to `out` and `err`.
    pub fn print(&self, out: &mut impl Write, err: &mut impl Write) -> std::io::Result<()> {
        for line in &self.out {
            writeln!(out, "{line}")?;
        }
        for line in &self.err {
            writeln!(err, "{line}")?;
        }
        Ok(())
    }
}

/// The lines of `report`.
pub fn render(report: &ImportReport) -> Lines {
    let mut lines = Lines::default();
    for warning in &report.warnings {
        if let WarningKind::StickRead { text } = &warning.kind {
            lines.err.push(format!("warning: {text}"));
        }
    }
    if let Some(buckets) = &report.buckets {
        lines.out.extend(bucket_summary(buckets));
        lines.err.extend(bucket_detail(buckets));
    }
    matches(report, &mut lines);
    playlists(report, &mut lines);
    if let Some(facts) = &report.facts {
        enrichment(report, facts, &mut lines);
    }
    grid_rows(report, &mut lines);
    lines
}

// ── the stick ───────────────────────────────────────────────────────────────────────────

/// The lines for what the reader of a stick could not read, for a host that stops before
/// there is an import to put them in.
pub fn stick_warning_lines(collection: &pioneer_import::StickCollection) -> Vec<String> {
    collection
        .warnings
        .iter()
        .map(|warning| format!("warning: {warning}"))
        .collect()
}

fn skip_description(kind: SkipKind) -> &'static str {
    match kind {
        SkipKind::Deleted => "deleted on the node",
        SkipKind::Purged => "purged on the node",
    }
}

/// What the resolution decided, for stdout.
pub fn bucket_summary(buckets: &Buckets) -> Vec<String> {
    let mut lines = vec![format!("Stick: {} tracks", buckets.total)];
    for same in buckets.same_file.iter().filter(|s| s.count > 0) {
        lines.push(format!("  {} {}", same.count, same.tier));
    }
    if !buckets.different_file.is_empty() {
        lines.push(format!(
            "  {} {DIFFERENT_FILE}",
            buckets.different_file.len()
        ));
    }
    for kind in [SkipKind::Deleted, SkipKind::Purged] {
        let count = buckets.skipped.iter().filter(|s| s.why == kind).count();
        if count > 0 {
            lines.push(format!(
                "  {count} skipped ({}; not matched, not uploaded)",
                skip_description(kind)
            ));
        }
    }
    lines
}

/// The tracks that are skipped or matched to another file, one per line, and how many are
/// not in the library at all, for stderr.
pub fn bucket_detail(buckets: &Buckets) -> Vec<String> {
    let mut lines = Vec::new();
    if !buckets.different_file.is_empty() {
        lines.push(String::new());
        lines.push(format!("{}:", capitalised(DIFFERENT_FILE)));
        lines.extend(
            buckets
                .different_file
                .iter()
                .map(|t| format!("  {}", t.who)),
        );
    }
    for kind in [SkipKind::Deleted, SkipKind::Purged] {
        let skipped: Vec<_> = buckets.skipped.iter().filter(|s| s.why == kind).collect();
        if !skipped.is_empty() {
            lines.push(String::new());
            lines.push(format!("Skipped ({}):", skip_description(kind)));
            lines.extend(skipped.iter().map(|s| format!("  {}", s.track.who)));
        }
    }
    if buckets.not_in_library > 0 {
        lines.push(String::new());
        lines.push(format!(
            "{} tracks are not in the library; their audio is not imported yet",
            buckets.not_in_library
        ));
    }
    lines
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

// ── the match ───────────────────────────────────────────────────────────────────────────

fn matches(report: &ImportReport, lines: &mut Lines) {
    let m = &report.matches;
    lines.out.push(format!("Matched:   {:3} tracks", m.matched));
    lines.out.push(format!(
        "Ambiguous: {:3} tracks (need manual resolution)",
        m.ambiguous
    ));
    lines
        .out
        .push(format!("Unmatched: {:3} tracks", m.unmatched));
    lines.out.push(format!(
        "{} variable tempos, {} grid conflicts (no grid imported for those)",
        m.variable_tempos, m.grid_conflicts
    ));

    if let Some(tsv) = &report.tsv {
        lines.out.push(format!(
            "{} unmatched, {} ambiguous, {} weak, {} shared, \
             {} variable tempos, {} grid conflicts \u{2192} report written to {}",
            m.unmatched,
            m.ambiguous,
            m.weak,
            m.shared,
            m.variable_tempos,
            m.grid_conflicts,
            tsv.path
        ));
        if tsv.lookup_failures > 0 {
            lines.err.push(format!(
                "{} candidate lookup(s) failed; marked `<lookup failed: ..>` in the report",
                tsv.lookup_failures
            ));
        }
        return;
    }

    let unmatched: Vec<_> = report
        .problems
        .iter()
        .filter_map(|p| match p {
            Problem::Unmatched { track } => Some(track),
            _ => None,
        })
        .collect();
    if !unmatched.is_empty() {
        lines.err.push(String::new());
        lines.err.push("Unmatched tracks:".to_string());
        for track in unmatched {
            let file = std::path::Path::new(&track.location)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(&track.location);
            lines.err.push(format!("  {} ({file})", track.who));
        }
    }
    let ambiguous: Vec<_> = report
        .problems
        .iter()
        .filter_map(|p| match p {
            Problem::Ambiguous { track, candidates } => Some((track, candidates)),
            _ => None,
        })
        .collect();
    if !ambiguous.is_empty() {
        lines.err.push(String::new());
        lines
            .err
            .push("Ambiguous tracks (multiple candidates):".to_string());
        for (track, candidates) in ambiguous {
            lines.err.push(format!("  {}", track.who));
            for hash in candidates.iter().take(3) {
                lines
                    .err
                    .push(format!("    candidate: {}", hash.get(..16).unwrap_or(hash)));
            }
        }
    }
    if m.weak + m.shared > 0 {
        lines.err.push(String::new());
        lines.err.push(format!(
            "{} weak (duration differs) and {} shared (several tracks, one library track) \
             matches are not listed; use --report to see them",
            m.weak, m.shared
        ));
    }
    let conflicts: Vec<&str> = report
        .problems
        .iter()
        .filter_map(|p| match p {
            Problem::GridConflict { track } => Some(track.who.as_str()),
            _ => None,
        })
        .collect();
    if !conflicts.is_empty() {
        lines.err.push(String::new());
        lines
            .err
            .push("Grid conflicts (copies disagree; no grid imported):".to_string());
        for track in conflicts {
            lines.err.push(format!("  {track}"));
        }
    }
}

// ── playlists ───────────────────────────────────────────────────────────────────────────

/// Why a playlist entry does not resolve: the one wording, in a `# missing:` line and in the
/// report. `absent` says why an entry has no track at all in the input (`Origin::absent_reason`).
pub fn missing_reason(reason: &MissingReason, absent: &str) -> String {
    match reason {
        MissingReason::NotInLibrary => "not in library".to_string(),
        MissingReason::Ambiguous => "ambiguous".to_string(),
        MissingReason::Absent => absent.to_string(),
        MissingReason::Deleted => skip_description(SkipKind::Deleted).to_string(),
        MissingReason::Purged => skip_description(SkipKind::Purged).to_string(),
        MissingReason::Empty => "empty".to_string(),
        MissingReason::Unreadable => "unreadable".to_string(),
        MissingReason::Refused(kind) => format!("refused: {kind}"),
        MissingReason::ConversionFailed => "conversion failed".to_string(),
        MissingReason::HashMismatch => "hash mismatch".to_string(),
        MissingReason::Excluded => "excluded".to_string(),
        MissingReason::Unknown => "unknown".to_string(),
    }
}

/// What a change's action is called where a change is listed in short (a page of the plan):
/// `write`, `retract`, ... The dry run's own lines say more.
pub fn change_action(action: ChangeAction) -> &'static str {
    match action {
        ChangeAction::Write => "write",
        ChangeAction::Retract => "retract",
        ChangeAction::RetractIfImported => "retract if rekordbox wrote it",
        ChangeAction::KeptMdma => "MDMA's kept",
        ChangeAction::Conflict => "conflict: nothing written",
    }
}

/// Where a reason sorts in a summary: the order of [`MissingReason`].
fn reason_rank(reason: &MissingReason) -> usize {
    match reason {
        MissingReason::NotInLibrary => 0,
        MissingReason::Ambiguous => 1,
        MissingReason::Absent => 2,
        MissingReason::Deleted => 3,
        MissingReason::Purged => 4,
        MissingReason::Empty => 5,
        MissingReason::Unreadable => 6,
        MissingReason::Refused(_) => 7,
        MissingReason::ConversionFailed => 8,
        MissingReason::HashMismatch => 9,
        MissingReason::Excluded => 10,
        MissingReason::Unknown => 11,
    }
}

/// `4 of 12 entries (2 not in library, 1 ambiguous, 1 not in collection)`: how many entries of
/// a playlist are `# missing:` lines, by reason, in the order of [`MissingReason`].
pub fn unresolved_description(unresolved: &UnresolvedEntries) -> String {
    let mut counts: Vec<(usize, String, usize)> = Vec::new();
    for entry in &unresolved.missing {
        let wording = missing_reason(&entry.reason, "not in collection");
        match counts.iter_mut().find(|(_, seen, _)| *seen == wording) {
            Some((_, _, count)) => *count += 1,
            None => counts.push((reason_rank(&entry.reason), wording, 1)),
        }
    }
    counts.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    let by_reason: Vec<String> = counts
        .into_iter()
        .map(|(_, wording, count)| format!("{count} {wording}"))
        .collect();
    format!(
        "{} of {} entries ({})",
        unresolved.missing.len(),
        unresolved.total,
        by_reason.join(", ")
    )
}

/// The count line of the playlists of an import.
pub fn playlist_summary(tally: &PlaylistTally, dry_run: bool) -> String {
    if dry_run {
        format!(
            "Playlists (dry run): would write {}, skipped {}",
            tally.written, tally.skipped
        )
    } else {
        format!(
            "Playlists: written {} (replaced {}), skipped {}, failed {}",
            tally.written, tally.replaced, tally.skipped, tally.failed
        )
    }
}

fn playlists(report: &ImportReport, lines: &mut Lines) {
    let p = &report.playlists;
    if !p.unresolved.is_empty() {
        let tense = if report.dry_run {
            "would be written"
        } else {
            "written"
        };
        lines.err.push(String::new());
        lines.err.push(format!(
            "Playlist entries not resolved ({tense} as '# missing:' lines):"
        ));
        for unresolved in &p.unresolved {
            lines.err.push(format!(
                "  {}: {}",
                unresolved.playlist,
                unresolved_description(unresolved)
            ));
        }
    }
    for collision in &p.collisions {
        lines.err.push(format!(
            "Playlists {} all become '{}'; each replaces the one before",
            collision
                .playlists
                .iter()
                .map(|p| format!("'{p}'"))
                .collect::<Vec<_>>()
                .join(", "),
            collision.name
        ));
    }
    for warning in &report.warnings {
        if let WarningKind::PlaylistNameChanged { note } = &warning.kind {
            lines.err.push(note.clone());
        }
    }
    for skipped in &p.skipped {
        lines.err.push(format!(
            "Skipping playlist '{}': {}",
            skipped.playlist, skipped.reason
        ));
    }
    for warning in &report.warnings {
        if let WarningKind::PlaylistWriteFailed { playlist, error } = &warning.kind {
            lines
                .err
                .push(format!("Failed to write playlist '{playlist}': {error}"));
        }
    }

    for change in &p.changes {
        lines.out.push(match (report.dry_run, &change.from) {
            (true, None) => format!(
                "[dry-run] Would create playlist '{}' with {} tracks",
                change.name, change.tracks
            ),
            (true, Some(from)) => format!(
                "[dry-run] Would create playlist '{}' (from '{from}') with {} tracks",
                change.name, change.tracks
            ),
            (false, _) => {
                format_write_outcome(&change.name, change.tracks, change.replaces != Some(true))
            }
        });
        if change.missing > 0 {
            lines.out.push(format!(
                "  {} missing (written as '# missing:' lines in '{}')",
                change.missing, change.name
            ));
        }
    }
    if let Some(tally) = &p.tally {
        lines.out.push(playlist_summary(tally, report.dry_run));
    }
}

// ── the facts ───────────────────────────────────────────────────────────────────────────

/// The name of a section in a failure line.
fn section_name(section: Section) -> &'static str {
    match section {
        Section::Bpm => "BPM",
        Section::Key => "key",
        Section::BeatGrid => "beat grid",
        Section::Cue => "memory cues",
        Section::Energy => "energy",
        Section::Metadata => "metadata",
    }
}

/// The line of a metadata field the import changes, `Artist - Title: Artist: "old" -> "new"`,
/// or leaves alone because the copies disagree. None for any other change.
pub fn metadata_line(change: &Change) -> Option<String> {
    let Change::Value {
        track,
        kind: FactKind::Metadata(field),
        action,
        old,
        new,
        why,
        ..
    } = change
    else {
        return None;
    };
    let quoted = |text: &Option<String>| match text.as_deref() {
        None => "(none)".to_string(),
        Some(text) => (*field == MetadataField::MyTags)
            .then(|| my_tags_words(text))
            .flatten()
            .unwrap_or_else(|| format!("\"{text}\"")),
    };
    let who = &track.who;
    let name = field.name();
    if *action == ChangeAction::Conflict {
        let copies = match why {
            Some(ChangeWhy::CopiesDisagree { copies }) => *copies,
            _ => 0,
        };
        return Some(format!(
            "{who}: {name}: {copies} rekordbox tracks disagree; MDMA keeps {}",
            quoted(old)
        ));
    }
    Some(format!(
        "{who}: {name}: {} \u{2192} {}",
        quoted(old),
        quoted(new)
    ))
}

/// The My Tags of a `rekordbox.my_tags` text (a JSON list of `{"category", "name"}`) as
/// `"Genre: Techno", "Mood: Dark"`; none when the text is not such a list.
fn my_tags_words(text: &str) -> Option<String> {
    let list: Vec<serde_json::Value> = serde_json::from_str(text).ok()?;
    let tags = list
        .iter()
        .map(|tag| {
            let category = tag.get("category")?.as_str()?;
            let name = tag.get("name")?.as_str()?;
            Some(format!("\"{category}: {name}\""))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(tags.join(", "))
}

fn describe_tally(label: &str, tally: &FactTally, dry_run: bool) -> String {
    let apply = if dry_run { "would apply" } else { "applied" };
    let unknown = if tally.unknown_source > 0 {
        format!(", unknown source {}", tally.unknown_source)
    } else {
        String::new()
    };
    format!(
        "  {label:<12} {apply} {}, unchanged {}, kept local {} (conflict), kept MDMA edit {}, \
         failed {}{unknown}",
        tally.applied, tally.unchanged, tally.kept_local, tally.kept_mdma_edit, tally.failed
    )
}

/// The one line of the energy tally.
pub fn energy_summary(tally: &EnergyTally, dry_run: bool) -> String {
    let (apply, clear) = if dry_run {
        ("would apply", "would clear")
    } else {
        ("applied", "cleared")
    };
    format!(
        "Energy: {apply} {}, {clear} {}, kept local {} (conflict), unchanged {}, failed {}",
        tally.applied, tally.cleared, tally.kept_local, tally.unchanged, tally.failed
    )
}

/// A conflict line: `  Artist - Title: kept MDMA 7 (4★), rekordbox has 2★`
pub fn energy_conflict_line(conflict: &EnergyConflict) -> String {
    match conflict.ours {
        Some(ours) => format!(
            "  {}: kept MDMA {} ({}), rekordbox has {}",
            conflict.track.who, ours, conflict.ours_stars, conflict.theirs
        ),
        None => format!(
            "  {}: rekordbox copies disagree ({} and {}); energy left alone",
            conflict.track.who, conflict.ours_stars, conflict.theirs
        ),
    }
}

/// The change line of a grid the import changes, keeps or retracts:
/// `Artist - Title: old -> new (why)`.
pub fn grid_line(change: &Change) -> Option<String> {
    let Change::Grid {
        track,
        action,
        old,
        new,
        why,
        ..
    } = change
    else {
        return None;
    };
    let who = &track.who;
    let old = old.as_deref().unwrap_or("no grid");
    let new = new.as_deref().unwrap_or("no grid");
    if *action == ChangeAction::RetractIfImported {
        return Some(format!(
            "{who}: {old} \u{2192} {new} (variable tempo; retracted only if a rekordbox \
             import wrote it)"
        ));
    }
    Some(match why {
        ChangeWhy::NoGrid => format!("{who}: {old} \u{2192} {new} (no grid in MDMA)"),
        ChangeWhy::EditedInRekordbox => {
            format!("{who}: {old} \u{2192} {new} (edited in rekordbox)")
        }
        ChangeWhy::SourceOfTruth => {
            format!("{who}: {old} \u{2192} {new} (rekordbox is the source of truth)")
        }
        ChangeWhy::EditedInBoth => format!(
            "conflict: {who}: edited in both since the last import; rekordbox has {new}, \
             MDMA has {old}; rekordbox's is taken, MDMA's edit is replaced (it stays in the \
             fact log)"
        ),
        ChangeWhy::EditedInMdma => format!(
            "{who}: edited in MDMA after the last import; will be exported to rekordbox \
             (MDMA has {old}, rekordbox has {new})"
        ),
        ChangeWhy::VariableTempo => format!(
            "{who}: {old} \u{2192} {new} (variable tempo: the grid was only the first anchor)"
        ),
        ChangeWhy::PrecisionUpgrade => format!(
            "{who}: {old} \u{2192} {new} (precision upgrade: the stick's exact grid replaces \
             the one stored in hundredths)"
        ),
        ChangeWhy::BarOne => format!(
            "{who}: {old} \u{2192} {new} (bar 1 re-read: the bar rekordbox's first beat is in; \
             the phrases move, the beats and cues stay)"
        ),
        ChangeWhy::CopiesDisagree { copies } => {
            format!("{who}: {copies} rekordbox tracks have different grids; MDMA's stays")
        }
    })
}

// ── the grids-only re-read (ADR-069 §7) ─────────────────────────────────────────────────

/// The case of a row, as the report file names it.
pub fn grid_case_name(verdict: GridVerdict) -> &'static str {
    match verdict {
        GridVerdict::FinerPrecision => "FinerPrecision",
        GridVerdict::New => "New",
        GridVerdict::Unchanged => "Unchanged",
        GridVerdict::NowVariable => "NowVariable",
        GridVerdict::NotIdentified => "NotIdentified",
        GridVerdict::NoGridOnStick => "NoGridOnStick",
        GridVerdict::Unread => "Unread",
        GridVerdict::Differs => "Differs",
        GridVerdict::Conflict => "Conflict",
        GridVerdict::BarOne => "BarOne",
    }
}

/// The case of a row in a sentence (`precision upgrade`).
fn grid_case_words(verdict: GridVerdict) -> &'static str {
    match verdict {
        GridVerdict::FinerPrecision => "precision upgrade",
        GridVerdict::New => "new grid",
        GridVerdict::Unchanged => "unchanged",
        GridVerdict::NowVariable => "variable tempo, left as it is",
        GridVerdict::NotIdentified => "not identified",
        GridVerdict::NoGridOnStick => "no grid on the stick",
        GridVerdict::Unread => "library unreadable, FAILED",
        GridVerdict::Differs => "differs, left as it is",
        GridVerdict::Conflict => "copies disagree, left as it is",
        GridVerdict::BarOne => "with bar 1 re-read",
    }
}

/// `81.2166 bpm, first downbeat 520 ms, exact`
pub(crate) fn grid_view_words(view: &GridView) -> String {
    format!(
        "{} bpm, first downbeat {} ms, {}",
        view.bpm,
        view.first_downbeat_ms,
        if view.fine { "exact" } else { "hundredths" }
    )
}

/// The count line of the grids-only re-read: how many tracks are in each case, and (a dry run)
/// that what is written would be.
fn grid_rows(report: &ImportReport, lines: &mut Lines) {
    if report.grid_rows.is_empty() {
        return;
    }
    let mut counts: Vec<(GridVerdict, usize)> = Vec::new();
    for row in &report.grid_rows {
        match counts
            .iter_mut()
            .find(|(verdict, _)| *verdict == row.verdict)
        {
            Some((_, n)) => *n += 1,
            None => counts.push((row.verdict, 1)),
        }
    }
    let cases: Vec<String> = counts
        .iter()
        .map(|(verdict, n)| format!("{n} {}", grid_case_words(*verdict)))
        .collect();
    // What was written is what the facts say was (a grid that failed to be written is no
    // upgrade); a report without tallies counts the cases that write.
    let written: usize = report.facts.map_or_else(
        || {
            counts
                .iter()
                .filter(|(verdict, _)| verdict.writes())
                .map(|(_, n)| n)
                .sum()
        },
        |facts| facts.beat_grid.applied,
    );
    let user = report.grid_rows.iter().filter(|row| row.user_grid).count();
    let mut line = format!(
        "Grids: {} tracks ({}); {written} {}",
        report.grid_rows.len(),
        cases.join(", "),
        if report.dry_run {
            "would be written"
        } else {
            "written"
        }
    );
    if user > 0 {
        line.push_str(&format!("; {user} with a grid of the user's, left alone"));
    }
    if let Some(late) = bar_one_late(report.facts.as_ref()) {
        line.push_str(&format!("; {late}"));
    }
    let noted = report
        .grid_rows
        .iter()
        .filter(|row| row.note.is_some())
        .count();
    if noted > 0 {
        line.push_str(&format!(
            "; {noted} with a note (copies merged, or a tempo far from the stated one: see the report file)"
        ));
    }
    lines.out.push(line);
    beat_base_total(report, lines);
}

/// `+4 (1 bar)`, `-3`, `0`: a beat base shift in beats, and in bars when it is whole bars.
pub(crate) fn beat_base_shift_words(shift: &BeatBaseShift) -> String {
    let bar = i64::from(shift.beats_per_bar);
    let beats = shift.beats;
    let sign = if beats > 0 { "+" } else { "" };
    if beats == 0 || bar == 0 || beats % bar != 0 {
        return format!("{sign}{beats}");
    }
    let bars = beats / bar;
    let unit = if bars.abs() == 1 { "bar" } else { "bars" };
    format!("{sign}{beats} ({bars} {unit})")
}

/// The total of the beat base shifts (#250, bar phase (a)). Of the tracks the import counts as
/// the same grid, how many number their beats differently; of those, the upgrades
/// (`FinerPrecision`) are written, and how many of them have user cues on beats, which move with
/// the write. A shifting `Unchanged` track writes nothing: it has a line of its own. Said
/// whenever a track was compared, so a zero is seen to be measured. A user-cue count the library
/// did not give is said to be unknown, never counted as none.
fn beat_base_total(report: &ImportReport, lines: &mut Lines) {
    let compared = report
        .grid_rows
        .iter()
        .filter(|row| row.beat_base_shift.is_some())
        .count();
    if compared == 0 {
        return;
    }
    let shifting: Vec<_> = report
        .grid_rows
        .iter()
        .filter(|row| row.beat_base_shift.is_some_and(|shift| shift.beats != 0))
        .collect();
    let mut line = format!(
        "Beat base: {} of {compared} tracks the import counts as the same grid number their beats differently",
        shifting.len()
    );
    let written: Vec<_> = shifting.iter().filter(|row| row.verdict.writes()).collect();
    if !written.is_empty() {
        line.push_str(&format!(
            "; {} {}",
            written.len(),
            if report.dry_run {
                "would be written"
            } else {
                "written"
            }
        ));
        let unknown = written
            .iter()
            .filter(|row| row.user_cues_on_beat.is_none())
            .count();
        let with_cues = written
            .iter()
            .filter(|row| row.user_cues_on_beat.is_some_and(|n| n > 0))
            .count();
        if with_cues > 0 {
            line.push_str(&format!(
                "; {with_cues} {} user cues on beats that {} with the write",
                if with_cues == 1 { "has" } else { "have" },
                if report.dry_run {
                    "would move"
                } else {
                    "moved"
                }
            ));
        }
        if unknown > 0 {
            line.push_str(&format!(
                "; user cues on beats could not be counted for {unknown} (the library predates the count)"
            ));
        }
    }
    lines.out.push(line);
    let unchanged = shifting
        .iter()
        .filter(|row| row.verdict == GridVerdict::Unchanged)
        .count();
    if unchanged > 0 {
        lines.out.push(format!(
            "Beat base: {unchanged} unchanged {} numbered differently from the stick, not written",
            if unchanged == 1 { "track" } else { "tracks" }
        ));
    }
}

/// The `grid:` line of a change the summary lists: a grid written, retracted or kept.
fn listed_grid_line(change: &Change) -> Option<String> {
    match change {
        Change::Grid { action, .. } if *action != ChangeAction::Conflict => grid_line(change),
        _ => None,
    }
}

/// `[dry-run] Would write BPM 128 for Artist - Title`: what a dry run says of a change.
fn dry_run_line(change: &Change) -> String {
    match change {
        Change::Grid {
            track,
            action,
            old,
            new,
            via,
            why,
            ..
        } => {
            let who = &track.who;
            let new = new.as_deref().unwrap_or_default();
            let old = old.as_deref().unwrap_or_default();
            match action {
                ChangeAction::Write => match via {
                    Some(via) => {
                        format!("[dry-run] Would write beat grid {new} ({via}) for {who}")
                    }
                    None => format!("[dry-run] Would write beat grid {new} for {who}"),
                },
                ChangeAction::Retract => format!(
                    "[dry-run] Would retract beat grid {old} for {who}: variable tempo, the \
                     grid is only the first anchor"
                ),
                ChangeAction::RetractIfImported => format!(
                    "[dry-run] Would retract beat grid {old} for {who} only if a rekordbox \
                     import wrote it: variable tempo, the grid is only the first anchor"
                ),
                ChangeAction::KeptMdma => format!(
                    "[dry-run] Would keep MDMA's grid: {}",
                    grid_line(change).unwrap_or_default()
                ),
                ChangeAction::Conflict => {
                    let copies = match why {
                        ChangeWhy::CopiesDisagree { copies } => *copies,
                        _ => 0,
                    };
                    format!(
                        "[dry-run] Would write no BeatGrid for {who}: {copies} rekordbox \
                         tracks have different grids"
                    )
                }
            }
        }
        Change::Value {
            track,
            kind,
            action,
            old,
            new,
            ..
        } => {
            let who = &track.who;
            let new = new.as_deref().unwrap_or_default();
            match (kind, action) {
                (FactKind::Cue, ChangeAction::KeptMdma) => {
                    format!("[dry-run] Would keep MDMA's cues for {who} (adopted)")
                }
                (FactKind::Cue, ChangeAction::Retract | ChangeAction::RetractIfImported) => {
                    let old = old.as_deref().unwrap_or_default();
                    format!(
                        "[dry-run] Would retract {old} for {who}: rekordbox no longer states it"
                    )
                }
                (FactKind::Energy, ChangeAction::Retract | ChangeAction::RetractIfImported) => {
                    format!("[dry-run] Would clear energy for {who}")
                }
                (FactKind::Energy, _) => format!("[dry-run] Would apply energy {new} for {who}"),
                (FactKind::Bpm, _) => format!("[dry-run] Would write BPM {new} for {who}"),
                (FactKind::Key, _) => format!("[dry-run] Would write Key {new} for {who}"),
                (FactKind::Cue | FactKind::BeatGrid, _) => {
                    format!("[dry-run] Would write {new} for {who}")
                }
                (FactKind::Metadata(_), ChangeAction::Conflict) => format!(
                    "[dry-run] Would write nothing: {}",
                    metadata_line(change).unwrap_or_default()
                ),
                (FactKind::Metadata(field), _) => {
                    format!("[dry-run] Would write {} \"{new}\" for {who}", field.name())
                }
            }
        }
    }
}

fn warning_line(warning: &Warning) -> Option<String> {
    let who = warning.track.as_ref().map_or("", |t| t.who.as_str());
    Some(match &warning.kind {
        // Said first, before anything else: that is when the stick was read.
        WarningKind::StickRead { .. } => return None,
        WarningKind::FactWriteFailed { fact, error } => {
            format!("Failed to write {} for {who}: {error}", fact.name())
        }
        // The superseded value could not be retracted, so the write was not made.
        WarningKind::FactRetractFailed {
            fact,
            error,
            before_write: true,
        } => format!("Failed to write {} for {who}: {error}", fact.name()),
        WarningKind::FactRetractFailed {
            fact,
            error,
            before_write: false,
        } => format!("Failed to retract {} for {who}: {error}", fact.name()),
        WarningKind::BpmUnusable { bpm, error } => {
            format!("warning: unusable AverageBpm {bpm} for {who} ({error}); no BPM written")
        }
        WarningKind::KeyNotUnderstood { key } => format!("{who}: key \"{key}\" not understood"),
        WarningKind::EnergyReadFailed { error } => {
            format!("Failed to read {who} from the library: {error}; its energy was not merged")
        }
        WarningKind::EnergyWriteFailed { error } => {
            format!("Failed to write the energy of {who}: {error}")
        }
        WarningKind::FactReadFailed { section, error } => format!(
            "Failed to read {who} from the library: {error}; its {} {} left alone",
            section_name(*section),
            if *section == Section::Cue {
                "were"
            } else {
                "was"
            }
        ),
        // Said with the playlists.
        WarningKind::PlaylistNameChanged { .. } | WarningKind::PlaylistWriteFailed { .. } => {
            return None
        }
    })
}

/// `    of which 3 with bar 1 re-read`: how many of the grids written only move beat 1 to the
/// bar rekordbox's first beat is in (#250). None when no grid does (the grid lines say why
/// each is).
fn bar_one_count(report: &ImportReport) -> Option<String> {
    let count = report
        .changes
        .iter()
        .filter(|change| {
            matches!(
                change,
                Change::Grid {
                    action: ChangeAction::Write,
                    why: ChangeWhy::BarOne,
                    ..
                }
            )
        })
        .count();
    (count > 0).then(|| format!("    of which {count} with bar 1 re-read"))
}

/// `3 with bar 1 left late (beat base differs)`: the grids whose bar 1 is not rekordbox's and
/// is left so, because a re-read would renumber their beats and move the cues on them (#250,
/// #304). None when there are none. The one wording of the import's line and the re-read's.
fn bar_one_late(facts: Option<&rekordbox_import_report::FactTallies>) -> Option<String> {
    let late = facts.map_or(0, |facts| facts.beat_grid.bar_one_late);
    (late > 0).then(|| format!("{late} with bar 1 left late (beat base differs)"))
}

/// `3 tracks kept MDMA cues (adopted)`: the tracks whose cues the user adopted, which the import
/// left alone (#250 C4), counted from the changes, each library track once. None when there are
/// none.
fn kept_adopted(report: &ImportReport) -> Option<String> {
    let mut entities: Vec<&str> = report
        .changes
        .iter()
        .filter(|change| change.keeps_adopted_cues())
        .map(Change::entity)
        .collect();
    entities.sort_unstable();
    entities.dedup();
    let tracks = entities.len();
    let noun = if tracks == 1 { "track" } else { "tracks" };
    let kept = if report.dry_run { "would keep" } else { "kept" };
    (tracks > 0).then(|| format!("{tracks} {noun} {kept} MDMA cues (adopted)"))
}

fn enrichment(
    report: &ImportReport,
    facts: &rekordbox_import_report::FactTallies,
    lines: &mut Lines,
) {
    let dry_run = report.dry_run;
    if dry_run {
        lines.out.extend(
            report
                .changes
                .iter()
                .filter(|c| c.kind() != FactKind::Energy)
                .map(dry_run_line),
        );
        lines.out.push(format!(
            "Enrich (dry run, nothing written; {} fact(s) would be written):",
            facts.applied()
        ));
    } else {
        lines
            .out
            .push(format!("Enrich ({} fact(s) written):", facts.applied()));
    }
    lines.out.push(describe_tally("BPM", &facts.bpm, dry_run));
    lines.out.push(describe_tally("Key", &facts.key, dry_run));
    lines
        .out
        .push(describe_tally("Beat grid", &facts.beat_grid, dry_run));
    lines.out.extend(bar_one_count(report));
    lines
        .out
        .extend(bar_one_late(Some(facts)).map(|late| format!("    {late}")));
    lines.out.extend(
        report
            .changes
            .iter()
            .filter_map(listed_grid_line)
            .map(|line| format!("    grid: {line}")),
    );
    lines
        .out
        .push(describe_tally("Memory cues", &facts.cues, dry_run));
    lines
        .out
        .extend(kept_adopted(report).map(|kept| format!("    {kept}")));
    // Only an import that applied the metadata kind says anything of it.
    if facts.metadata != FactTally::default() {
        lines
            .out
            .push(describe_tally("Metadata", &facts.metadata, dry_run));
        lines.out.extend(
            report
                .changes
                .iter()
                .filter_map(metadata_line)
                .map(|line| format!("    metadata: {line}")),
        );
    }

    // Rating and energy (ADR-034): stdout gets the summary, stderr the conflicts.
    if dry_run {
        lines.out.extend(
            report
                .changes
                .iter()
                .filter(|c| c.kind() == FactKind::Energy)
                .map(dry_run_line),
        );
    }
    lines.out.push(energy_summary(&facts.energy, dry_run));

    lines
        .err
        .extend(report.warnings.iter().filter_map(warning_line));
    let taken: Vec<String> = report
        .changes
        .iter()
        .filter(|c| {
            matches!(
                c,
                Change::Grid {
                    action: ChangeAction::Write,
                    why: ChangeWhy::EditedInBoth,
                    ..
                }
            )
        })
        .filter_map(grid_line)
        .collect();
    if !taken.is_empty() {
        lines.err.push(String::new());
        lines
            .err
            .push("Grid conflicts (rekordbox taken):".to_string());
        lines.err.extend(taken);
    }
    if !report.energy_conflicts.is_empty() {
        lines.err.push(String::new());
        lines.err.push("Energy conflicts (kept MDMA):".to_string());
        lines
            .err
            .extend(report.energy_conflicts.iter().map(energy_conflict_line));
    }
}

/// The status line of a retry of the stick import's job: `T1: retrying (attempt 2: connection
/// reset)`. `subject` is the track's name or the playlist's.
pub fn retrying(subject: &str, attempt: u32, cause: &crate::job::RetryCause) -> String {
    use crate::job::RetryCause;
    let cause = match cause {
        RetryCause::Io(error) => error.clone(),
        RetryCause::HashMismatch { read, of } => {
            format!("hash mismatch, read {read} of {of}")
        }
        RetryCause::Conversion(error) => format!("converting: {error}"),
        RetryCause::NoSpace => "the node is out of space".to_string(),
    };
    format!("{subject}: retrying (attempt {attempt}: {cause})")
}

// ── the job ─────────────────────────────────────────────────────────────────────────────

/// The subject of a job's status line: a track by its name, a playlist as such.
fn subject_name(subject: &crate::job::Subject) -> String {
    match subject {
        crate::job::Subject::Track(track) => track.who.clone(),
        crate::job::Subject::Playlist(name) => format!("playlist {name}"),
    }
}

/// How far the job is, one line: `12/40 tracks: 2 identifying, 1 sending, 3 converting,
/// 10 applied, 1 broken, 2 left out; audio 12 MB of 45 MB`. A stage with nothing in it is
/// not named; the audio only once some is to be sent.
pub fn job_counts(counts: &crate::job::Counts, bytes_per_sec: Option<u64>) -> String {
    let left_out = counts.left_out;
    let left_out = left_out.deleted
        + left_out.purged
        + left_out.ambiguous
        + left_out.audio_off
        + left_out.not_identified;
    let settled = counts.applied + counts.broken + left_out;
    let stages: Vec<String> = [
        (counts.identifying, "identifying"),
        (counts.sending, "sending"),
        (counts.converting, "converting"),
        (counts.applied, "applied"),
        (counts.broken, "broken"),
        (left_out, "left out"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, stage)| format!("{n} {stage}"))
    .collect();
    let mut line = format!("{settled}/{} tracks", counts.total);
    if !stages.is_empty() {
        line.push_str(": ");
        line.push_str(&stages.join(", "));
    }
    if counts.bytes_total > 0 {
        line.push_str(&format!(
            "; audio {} of {}",
            storage_primitives::ByteSize::new(counts.bytes_sent),
            storage_primitives::ByteSize::new(counts.bytes_total)
        ));
    }
    let unread: Vec<String> = [
        (counts.probable, "probably in the library, not read"),
        (counts.from_cache, "known from the hash cache"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{n} {what}"))
    .collect();
    if !unread.is_empty() {
        line.push_str("; ");
        line.push_str(&unread.join(", "));
    }
    match job_reading(counts, bytes_per_sec) {
        Some(reading) => format!("{reading}; {line}"),
        None => line,
    }
}

/// How far the reading of the files only a read can tell is, once there are any: "Checking 12
/// of 75 · 6.1 MB/s · 3 kept, 8 already in the library" while it reads (the speed when the host
/// measures it), "Checked 75 of 75 · …" after.
fn job_reading(counts: &crate::job::Counts, bytes_per_sec: Option<u64>) -> Option<String> {
    if counts.to_read == 0 {
        return None;
    }
    let reading = counts.read < counts.to_read;
    let mut line = if reading {
        format!("Checking {} of {}", counts.read + 1, counts.to_read)
    } else {
        format!("Checked {} of {}", counts.read, counts.to_read)
    };
    if let Some(rate) = bytes_per_sec.filter(|rate| reading && *rate > 0) {
        line.push_str(&format!(" · {:.1} MB/s", rate as f64 / 1e6));
    }
    if counts.kept + counts.discarded > 0 {
        line.push_str(&format!(
            " · {} kept, {} already in the library",
            counts.kept, counts.discarded
        ));
    }
    Some(line)
}

/// The line that stays for an event of the job; none for [`crate::job::Event::Counts`], which
/// a host shows as its live line ([`job_counts`]). `origin` words a file it has no track for.
pub fn job_event(event: &crate::job::Event, origin: &crate::Origin) -> Option<String> {
    use crate::job::Event;
    Some(match event {
        Event::Counts(_) => return None,
        Event::Retrying {
            subject,
            attempt,
            cause,
        } => retrying(&subject_name(subject), *attempt, cause),
        Event::Broken { track, reason } => format!(
            "{}: broken ({})",
            track.who,
            missing_reason(reason, origin.absent_reason())
        ),
        Event::AllSent => {
            "All audio is sent: the stick may be removed; conversions and facts go on".to_string()
        }
        Event::PlaylistWritten { name, missing: 0 } => format!("Playlist {name} written"),
        Event::PlaylistWritten { name, missing } => {
            format!("Playlist {name} written ({missing} missing)")
        }
        Event::PlaylistFailed { name, error } => format!("Playlist {name} not written: {error}"),
    })
}

/// The job's own lines after its report: how the tracks settled and the audio that was sent
/// (`out`), the tracks that broke with their reason and, for a cancelled run, what running it
/// again does (`err`). `origin` words a file it has no track for.
pub fn job_summary(summary: &crate::job::Summary, origin: &crate::Origin) -> Lines {
    let counts = &summary.counts;
    let left_out = counts.left_out;
    let mut settled = vec![
        format!("{} applied", counts.applied),
        format!("{} broken", counts.broken),
    ];
    for (n, what) in [
        (left_out.ambiguous, "ambiguous"),
        (left_out.deleted, "deleted on the node"),
        (left_out.purged, "purged on the node"),
        (left_out.audio_off, "not brought in (audio off)"),
        (left_out.not_identified, "not identified"),
    ] {
        if n > 0 {
            settled.push(format!("{n} {what}"));
        }
    }
    let mut lines = Lines::default();
    // the excluded tracks are not of the total: the job never visited them
    let excluded = match counts.excluded {
        0 => String::new(),
        n => format!("; {n} excluded"),
    };
    lines.out.push(format!(
        "Tracks: {} of {} ({}){excluded}",
        counts.applied,
        counts.total,
        settled.join(", ")
    ));
    if counts.bytes_total > 0 {
        lines.out.push(format!(
            "Audio: {} of {} sent",
            storage_primitives::ByteSize::new(counts.bytes_sent),
            storage_primitives::ByteSize::new(counts.bytes_total)
        ));
    }
    if !summary.broken.is_empty() {
        lines.err.push(String::new());
        lines
            .err
            .push("Broken tracks (not imported this run):".to_string());
        for (track, reason) in &summary.broken {
            lines.err.push(format!(
                "  {} ({})",
                track.who,
                missing_reason(reason, origin.absent_reason())
            ));
        }
    }
    if summary.cancelled {
        let mut line = "Cancelled".to_string();
        if counts.converting > 0 {
            line.push_str(&format!(
                ": {} tracks wait for a conversion the node goes on with",
                counts.converting
            ));
        }
        line.push_str("; run the import again to finish it");
        lines.err.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use rekordbox_import_report::{GridRow, PlaylistChange, Skipped, TrackRef};

    fn track(who: &str) -> TrackRef {
        TrackRef {
            who: who.into(),
            artist: None,
            title: who.into(),
            rekordbox_id: 1,
            location: "/music/a.mp3".into(),
        }
    }

    // ── the grids-only re-read ───────────────────────────────────────────────────────

    fn row(title: &str, verdict: GridVerdict) -> GridRow {
        let mut by = track(title);
        by.artist = Some("Artist".into());
        GridRow {
            track: by,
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

    /// A beat base shift of `beats` in bars of 4.
    fn shift(beats: i64) -> Option<BeatBaseShift> {
        Some(BeatBaseShift {
            beats,
            beats_per_bar: 4,
        })
    }

    /// A mixed fixture: an upgrade (with a user's grid, a cue that moves, and its numbering a
    /// bar off with two user cues on beats), two unchanged (one numbered alike, one 3 beats
    /// off with five user cues on beats, never written), one the library cannot identify (its
    /// user cues unknown).
    fn mixed_rows() -> Vec<GridRow> {
        let view = |bpm: &str, fine| GridView {
            bpm: bpm.into(),
            first_downbeat_ms: 520,
            fine,
        };
        vec![
            GridRow {
                old: Some(view("81.2200", false)),
                new: Some(view("81.2166", true)),
                drift_ms: Some(11),
                user_grid: true,
                cues_on_beat: 3,
                cue_shift_ms: 7,
                beat_base_shift: shift(4),
                user_cues_on_beat: Some(2),
                note: None,
                ..row("Understanding", GridVerdict::FinerPrecision)
            },
            GridRow {
                beat_base_shift: shift(0),
                user_cues_on_beat: Some(1),
                ..row("Same", GridVerdict::Unchanged)
            },
            GridRow {
                beat_base_shift: shift(-3),
                user_cues_on_beat: Some(5),
                ..row("Same again", GridVerdict::Unchanged)
            },
            row("Who", GridVerdict::NotIdentified),
        ]
    }

    /// #250 C4: the summary says how many tracks kept MDMA's cues because the user adopted
    /// them, under the cue tally, each library track once (counted from the changes), and
    /// nothing when none did.
    #[test]
    fn the_summary_counts_the_tracks_that_kept_mdmas_cues() {
        let kept = |entity: &str| Change::Value {
            track: rekordbox_import_report::TrackRef {
                who: "A - T".into(),
                artist: Some("A".into()),
                title: "T".into(),
                rekordbox_id: 1,
                location: String::new(),
            },
            entity: entity.into(),
            kind: FactKind::Cue,
            action: ChangeAction::KeptMdma,
            old: None,
            new: None,
            why: None,
        };
        let said = |entities: &[&str], dry_run: bool| {
            render(&ImportReport {
                dry_run,
                facts: Some(rekordbox_import_report::FactTallies::default()),
                changes: entities.iter().map(|e| kept(e)).collect(),
                ..ImportReport::default()
            })
            .out
        };
        let two = ["sha256:aa", "sha256:bb", "sha256:aa"];
        let after_cues = |out: Vec<String>| {
            let at = out
                .iter()
                .position(|line| line.starts_with("  Memory cues"))
                .expect("the cue tally");
            out.get(at + 1).cloned().unwrap_or_default()
        };
        assert_eq!(
            after_cues(said(&two, false)),
            "    2 tracks kept MDMA cues (adopted)"
        );
        assert_eq!(
            after_cues(said(&two, true)),
            "    2 tracks would keep MDMA cues (adopted)"
        );
        assert_eq!(
            after_cues(said(&["sha256:aa"], false)),
            "    1 track kept MDMA cues (adopted)"
        );
        assert!(!said(&[], false).join("\n").contains("MDMA cues"));
    }

    /// #250: the re-read says how many tracks had bar 1 re-read, and how many keep a late bar 1
    /// because their beats are numbered from another beat 0, in words, without issue numbers.
    #[test]
    fn the_grids_only_summary_counts_the_bar_one_re_reads_and_the_late_ones() {
        let mut facts = rekordbox_import_report::FactTallies::default();
        facts.beat_grid.applied = 1;
        facts.beat_grid.unchanged = 1;
        facts.beat_grid.bar_one_late = 1;
        let report = ImportReport {
            dry_run: true,
            facts: Some(facts),
            grid_rows: vec![
                row("Gloria", GridVerdict::BarOne),
                row("Late", GridVerdict::Unchanged),
            ],
            ..ImportReport::default()
        };
        assert_eq!(
            grids_line(&report).as_deref(),
            Some(
                "Grids: 2 tracks (1 with bar 1 re-read, 1 unchanged); 1 would be written; \
                 1 with bar 1 left late (beat base differs)"
            )
        );
    }

    #[test]
    fn the_grids_only_summary_counts_each_case_and_says_a_dry_run_would_write() {
        let report = ImportReport {
            dry_run: true,
            grid_rows: mixed_rows(),
            ..ImportReport::default()
        };
        assert_eq!(
            grids_line(&report).as_deref(),
            Some(
                "Grids: 4 tracks (1 precision upgrade, 2 unchanged, 1 not identified); \
                 1 would be written; 1 with a grid of the user's, left alone"
            )
        );
        let done = ImportReport {
            dry_run: false,
            ..report
        };
        assert!(grids_line(&done).unwrap().contains("; 1 written;"));
    }

    /// The `Grids:` line of `report`'s summary.
    fn grids_line(report: &ImportReport) -> Option<String> {
        render(report)
            .out
            .into_iter()
            .find(|line| line.starts_with("Grids: "))
    }

    /// The `Beat base:` lines of `report`'s summary.
    fn beat_base_lines(report: &ImportReport) -> Vec<String> {
        render(report)
            .out
            .into_iter()
            .filter(|line| line.starts_with("Beat base: "))
            .collect()
    }

    /// #250 bar phase (a): the total of the beat base shifts, after the count line. A track
    /// numbered alike, or not compared, does not shift; only a written (upgraded) track's user
    /// cues move, and a shifting unchanged track has its own line.
    #[test]
    fn the_grids_only_summary_totals_the_beat_base_shifts() {
        let report = ImportReport {
            dry_run: true,
            grid_rows: mixed_rows(),
            ..ImportReport::default()
        };
        assert_eq!(
            beat_base_lines(&report),
            [
                "Beat base: 2 of 3 tracks the import counts as the same grid number their beats \
                 differently; 1 would be written; 1 has user cues on beats that would move with \
                 the write",
                "Beat base: 1 unchanged track numbered differently from the stick, not written",
            ]
        );
        let done = ImportReport {
            dry_run: false,
            ..report
        };
        assert!(beat_base_lines(&done)[0]
            .ends_with("; 1 written; 1 has user cues on beats that moved with the write"));
        let alike = ImportReport {
            grid_rows: vec![GridRow {
                beat_base_shift: shift(0),
                ..row("Same", GridVerdict::Unchanged)
            }],
            ..ImportReport::default()
        };
        assert_eq!(
            beat_base_lines(&alike),
            [
                "Beat base: 0 of 1 tracks the import counts as the same grid number their beats \
              differently"
            ]
        );
    }

    /// A library that predates the count gives no user cues on beats: the total says they could
    /// not be counted, not that there are none.
    #[test]
    fn the_beat_base_total_says_when_the_user_cues_could_not_be_counted() {
        let report = ImportReport {
            dry_run: true,
            grid_rows: vec![GridRow {
                beat_base_shift: shift(4),
                user_cues_on_beat: None,
                ..row("Old library", GridVerdict::FinerPrecision)
            }],
            ..ImportReport::default()
        };
        assert_eq!(
            beat_base_lines(&report),
            [
                "Beat base: 1 of 1 tracks the import counts as the same grid number their beats \
              differently; 1 would be written; user cues on beats could not be counted for 1 \
              (the library predates the count)"
            ]
        );
        let tsv = crate::report::grid_report_tsv(&report.grid_rows);
        assert!(tsv
            .lines()
            .nth(1)
            .unwrap()
            .ends_with("\t+4 (1 bar)\tunknown\t"));
    }

    #[test]
    fn the_grids_only_report_file_has_a_row_per_track() {
        let tsv = crate::report::grid_report_tsv(&mixed_rows());
        let lines: Vec<&str> = tsv.lines().collect();
        assert_eq!(lines.len(), 5, "a header and a row per track");
        assert_eq!(
            lines[1],
            "Artist\tUnderstanding\tFinerPrecision\t81.2200 bpm, first downbeat 520 ms, hundredths\t\
             81.2166 bpm, first downbeat 520 ms, exact\t11\tyes\t3\t7\t+4 (1 bar)\t2\t"
        );
        assert_eq!(lines[2], "Artist\tSame\tUnchanged\t\t\t\tno\t0\t0\t0\t1\t");
        assert_eq!(
            lines[3],
            "Artist\tSame again\tUnchanged\t\t\t\tno\t0\t0\t-3\t5\t"
        );
        assert_eq!(
            lines[4],
            "Artist\tWho\tNotIdentified\t\t\t\tno\t0\t0\t\tunknown\t"
        );
        assert!(lines[0].ends_with("\tmax_cue_shift_ms\tbeat_base_shift\tuser_cues_on_beat\tnote"));
    }

    #[test]
    fn a_note_on_a_row_is_in_the_report_file_and_counted_on_the_console() {
        let mut rows = mixed_rows();
        rows[0].note = Some("2 copies within 2 ms, kept #451".into());
        let tsv = crate::report::grid_report_tsv(&rows);
        assert!(tsv
            .lines()
            .nth(1)
            .unwrap()
            .ends_with("\t7\t+4 (1 bar)\t2\t2 copies within 2 ms, kept #451"));
        let report = ImportReport {
            grid_rows: rows,
            ..ImportReport::default()
        };
        assert!(grids_line(&report).unwrap().contains("; 1 with a note"));
    }

    #[test]
    fn a_precision_upgrade_is_worded_as_one_and_not_as_an_edit_in_rekordbox() {
        let change = Change::Grid {
            track: track("A - T"),
            entity: "sha256:aa".into(),
            action: ChangeAction::Write,
            old: Some("first beat 520 ms, 81.22 bpm, 4/bar".into()),
            new: Some("first beat 520 ms, 81.22 bpm, 4/bar".into()),
            via: None,
            why: ChangeWhy::PrecisionUpgrade,
        };
        let line = grid_line(&change).unwrap();
        assert!(line.contains("precision upgrade"), "{line}");
        assert!(!line.contains("edited in rekordbox"), "{line}");
    }

    // ── the job ──────────────────────────────────────────────────────────────────────

    use crate::job::{Counts, Event, LeftOut, RetryCause, Subject, Summary};

    #[test]
    fn the_counts_of_a_job_name_the_stages_with_tracks_in_them() {
        let counts = Counts {
            total: 40,
            identifying: 2,
            sending: 1,
            converting: 3,
            applied: 10,
            broken: 1,
            left_out: LeftOut {
                deleted: 1,
                ambiguous: 1,
                ..LeftOut::default()
            },
            bytes_total: 45_600_000,
            bytes_sent: 12_300_000,
            ..Counts::default()
        };
        assert_eq!(
            job_counts(&counts, None),
            "13/40 tracks: 2 identifying, 1 sending, 3 converting, 10 applied, 1 broken, \
             2 left out; audio 12 MB of 45 MB"
        );
        assert_eq!(
            job_counts(
                &Counts {
                    total: 3,
                    identifying: 3,
                    ..Counts::default()
                },
                None
            ),
            "0/3 tracks: 3 identifying"
        );
    }

    #[test]
    fn the_counts_lead_with_the_reading_and_say_what_was_known_without_one() {
        let reading = Counts {
            total: 296,
            identifying: 63,
            applied: 233,
            probable: 75,
            from_cache: 10,
            to_read: 75,
            read: 12,
            kept: 3,
            discarded: 8,
            ..Counts::default()
        };
        assert_eq!(
            job_counts(&reading, Some(6_100_000)),
            "Checking 13 of 75 · 6.1 MB/s · 3 kept, 8 already in the library; \
             233/296 tracks: 63 identifying, 233 applied; \
             75 probably in the library, not read, 10 known from the hash cache"
        );
        let read = Counts {
            identifying: 0,
            read: 75,
            kept: 3,
            discarded: 72,
            ..reading
        };
        assert!(
            job_counts(&read, Some(6_100_000))
                .starts_with("Checked 75 of 75 · 3 kept, 72 already in the library; "),
            "no speed once nothing is read"
        );
    }

    #[test]
    fn each_event_of_a_job_but_its_counts_is_a_line() {
        let stick = crate::Origin::Stick { label: "DJ".into() };
        assert_eq!(job_event(&Event::Counts(Counts::default()), &stick), None);
        let said = |event| job_event(&event, &stick).unwrap();
        assert_eq!(
            said(Event::Retrying {
                subject: Subject::Track(track("A - B")),
                attempt: 2,
                cause: RetryCause::Io("connection reset".into()),
            }),
            "A - B: retrying (attempt 2: connection reset)"
        );
        assert_eq!(
            said(Event::Retrying {
                subject: Subject::Playlist("Friday".into()),
                attempt: 1,
                cause: RetryCause::Io("unreachable".into()),
            }),
            "playlist Friday: retrying (attempt 1: unreachable)"
        );
        assert_eq!(
            said(Event::Broken {
                track: track("A - B"),
                reason: MissingReason::Absent,
            }),
            "A - B: broken (file not on stick)"
        );
        assert_eq!(
            said(Event::PlaylistWritten {
                name: "Friday".into(),
                missing: 0
            }),
            "Playlist Friday written"
        );
        assert_eq!(
            said(Event::PlaylistWritten {
                name: "Friday".into(),
                missing: 2
            }),
            "Playlist Friday written (2 missing)"
        );
        assert_eq!(
            said(Event::PlaylistFailed {
                name: "Friday".into(),
                error: "refused".into()
            }),
            "Playlist Friday not written: refused"
        );
        assert!(said(Event::AllSent).contains("the stick may be removed"));
        assert_eq!(
            said(Event::Retrying {
                subject: Subject::Track(track("A - B")),
                attempt: 3,
                cause: RetryCause::NoSpace,
            }),
            "A - B: retrying (attempt 3: the node is out of space)"
        );
    }

    fn summary(counts: Counts) -> Summary {
        Summary {
            counts,
            cancelled: false,
            broken: vec![],
            entries: Default::default(),
            report: Default::default(),
            playlists: Default::default(),
        }
    }

    #[test]
    fn the_summary_of_a_job_says_how_its_tracks_settled_and_which_broke() {
        let mut done = summary(Counts {
            total: 5,
            applied: 3,
            broken: 1,
            left_out: LeftOut {
                audio_off: 1,
                ..LeftOut::default()
            },
            bytes_total: 2_000_000,
            bytes_sent: 2_000_000,
            ..Counts::default()
        });
        done.broken = vec![(track("A - B"), MissingReason::Unreadable)];
        let stick = crate::Origin::Stick { label: "DJ".into() };
        let lines = job_summary(&done, &stick);
        assert_eq!(
            lines.out,
            [
                "Tracks: 3 of 5 (3 applied, 1 broken, 1 not brought in (audio off))",
                "Audio: 2 MB of 2 MB sent"
            ]
        );
        assert_eq!(
            lines.err,
            [
                "",
                "Broken tracks (not imported this run):",
                "  A - B (unreadable)"
            ]
        );

        // tracks left out are said apart: the job never visited them
        let left_out = summary(Counts {
            total: 1,
            applied: 1,
            excluded: 2,
            ..Counts::default()
        });
        assert_eq!(
            job_summary(&left_out, &stick).out,
            ["Tracks: 1 of 1 (1 applied, 0 broken); 2 excluded"]
        );
        let none = summary(Counts {
            total: 1,
            applied: 1,
            ..Counts::default()
        });
        assert!(!job_summary(&none, &stick).out[0].contains("excluded"));

        let mut cancelled = summary(Counts {
            total: 2,
            converting: 2,
            ..Counts::default()
        });
        cancelled.cancelled = true;
        assert_eq!(
            job_summary(&cancelled, &stick).err,
            [
                "Cancelled: 2 tracks wait for a conversion the node goes on with; \
              run the import again to finish it"
            ]
        );
    }

    #[test]
    fn each_grid_case_has_its_line() {
        let line = |why, old: Option<&str>| {
            grid_line(&Change::Grid {
                track: track("A - T"),
                entity: "sha256:aa".into(),
                action: ChangeAction::Write,
                old: old.map(str::to_string),
                new: Some("N".into()),
                via: None,
                why,
            })
            .expect("a grid has a line")
        };
        assert_eq!(
            line(ChangeWhy::NoGrid, None),
            "A - T: no grid \u{2192} N (no grid in MDMA)"
        );
        assert_eq!(
            line(ChangeWhy::EditedInRekordbox, Some("O")),
            "A - T: O \u{2192} N (edited in rekordbox)"
        );
        assert_eq!(
            line(ChangeWhy::SourceOfTruth, Some("O")),
            "A - T: O \u{2192} N (rekordbox is the source of truth)"
        );
        assert!(line(ChangeWhy::EditedInBoth, Some("O"))
            .starts_with("conflict: A - T: edited in both since the last import"));
        assert!(line(ChangeWhy::EditedInMdma, Some("O"))
            .contains("edited in MDMA after the last import; will be exported to rekordbox"));
        assert_eq!(
            line(ChangeWhy::VariableTempo, Some("O")),
            "A - T: O \u{2192} N (variable tempo: the grid was only the first anchor)"
        );
    }

    #[test]
    fn a_dry_run_says_what_it_would_write() {
        let write = |kind, new: &str| {
            dry_run_line(&Change::Value {
                track: track("A - T"),
                entity: "sha256:aa".into(),
                kind,
                action: ChangeAction::Write,
                old: None,
                new: Some(new.into()),
                why: None,
            })
        };
        assert_eq!(
            write(FactKind::Bpm, "128"),
            "[dry-run] Would write BPM 128 for A - T"
        );
        assert_eq!(
            write(FactKind::Key, "8A"),
            "[dry-run] Would write Key 8A for A - T"
        );
        assert_eq!(
            write(FactKind::Cue, "Cue Memory @1000ms"),
            "[dry-run] Would write Cue Memory @1000ms for A - T"
        );
        assert_eq!(
            write(FactKind::Energy, "8 (4\u{2605})"),
            "[dry-run] Would apply energy 8 (4\u{2605}) for A - T"
        );
    }

    #[test]
    fn the_stick_buckets_are_said_in_summary_and_detail() {
        let buckets = Buckets {
            total: 3,
            same_file: vec![rekordbox_import_report::SameFile {
                tier: "same file (content)".into(),
                count: 1,
            }],
            different_file: vec![track("Artist - Other")],
            skipped: vec![Skipped {
                track: track("Artist - Gone"),
                why: SkipKind::Deleted,
            }],
            not_in_library: 2,
        };
        assert_eq!(
            bucket_summary(&buckets),
            [
                "Stick: 3 tracks",
                "  1 same file (content)",
                "  1 matched by metadata (different file)",
                "  1 skipped (deleted on the node; not matched, not uploaded)",
            ]
        );
        assert_eq!(
            bucket_detail(&buckets),
            [
                "",
                "Matched by metadata (different file):",
                "  Artist - Other",
                "",
                "Skipped (deleted on the node):",
                "  Artist - Gone",
                "",
                "2 tracks are not in the library; their audio is not imported yet",
            ]
        );
    }

    fn grid(action: ChangeAction, old: Option<&str>, new: Option<&str>, why: ChangeWhy) -> Change {
        Change::Grid {
            track: track("A - T"),
            entity: "sha256:aa".into(),
            action,
            old: old.map(str::to_string),
            new: new.map(str::to_string),
            via: Some("rekordbox xml".into()),
            why,
        }
    }

    fn value(kind: FactKind, action: ChangeAction, new: Option<&str>) -> Change {
        Change::Value {
            track: track("A - T"),
            entity: "sha256:aa".into(),
            kind,
            action,
            old: None,
            new: new.map(str::to_string),
            why: None,
        }
    }

    #[test]
    fn a_dry_run_says_each_kind_of_grid_action() {
        let say = |action, why| dry_run_line(&grid(action, Some("O"), Some("N"), why));
        assert_eq!(
            say(ChangeAction::Write, ChangeWhy::NoGrid),
            "[dry-run] Would write beat grid N (rekordbox xml) for A - T"
        );
        assert!(say(ChangeAction::Retract, ChangeWhy::VariableTempo)
            .starts_with("[dry-run] Would retract beat grid O for A - T: variable tempo"));
        assert!(
            say(ChangeAction::RetractIfImported, ChangeWhy::VariableTempo)
                .contains("only if a rekordbox import wrote it")
        );
        assert!(say(ChangeAction::KeptMdma, ChangeWhy::EditedInMdma)
            .starts_with("[dry-run] Would keep MDMA's grid: A - T: edited in MDMA"));
        assert_eq!(
            say(
                ChangeAction::Conflict,
                ChangeWhy::CopiesDisagree { copies: 2 }
            ),
            "[dry-run] Would write no BeatGrid for A - T: 2 rekordbox tracks have different grids"
        );
        // A grid written with no method says no method.
        let bare = Change::Grid {
            track: track("A - T"),
            entity: "sha256:aa".into(),
            action: ChangeAction::Write,
            old: None,
            new: Some("N".into()),
            via: None,
            why: ChangeWhy::NoGrid,
        };
        assert_eq!(
            dry_run_line(&bare),
            "[dry-run] Would write beat grid N for A - T"
        );
        assert_eq!(
            dry_run_line(&value(FactKind::Energy, ChangeAction::Retract, None)),
            "[dry-run] Would clear energy for A - T"
        );
    }

    #[test]
    fn a_grid_the_import_retracts_or_that_copies_disagree_on_has_its_line() {
        let line = |action, why| grid_line(&grid(action, Some("O"), None, why)).unwrap();
        assert_eq!(
            line(ChangeAction::RetractIfImported, ChangeWhy::VariableTempo),
            "A - T: O \u{2192} no grid (variable tempo; retracted only if a rekordbox import \
             wrote it)"
        );
        assert_eq!(
            line(
                ChangeAction::Conflict,
                ChangeWhy::CopiesDisagree { copies: 3 }
            ),
            "A - T: 3 rekordbox tracks have different grids; MDMA's stays"
        );
        // A plain value has no grid line, and a conflict is not listed under `grid:`.
        assert_eq!(
            grid_line(&value(FactKind::Bpm, ChangeAction::Write, Some("1"))),
            None
        );
        assert_eq!(
            listed_grid_line(&grid(
                ChangeAction::Conflict,
                None,
                None,
                ChangeWhy::CopiesDisagree { copies: 2 }
            )),
            None
        );
    }

    #[test]
    fn every_warning_is_worded_and_the_stick_and_playlist_ones_are_said_elsewhere() {
        let warn = |kind| Warning {
            track: Some(track("A - T")),
            kind,
        };
        let line = |kind| warning_line(&warn(kind));
        assert_eq!(
            line(WarningKind::FactWriteFailed {
                fact: FactKind::Cue,
                error: "x".into()
            }),
            Some("Failed to write MemoryCue for A - T: x".into())
        );
        assert_eq!(
            line(WarningKind::FactRetractFailed {
                fact: FactKind::BeatGrid,
                error: "x".into(),
                before_write: true
            }),
            Some("Failed to write BeatGrid for A - T: x".into())
        );
        assert_eq!(
            line(WarningKind::FactRetractFailed {
                fact: FactKind::BeatGrid,
                error: "x".into(),
                before_write: false
            }),
            Some("Failed to retract BeatGrid for A - T: x".into())
        );
        assert_eq!(
            line(WarningKind::BpmUnusable {
                bpm: "5000".into(),
                error: "e".into()
            }),
            Some("warning: unusable AverageBpm 5000 for A - T (e); no BPM written".into())
        );
        assert_eq!(
            line(WarningKind::KeyNotUnderstood { key: "H#".into() }),
            Some("A - T: key \"H#\" not understood".into())
        );
        assert_eq!(
            line(WarningKind::EnergyReadFailed { error: "e".into() }),
            Some("Failed to read A - T from the library: e; its energy was not merged".into())
        );
        assert_eq!(
            line(WarningKind::EnergyWriteFailed { error: "e".into() }),
            Some("Failed to write the energy of A - T: e".into())
        );
        for kind in [
            WarningKind::StickRead { text: "t".into() },
            WarningKind::PlaylistNameChanged { note: "n".into() },
            WarningKind::PlaylistWriteFailed {
                playlist: "p".into(),
                error: "e".into(),
            },
        ] {
            assert_eq!(line(kind), None);
        }
    }

    #[test]
    fn a_whole_report_is_worded_on_both_streams() {
        let mut report = ImportReport {
            matches: rekordbox_import_report::MatchCounts {
                matched: 4,
                ambiguous: 1,
                unmatched: 1,
                weak: 2,
                shared: 3,
                variable_tempos: 1,
                grid_conflicts: 1,
            },
            problems: vec![
                Problem::Unmatched {
                    track: track("Nobody - Lost"),
                },
                Problem::Ambiguous {
                    track: track("A - B"),
                    candidates: vec!["sha256:0123456789abcdef0123".into(); 4],
                },
                Problem::Weak {
                    track: track("W"),
                    reason: "r".into(),
                    library: "h".into(),
                },
                Problem::Shared {
                    track: track("S"),
                    reason: "r".into(),
                    library: "h".into(),
                },
                Problem::GridConflict { track: track("G") },
                Problem::VariableTempo {
                    track: track("V"),
                    reason: "r".into(),
                },
            ],
            ..ImportReport::default()
        };
        report.playlists.unresolved = vec![rekordbox_import_report::UnresolvedEntries {
            playlist: "Set".into(),
            total: 5,
            resolved: 2,
            missing: [
                MissingReason::NotInLibrary,
                MissingReason::Ambiguous,
                MissingReason::Purged,
            ]
            .map(|reason| rekordbox_import_report::MissingEntry {
                who: "A - B".into(),
                reason,
            })
            .to_vec(),
        }];
        report.playlists.collisions = vec![rekordbox_import_report::NameCollision {
            name: "Set".into(),
            playlists: vec!["Set".into(), "set".into()],
        }];
        report.playlists.skipped = vec![rekordbox_import_report::SkippedPlaylist {
            playlist: "x".into(),
            reason: "no matched tracks".into(),
        }];
        report.playlists.changes = vec![
            PlaylistChange {
                name: "Set".into(),
                from: Some("Set".into()),
                tracks: 2,
                replaces: Some(true),
                missing: 0,
            },
            PlaylistChange {
                name: "New".into(),
                from: None,
                tracks: 1,
                replaces: Some(false),
                missing: 0,
            },
        ];
        report.playlists.tally = Some(PlaylistTally {
            written: 2,
            replaced: 1,
            skipped: 1,
            failed: 1,
        });
        report.warnings = vec![
            Warning {
                track: None,
                kind: WarningKind::StickRead {
                    text: "a track was left out".into(),
                },
            },
            Warning {
                track: None,
                kind: WarningKind::PlaylistNameChanged {
                    note: "Note: x".into(),
                },
            },
            Warning {
                track: None,
                kind: WarningKind::PlaylistWriteFailed {
                    playlist: "Bad".into(),
                    error: "no".into(),
                },
            },
        ];
        let lines = render(&report);
        for line in [
            "Matched:     4 tracks",
            "Ambiguous:   1 tracks (need manual resolution)",
            "Unmatched:   1 tracks",
            "1 variable tempos, 1 grid conflicts (no grid imported for those)",
            "Playlists: written 2 (replaced 1), skipped 1, failed 1",
        ] {
            assert!(
                lines.out.contains(&line.to_string()),
                "{line}\n{:?}",
                lines.out
            );
        }
        assert!(lines.out.iter().any(|l| l.contains("Set")));
        assert!(lines.out.iter().any(|l| l.contains("New")));
        for line in [
            "warning: a track was left out",
            "  Nobody - Lost (a.mp3)",
            "  A - B",
            "    candidate: sha256:012345678",
            "2 weak (duration differs) and 3 shared (several tracks, one library track) \
             matches are not listed; use --report to see them",
            "  G",
            "Playlist entries not resolved (written as '# missing:' lines):",
            "  Set: 3 of 5 entries (1 not in library, 1 ambiguous, 1 purged on the node)",
            "Playlists 'Set', 'set' all become 'Set'; each replaces the one before",
            "Note: x",
            "Skipping playlist 'x': no matched tracks",
            "Failed to write playlist 'Bad': no",
        ] {
            assert!(
                lines.err.contains(&line.to_string()),
                "{line}\n{:#?}",
                lines.err
            );
        }
        // At most three candidates are shown.
        assert_eq!(
            lines
                .err
                .iter()
                .filter(|l| l.starts_with("    candidate:"))
                .count(),
            3
        );
    }

    #[test]
    fn a_report_file_replaces_the_problem_lists_and_names_lookup_failures() {
        let report = ImportReport {
            tsv: Some(rekordbox_import_report::TsvReport {
                path: "r.tsv".into(),
                lookup_failures: 2,
            }),
            problems: vec![Problem::Unmatched { track: track("U") }],
            ..ImportReport::default()
        };
        let lines = render(&report);
        assert!(lines
            .out
            .iter()
            .any(|l| l.ends_with("report written to r.tsv")));
        assert_eq!(
            lines.err,
            ["2 candidate lookup(s) failed; marked `<lookup failed: ..>` in the report"]
        );
    }

    #[test]
    fn a_real_run_with_conflicts_says_what_was_taken_and_kept() {
        let report = ImportReport {
            facts: Some(rekordbox_import_report::FactTallies {
                beat_grid: FactTally {
                    applied: 2,
                    unknown_source: 1,
                    ..FactTally::default()
                },
                ..rekordbox_import_report::FactTallies::default()
            }),
            changes: vec![
                grid(
                    ChangeAction::Write,
                    Some("O"),
                    Some("N"),
                    ChangeWhy::EditedInBoth,
                ),
                grid(
                    ChangeAction::RetractIfImported,
                    Some("O"),
                    None,
                    ChangeWhy::VariableTempo,
                ),
                value(FactKind::Bpm, ChangeAction::Write, Some("128")),
            ],
            energy_conflicts: vec![
                EnergyConflict {
                    track: track("E - 1"),
                    ours: Some(7),
                    ours_stars: "4\u{2605}".into(),
                    theirs: "2\u{2605}".into(),
                },
                EnergyConflict {
                    track: track("E - 2"),
                    ours: None,
                    ours_stars: "4\u{2605}".into(),
                    theirs: "2\u{2605}".into(),
                },
            ],
            ..ImportReport::default()
        };
        let lines = render(&report);
        assert!(lines
            .out
            .contains(&"Enrich (2 fact(s) written):".to_string()));
        assert!(
            lines.out.iter().any(|l| l.ends_with(", unknown source 1")),
            "{:?}",
            lines.out
        );
        assert_eq!(
            lines
                .out
                .iter()
                .filter(|l| l.starts_with("    grid: "))
                .count(),
            2
        );
        assert!(!lines.out.iter().any(|l| l.starts_with("[dry-run]")));
        assert!(lines
            .err
            .contains(&"Grid conflicts (rekordbox taken):".to_string()));
        assert!(lines
            .err
            .contains(&"Energy conflicts (kept MDMA):".to_string()));
        assert!(lines
            .err
            .iter()
            .any(|l| l.contains("E - 2: rekordbox copies disagree (4\u{2605} and 2\u{2605})")));
    }

    #[test]
    fn a_dry_run_lists_its_facts_before_the_summary_and_the_energy_after_it() {
        let report = ImportReport {
            dry_run: true,
            facts: Some(rekordbox_import_report::FactTallies::default()),
            changes: vec![
                value(FactKind::Bpm, ChangeAction::Write, Some("128")),
                value(FactKind::Energy, ChangeAction::Write, Some("8 (4\u{2605})")),
            ],
            ..ImportReport::default()
        };
        let out = render(&report).out;
        let at = |text: &str| out.iter().position(|l| l.contains(text)).unwrap();
        assert!(at("Would write BPM 128") < at("Enrich (dry run"));
        assert!(at("Enrich (dry run") < at("Would apply energy 8"));
        assert!(at("Would apply energy 8") < at("Energy: would apply"));
    }

    #[test]
    fn the_warnings_of_a_stick_read_are_worded_for_a_host_that_stops_early() {
        let stick = pioneer_import::StickCollection {
            tracks: vec![],
            playlists: vec![],
            warnings: vec![pioneer_import::StickWarning::NoAnalysisPath { track_id: 3 }],
        };
        let lines = stick_warning_lines(&stick);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("warning: "));
    }

    #[test]
    fn lines_are_printed_to_their_streams() {
        let lines = Lines {
            out: vec!["a".into()],
            err: vec!["b".into(), "c".into()],
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        lines.print(&mut out, &mut err).unwrap();
        assert_eq!((out, err), (b"a\n".to_vec(), b"b\nc\n".to_vec()));
    }

    #[test]
    fn the_playlist_line_counts_written_replaced_skipped_and_failed() {
        let tally = PlaylistTally {
            written: 3,
            replaced: 1,
            skipped: 2,
            failed: 0,
        };
        assert_eq!(
            playlist_summary(&tally, false),
            "Playlists: written 3 (replaced 1), skipped 2, failed 0"
        );
        assert_eq!(
            playlist_summary(&tally, true),
            "Playlists (dry run): would write 3, skipped 2"
        );
    }

    #[test]
    fn a_dry_run_playlist_names_its_source() {
        let mut report = ImportReport {
            dry_run: true,
            ..ImportReport::default()
        };
        report.playlists.changes = vec![PlaylistChange {
            name: "Warm-up".into(),
            from: Some("Warm up".into()),
            tracks: 2,
            replaces: None,
            missing: 0,
        }];
        assert!(render(&report).out.contains(
            &"[dry-run] Would create playlist 'Warm-up' (from 'Warm up') with 2 tracks".to_string()
        ));
    }

    #[test]
    fn a_playlist_with_missing_entries_says_how_many_in_a_dry_run_and_a_real_run() {
        for dry_run in [true, false] {
            let mut report = ImportReport {
                dry_run,
                ..ImportReport::default()
            };
            report.playlists.changes = vec![
                PlaylistChange {
                    name: "Warm-up".into(),
                    from: Some("Warm up".into()),
                    tracks: 2,
                    replaces: Some(false),
                    missing: 3,
                },
                PlaylistChange {
                    name: "Clean".into(),
                    from: Some("Clean".into()),
                    tracks: 1,
                    replaces: Some(false),
                    missing: 0,
                },
            ];
            let out = render(&report).out;
            assert_eq!(
                out.iter().filter(|l| l.contains("missing")).count(),
                1,
                "{out:?}"
            );
            assert!(
                out.contains(
                    &"  3 missing (written as '# missing:' lines in 'Warm-up')".to_string()
                ),
                "{out:?}"
            );
        }
    }

    #[test]
    fn unresolved_entries_are_listed_per_playlist_and_a_dry_run_says_would_be_written() {
        for (dry_run, header) in [
            (
                true,
                "Playlist entries not resolved (would be written as '# missing:' lines):",
            ),
            (
                false,
                "Playlist entries not resolved (written as '# missing:' lines):",
            ),
        ] {
            let mut report = ImportReport {
                dry_run,
                ..ImportReport::default()
            };
            report.playlists.unresolved = vec![UnresolvedEntries {
                playlist: "Set".into(),
                total: 4,
                resolved: 1,
                missing: [
                    MissingReason::Absent,
                    MissingReason::Deleted,
                    MissingReason::Absent,
                ]
                .map(|reason| rekordbox_import_report::MissingEntry {
                    who: "X".into(),
                    reason,
                })
                .to_vec(),
            }];
            let err = render(&report).err;
            assert!(err.contains(&header.to_string()), "{err:?}");
            assert!(
                err.contains(
                    &"  Set: 3 of 4 entries (2 not in collection, 1 deleted on the node)"
                        .to_string()
                ),
                "{err:?}"
            );
        }
        assert_eq!(
            missing_reason(&MissingReason::Absent, "file not on stick"),
            "file not on stick"
        );
        assert_eq!(
            missing_reason(&MissingReason::Purged, "x"),
            "purged on the node"
        );
    }

    #[test]
    fn each_broken_reason_has_its_wording() {
        for (reason, wording) in [
            (MissingReason::Empty, "empty"),
            (MissingReason::Unreadable, "unreadable"),
            (
                MissingReason::Refused("too-large".into()),
                "refused: too-large",
            ),
            (MissingReason::ConversionFailed, "conversion failed"),
            (MissingReason::HashMismatch, "hash mismatch"),
            (MissingReason::Excluded, "excluded"),
            (MissingReason::Unknown, "unknown"),
        ] {
            assert_eq!(missing_reason(&reason, "file not on stick"), wording);
        }
    }

    #[test]
    fn broken_reasons_are_counted_by_wording_after_the_older_ones() {
        let unresolved = UnresolvedEntries {
            playlist: "Set".into(),
            total: 5,
            resolved: 0,
            missing: [
                MissingReason::Refused("a".into()),
                MissingReason::Empty,
                MissingReason::Refused("a".into()),
                MissingReason::Refused("b".into()),
                MissingReason::NotInLibrary,
            ]
            .map(|reason| rekordbox_import_report::MissingEntry {
                who: "X".into(),
                reason,
            })
            .to_vec(),
        };
        assert_eq!(
            unresolved_description(&unresolved),
            "5 of 5 entries (1 not in library, 1 empty, 2 refused: a, 1 refused: b)"
        );
    }

    #[test]
    fn the_energy_line_and_conflict_line() {
        let tally = EnergyTally {
            applied: 12,
            cleared: 1,
            kept_local: 3,
            unchanged: 240,
            failed: 0,
        };
        assert_eq!(
            energy_summary(&tally, false),
            "Energy: applied 12, cleared 1, kept local 3 (conflict), unchanged 240, failed 0"
        );
        assert!(energy_summary(&tally, true).starts_with("Energy: would apply 12, would clear 1"));
        assert_eq!(
            energy_conflict_line(&EnergyConflict {
                track: track("Artist - Track a"),
                ours: Some(7),
                ours_stars: "4\u{2605}".into(),
                theirs: "2\u{2605}".into(),
            }),
            "  Artist - Track a: kept MDMA 7 (4\u{2605}), rekordbox has 2\u{2605}"
        );
    }
}
