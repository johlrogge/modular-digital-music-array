# ADR-005: Rekordbox round-trip data contract: RB masters beat grids, MDMA masters cues, projected state over IPC

## Status

Accepted — 2026-07-07

Builds on ADR-003 (track lifecycle as pure-assert facts) and ADR-004 (retract-all
+ FactAggregator projection with (value,source) provenance) as the fact-semantics
foundation. Cues and beat grids are ordinary `MusicValue` facts subject to the same
assert/retract folding.

## Context

MDMA and Rekordbox (RB) both hold performance metadata for the same audio: beat
grids and cue points. Round-tripping through RB's XML must not let the two tools
overwrite each other's authority, and must not let re-imports accumulate stale
data. Two blockers motivated pinning the contract: export sourced cues by parsing
raw fact-log display strings (ignoring assert/retract folding, so retracted cues
re-appeared and re-imports duplicated), and `--enrich` wrote BeatGrid/MemoryCue
facts unconditionally (unbounded ACID growth on every sync).

## Decision

- **Asymmetric authority contract.**
  - **Beat grids flow RB → MDMA only.** Import reads the first `<TEMPO>` anchor and
    asserts a `BeatGrid` fact. MDMA **never writes `<TEMPO>` grid data back** on
    export; the exported `<TEMPO>` element carries BPM only and is otherwise
    unchanged. RB remains the beat-grid master. (**Superseded by the amendment
    2026-11-20**: MDMA owns grids on export and writes its stored grid as `<TEMPO>`;
    a placeholder is never written.)
  - **Cues flow MDMA → RB.** `MemoryCue` facts export to `<POSITION_MARK>` elements.
    RB imports them with "overwrite all cue points." MDMA is the cue master.

- **Export and enrich read PROJECTED state, never the raw fact log.** Cues and the
  beat grid are read from `TrackInfo.memory_cues` / `TrackInfo.beat_grid` over IPC —
  the folded projection that honours assert/retract (per ADR-004's FactAggregator).
  The append-only fact log is never parsed for this: raw lines ignore retraction and
  accumulate across re-imports. `TrackInfo` gained `memory_cues: Vec<CueInfo>` and
  `beat_grid: Option<BeatGridInfo>` (`#[serde(default)]`) for this purpose;
  `LibraryResponse::Track` is boxed to keep the enum small.

- **Enrich writes are idempotency-guarded (`already_current`).** Before asserting
  BPM, Key, BeatGrid, or each MemoryCue, enrich compares the incoming value field-by-
  field against the projected state and skips exact matches. This keeps the ACID log
  bounded on the repeated sync path — re-running an unchanged export writes nothing.

- **Track identity across the boundary.** RB keys tracks by file `Location`; MDMA
  keys by `ContentHash`. The export manifest carries typed `HashLocation { hash,
  location }` pairs to map both directions on re-import; the metadata matcher
  (artist/title/duration) is the fallback when no manifest entry resolves.

- **`rekordbox_roundtrip` stays a pure conversion component**, depending only on
  `rekordbox-xml` and `music-facts` — no `library_ipc_protocol` coupling. It converts
  `PositionMark ↔ MusicValue::MemoryCue` and `TempoAnchor → MusicValue::BeatGrid`
  as exact inverses.

## Why

- Asymmetric authority is the only assignment that avoids clobber: RB's grid
  analysis is mature and MDMA has none yet, so grids are read-only from RB; cues are
  a first-class MDMA concept, so MDMA owns them and RB is told to overwrite.
- Reading projected state (not the raw log) is what makes retraction meaningful end-
  to-end: a cue retracted in MDMA must vanish from export, and a re-import must not
  duplicate. Only the folded projection guarantees this (ADR-003/004).
- Idempotency guards keep the append-only log from growing on every sync, which
  matters on the Pi where the fact store is the durable ACID log.

## Alternatives considered

- **Parse cues from the raw fact log display strings.** Rejected: ignores
  assert/retract folding — retracted cues resurface and re-imports duplicate.
- **Symmetric grid ownership (MDMA writes `<TEMPO>` back).** Rejected until MDMA has
  native beat analysis; would clobber RB's authoritative grid with round-trip noise.
- **Unconditional enrich writes.** Rejected: unbounded ACID growth on every sync.
- **Location-only or hash-only identity.** Rejected: Location breaks when files move;
  hash is absent from RB's model. The manifest pairs them, matcher is the fallback.

## Consequences

- All services embedding `library_ipc_protocol` (gateway, library, console) redeploy
  together; `TrackInfo` gained fields (backward-compatible via `#[serde(default)]`,
  no `deny_unknown_fields`, so old and new peers interoperate).
- On enrich, a failed `get_track` falls back to writing (safe default), so a transient
  IPC failure can re-write facts; the ACID log tolerates this and a projection re-derive
  is unaffected.
- RB hot-cue/loop slot indices are truncated to `u8` (lossy by design; RB slots are 0–7).

## Deferred

- **MDMA-native beat analysis** ("cut the cord" increment) will populate `BeatGrid`
  through the same fact shape; at that point grid authority may become MDMA's and the
  RB→MDMA-only rule is revisited.
- **Variable-tempo grids** are not modelled: a grid is one anchor and one BPM. (Amended
  2026-11-20: import now reads every `<TEMPO>` anchor and imports only the sets that one
  anchor describes exactly; see the amendment below.)

## Amendment 2026-11-20: MDMA owns grids on export; placeholders are never written

Supersedes the first decision's "beat grids flow RB → MDMA only" and "RB remains the beat-grid master". The "Symmetric grid ownership" alternative is no longer rejected.

**Why.** The export wrote a placeholder `<TEMPO Inizio="0.000" Bpm=<AverageBpm> Metro="4/4" Battito="1">` for every track with a BPM, because it had no grid to write. rekordbox kept those placeholders for many tracks (58 of 372 exported copies in one real library), and `rekordbox import --enrich` read them back as real grids. Where rekordbox held two copies of one track, one with the placeholder and one with the real grid, the last copy processed won.

**Decided.**

- **The export writes MDMA's stored grid as `<TEMPO>`**: `Inizio` is `first_beat_ms / 1000` (3 decimals), `Battito` is 1 (the first beat is a downbeat), `Bpm` is the grid's BPM (2 decimals) and `Metro` is `beats_per_bar/4`. This is the exact inverse of the import's `grid_from_tempo` for a single-anchor grid (`tempo_from_grid` in `rekordbox_roundtrip`).
- **A track without a grid gets no `<TEMPO>`**, so rekordbox analyses it itself. A placeholder is never written.
- **Merging into an existing rekordbox.xml:** MDMA's grid wins when it has one. When it has none, the existing `<TEMPO>` set of that track is kept, not deleted, unless it is a placeholder (the existing file is usually MDMA's own earlier export, so placeholders are dropped, on tracks that are refreshed and on tracks that pass through). Every anchor of a kept set is written, so a set is never collapsed.
- **The import ignores placeholder grids**: a TEMPO set of exactly one anchor at `Inizio` 0.000 on beat 1 of a 4/4 bar carries no grid information. It is not written and retracts nothing, so MDMA's grid stays. The report lists it as `placeholder-grid`. A real grid whose first beat is at 0 ms in 4/4 cannot be told apart and is skipped too. The predicate lives on `TempoSet` in `rekordbox_xml`, since it describes the shape of the XML.
- **Amended by ADR-069 (beat grids at rekordbox precision), 2026-12-20:** the 5 ms tolerance below is gone. A stick's beat list is consistent when one constant lattice, at a tempo that rounds to the stated one, has every beat on its very ms, and its grid is held in ns and nBPM. An XML's anchor set is consistent only when the legacy grid (the stated hundredths and a whole-ms anchor) has every anchor on its ms, and that grid is what is written; copies of a track agree when each reproduces the other's beats.
- **Variable tempo.** MDMA never holds a grid it knows is a truncation, but it keeps grids that are exact. The import reads every anchor. A set of several anchors is *consistent*, and collapses to a single grid (its first anchor's) within 5 ms of every anchor, when every later anchor has the same `Bpm` (to 2 decimals) and `Metro` as the first, sits within 5 ms of a beat of the first anchor's grid, and has the `Battito` that the bar position extrapolated from the first anchor gives. A consistent set is imported as the single grid. An inconsistent one (`TempoKind::Variable`) writes no grid, is reported as `variable-tempo` (anchor count, the first anchor that breaks the rule and why, and the worst offset in ms), and retracts the library's grid if that grid equals the first anchor's. If no other source has a grid for the track, the export then writes no `<TEMPO>` for it, so rekordbox keeps its own; if another source does, MDMA owns grids and the export writes that grid. In one real library, 122 of 159 multi-anchor tracks were consistent and 37 drifted by up to 188 ms.
- **Several rekordbox tracks matching one library track:** placeholders are ignored; a variable-tempo copy means no grid, whatever the others say; otherwise one distinct grid is used, and two or more distinct grids write no grid and are reported as `grid-conflict` (with each candidate's TrackID, Location, Inizio, Battito and Bpm). There is no tolerance between copies: they are different files, a transcode can shift the grid, so a grid from another file may not apply exactly. That is why a disagreement is reported and not resolved.
- Cues still flow MDMA → RB; BPM and key are unchanged by this amendment.

## Amendment 2026-12-08: rekordbox is the source of truth for grids; 0.000 is a real grid

Joakim confirmed on the CDJs that rekordbox's grids at exactly 0.000 s, beat 1, 4/4 are correct (Public Enemy, Dissolving, Ecstacy, Northern Lights, Future Dust) while MDMA kept stale grids, because the import skipped that shape as an old-export placeholder.

**Supersedes** the amendment above on two points: the import no longer ignores placeholder grids (`TempoSet::is_placeholder`, `TempoKind::Placeholder` and the `placeholder-grid` report row are gone), and the export merge no longer drops an existing `<TEMPO>` at 0.000 (it is a grid like any other). The export still never writes a `<TEMPO>` for a track without an MDMA grid.

**Decided.**

- **A `<TEMPO>` at 0.000, beat 1, 4/4 is a real grid.** It is imported like any other and replaces MDMA's grid when it differs. An equal grid writes nothing. Battito normalisation (`grid_from_tempo`) is unchanged: beat 2 at 0.491 s moves to the downbeat at 1966 ms (122 BPM, 4/4).
- **Three-way rule.** The base is the grid the last rekordbox import wrote (the latest grid fact with the rekordbox origin). For a track whose rekordbox grid differs from MDMA's:
  - MDMA's grid equals the base: the grid was edited in rekordbox. Rekordbox's replaces MDMA's.
  - MDMA's grid differs from the base and rekordbox's equals the base: edited in MDMA after the last import. MDMA's is kept, counted as "kept MDMA edit" (not as a conflict) and reported as "edited in MDMA after the last import; will be exported to rekordbox".
  - Both differ from the base: edited in both, a conflict. Rekordbox's is taken (rekordbox is the source of truth) and counted as applied, since the grid is written. The report line starts "conflict: ", says "edited in both; rekordbox has X, MDMA has Y" and that MDMA's edit is replaced, and is repeated on stderr under "Grid conflicts". MDMA's old value stays in the fact log, so nothing is lost.
  - No rekordbox-origin grid on record (the old August imports were tagged User by tool mdma 0.41 or earlier): MDMA's grid counts as unedited, so rekordbox wins.
- **The report lists every grid change**, old to new: `Artist - Title: first beat 156 ms, 128.00 bpm, 4/bar -> first beat 0 ms, 128.00 bpm, 4/bar (why)`, with the case that applied. A dry run lists what it would change.
- **Several rekordbox copies of one library track:** a copy without `<TEMPO>` is ignored; the rest as before (variable tempo blocks the grid; distinct grids are a `grid-conflict`). A copy at 0.000 and a copy at 0.018 are now distinct grids and a conflict, where the placeholder used to yield.
- **Old exports.** An existing rekordbox.xml that is MDMA's own export from before 2026-11-20 can carry an invented placeholder `<TEMPO>` (0.000, beat 1, 4/4, the track's BPM), which the import now reads as a real grid. The export overwrites that file's `<TEMPO>` with MDMA's grid, so import before exporting.

**Known gap (issue #203, "Library: expose the last rekordbox-imported beat grid per track").** The library does not tell the import which source asserted a grid fact: `TrackInfo.beat_grid` carries no provenance and `GetFacts` returns display strings only. The import therefore cannot know the base (`last_import_grid` in `mdma-cli` returns none), and today every existing grid counts as unedited, so rekordbox always wins. The report then says only "(rekordbox is the source of truth)", since it cannot claim there was no earlier import. That is what the decision wants in practice, since MDMA has no grid editor. The rule is implemented and tested (`decide_grid`); it fires once the library exposes the latest rekordbox-origin grid fact, and a grid edited in MDMA must be asserted by a source that is not the rekordbox origin (for example the console editor's own tool name).

## Amendment 2026-12-07: matcher rules

The metadata matcher's rules, including matching on title and duration when rekordbox gives no artist, are ADR-047. A match with weaker evidence than artist+title is never Weak, so a fallback match never writes grids, cues or ratings to a track whose duration disagrees.
