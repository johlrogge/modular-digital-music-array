# ADR-059: Musical time: grid values, positions on beats, grid edits

## Status

Accepted, 2026-12-18 (Joakim approved the model and answers).

- **Builds on:** ADR-063 (per-source claims), ADR-057 (rekordbox stick import), ADR-045 (CDJ stick export), ADR-031 (preview hold and seek), ADR-053 (tolerant readers), ADR-056 (tests in memory).
- **Amends:**
  - ADR-067:
    - Slice 2 depends on this ADR, not on ADR-063 S0 + S1.
    - The metronome moves into slice 1.
    - Without a structure, phrases are counted from beat 1, not beat 0.
    - The keys are as in §9.
  - ROADMAP M2: the view resolves cue positions; imports do not convert them.
- **Shipping before ADR-063:** accepted (§5).
- **Amended by ADR-069 (beat grids at rekordbox precision), 2026-12-20:** §2 (units: the anchor is nanoseconds and the tempo billionths of a BPM in the model, `nano_bpm` arrives now in place of the reserved `micro_bpm`), §7 (grids compare in fine units) and §8 (the wire carries the fine fields beside the legacy ones; the stick reader hands over every beat, not anchors).
- **Amended by #250 (loops, docs/design/250-first-usable-release.md), 2026-12-28:** §3: a user loop is a `CueOnBeat` with `loop_beats`; a hot loop holds its slot; `seen` compares a loop's end.
- **Amended by #250 C4 (rekordbox's cues become yours, docs/design/250-c4-adopt-cues.md, Joakim's answers in Ludwig 1701), 2026-12-28:** §3: adopting and reverting cues, the `offset_ms` and `loop_end_offset_ms` of a `CueOnBeat`, and one order of the shown cues; §5: an import leaves an adopted track's cues alone.
- **Amended by #250 (phrase anchor, docs/design/250-phrase-anchor.md, Joakim's choices in Ludwig 1702), 2026-12-29:** §1: an import's beat 1 is the bar rekordbox's first beat sits in (rule A); one rule of what is in the track, a beat less than 0.75 ms before 0 included. §7: rekordbox does carry a phrase phase (`Battito`), so a rekordbox grid that differs only in beat 1, by whole bars, is re-read (`BarOne`) by the input of its own method; a user grid is left alone. §8: the XML's `Inizio` is the first beat the format can list, with its place in the bar as `Battito` (#307).
- **Amended by #305 S1 (your own phrases, docs/design/305-s1-phrase-starts.md, Joakim's answers in Ludwig 1849, 1854 and 1855), 2026-12-29:** §3: the user's typed phrase starts are lattice indices in one `Sections` fact, edited by place, remove and tail with their own compare-and-set; §6: they are part of the editor's state, so `u`/`U` walk them in the one history.
- **Amended by #308 (MDMA's stick round trip), 2026-12-29:** §8: the PQTZ lists the lattice's beats from the first one the format can list, with their places, not a constant grid from the first bar start.

## Context

- ADR-067 needs positions that survive a grid fix, and grid edits that are whole values from one source.
- **Today:**
  - A grid is one constant-tempo anchor, with tempo in hundredths of a BPM.
  - Cues are `position_ms`.
  - The projection shows the latest grid from any source.
- **What rekordbox gives:** whole milliseconds and constant tempo. Variable-tempo imports are already refused.

## Decision

### 1. The grid value

`BeatGrid { first_beat_ms: i32, bpm: hundredths, beats_per_bar: u8, beat_one: i32, method? }`

- **Lattice.** Beat k is at `first_beat_ms + k·period`. `first_beat_ms` is beat 0 and may be negative.
- **`beat_one`** is the lattice index of a bar's beat 1. Absent means 0. Bars and phrases are counted from it.
- **An import's beat 1 (#250, rule A, 2026-12-29).** Rekordbox's bar 1 is the bar its first beat sits in, by that beat's `Battito` (the XML's first `TEMPO`, or the first beat a stick's `PQTZ` lists): `beat_one = first_listed_index − (bar_position − 1)`, one rule for both readers (`rekordbox_xml::xml::bar_one_index`). A stick counts it in the bars of its run (from its first beat with a tempo): a first beat whose own place disagrees with them still sits in one of them, and the grid stays constant. Beat 0 is unchanged (the first anchor, or the stick's first downbeat), so no `CueOnBeat` index moves. Beat 1 may lie before 0 ms: Gloria's first beat is at 461 ms on `Battito` 2 at 130 BPM, so bar 1 starts at −0.54 ms. Before, beat 1 was the first downbeat at or after the first beat, which put every phrase line a bar late on most tracks.
- **What is in the track: one rule (`BeatGrid::first_beat_in_track`).** A beat is in the track when it is at or after 0 ms, or less than `BEAT_TOLERANCE_NS` (0.75 ms) before it: within rekordbox's own rounding it is the track's first beat, and it shows at 0. Lines (`BeatGrid::lines`: beats, bars, phrases) and cue placement (`nearest_beat_on_track`) both follow it, so on Gloria a cue set at 0 ms is on bar 1, at 0. A format lists whole ms from 0, so what an export names starts at the first beat it can list (`first_listed_beat`: that beat, or the next one when it rounds below 0), as rekordbox's own PQTZ does (Gloria: 461 ms).
- **Display.** n = k − beat_one, bar = ⌊n / bpb⌋ + 1, beat = n mod bpb + 1. Before beat 1, bars are 0 or negative.
- **Constant tempo only.** A tempo map is a different value type. Imports keep refusing variable tempo.

### 2. Units

- **Time:** whole milliseconds (rekordbox's precision). A grid shift is 1 ms.
- **Tempo:** hundredths of a BPM.
  - ~~Micro-BPM (key `micro_bpm`) arrives with the ×2/÷2 buttons (halving 127.33 is not exact in hundredths) or with the ADR-063 compaction, whichever comes first.~~ Superseded by ADR-069: `nano_bpm` (not `micro_bpm`: the measured strip widths need billionths) and `first_beat_ns` are on the wire, beside the legacy fields, for grids at rekordbox precision.
- No floats in the model or on the wire.

### 3. Positions

- **Positions MDMA writes are lattice indices:** user cues, phrase starts, the load cue. A user cue is one `CueOnBeat { beat, kind, label, index }` fact written as the user's (C1: hot cues A to H; older readers skip the unknown attribute, ADR-053). It is shown at the shown grid's time for that beat, so it follows its beat through every grid edit and undo.
- **A cue is placed by audio time and snapped to the grid shown at the write.** One request, `EditUserCue { edit, position_ms, seen }`, carries the cursor's ms and what to do (`CueEdit`: a hot cue in a `HotSlot` A to H, a memory cue, or a delete of a `DeleteTarget`: the beat, the memory cue, or a hot slot); the node picks the nearest beat of the shown grid that is not before the track and writes that beat's lattice index. A slot past H is refused when the request is read (HTTP 422).
- **User wins per hot slot.** A user cue in a hot slot is the only cue shown there: another source's claim of the slot stays in the log and is hidden by the projection, so each slot shows one cue. Memory cues are never hidden. An import's restatement (§5) still states the hidden claim: a re-import of the stick that gave it finds the claim live and current and writes nothing.
- **One compare-and-set for every write: a write compares what it was computed from with what the node shows now** (§5, §6). A grid edit is computed from the grid (`expect`), a cue edit from the cues (`seen`), and an undo or redo from both. For a cue edit: `seen`, the cues the client shows, must equal the cues the node shows now, as a multiset of (position, kind, index, label); a loop's kind holds its length, so its end is compared too (#250: the client echoes `end_ms`). A mismatch is `CueChanged` (HTTP 409 `cue_changed`) with what shows now and nothing is written. This mirrors the whole-grid compare, needs no beat filter and also catches a grid moved under the client (its cues show elsewhere). One planner, `plan_user_cue`, decides every edit; the one `write_user_edit` writes it.
- **Hot:** setting a slot asserts the new cue and then retracts the user's old one, as two ACID writes projected together (not atomic). A cut between them leaves two live user cues in the slot; the newer one shows, and the next set or delete retracts both, so it fails safe. A cue that is already there writes nothing.
- **Memory and delete (ADR-067 C2).** `memory` asserts a user `CueOnBeat` of kind Memory (no slot, so every one shows) on the snapped beat; one the user already has there writes nothing. `delete` names what it deletes (ADR-067 §9, the `d` prefix), by what shows: target `beat` (`dd`) retracts every cue of the user's on that beat, hot or memory; `memory` (`dm`) the user's memory cues and loops on it; `{"hot": slot}` (`dA` to `dH`) the user's cue in that slot wherever it is (the position is irrelevant; it is still checked against `seen`). With each hot cue the user's other live cues of its slot go too (so a cut set cannot resurrect a hidden older cue). Another source's cue is not theirs to delete (overriding imported cues is C4), so a rekordbox claim a deleted hot cue hid shows again; a target with no cue of the user's is refused (`NoCueHere`, HTTP 422 `no_cue_here`). One request, one planner arm, one console op `{"op": "delete", "target": "beat" | "memory" | {"hot": 0}}` (`target` defaults to `beat`); one ACID batch, so one `u`. A deleted cue is put back by `u` (§6), or by setting it again. A re-import leaves user cues alone: they are no claim of rekordbox's.
- **Adopting the cues (#250 C4).** The user may make the cues that show their own, per track (`AdoptCues { seen }`, console `{"op": "adopt"}`). Every cue that shows and is not the user's is copied as a user `CueOnBeat` on the nearest beat of the shown grid (not before the track), with `offset_ms`, its distance from that beat, and for a loop the beats to the one nearest its end (at least one) and `loop_end_offset_ms`, what its end is off that beat beyond `offset_ms`. Both offsets are 0, and absent on the wire, for a cue set by hand. A copy equal to a live cue of the user's is not written. A `CuesAdopted { from, at }` marker is written as the user's in the same batch, first; `from` is the copied cues' claimant, so only cues rekordbox claims are adopted. So:
  - **One owner.** While the user's marker is live only the user's cues show; the projection derives `CueOwner` (`imported` while any cue that shows is another source's, else `user`, with `from` and `at` while adopted) and every grid and cue answer, and the timeline, carry it.
  - **Nothing moves.** An adopted cue shows at the shown grid's time for its beat plus its offsets, which is where it showed: the cues before and after are the same, to the ms, and so are the CDJ and XML exports. From then on the cues follow their beats through grid edits, as every user cue does. One exception: two cues of one hot slot (two rekordbox copies of the track claim it, and both show) cannot both be the user's, as a user's slot holds one cue. The earlier one keeps the slot and the later one is adopted as a memory cue (or loop), which is what the CDJ export already writes for it (`pioneer_export`'s `map_cues`): the stick does not change, the shown cue and the XML say memory instead of hot for it.
  - **Shown in one order, each cue once.** The shown cues are sorted by time, then memory before hot before loop (shorter first), slot and label, whoever claims them, so the same cues are one list (and one export) before and after an adoption. A cue that two claim alike (the user's `mm` where rekordbox has the same unlabelled memory cue) shows once, as the user's.
  - **A cue deleted after it stays gone**, rekordbox's claim of it included: the claim stays in the log as the record of origin, and does not show.
  - **The history.** The adoption is one batch, so one state of the editor history (§6): `u` retracts the marker and the copies, and rekordbox's cues show again. The marker is part of the editor's state.
  - **Revert** (`RevertCues { seen }`, console `{"op": "revert"}`): the user's cues go back to the editor state just before the adoption (the state of the history before the first one the live marker is in), and the marker goes, so rekordbox's cues show again; the grid stays as it is. The copies and every cue edit since go, and a cue the user set before the adoption is there again, also one deleted since. It is written as a step of the history is (§6): one state when it only retracts, which is the usual case; one that must also put a cue back is an assert and a retract, the deferred follow-up of §6. `u` takes it back.
  - **Compare-and-set** as for any cue write: `seen` (`CueChanged`, 409 `cue_changed`). Refused as well: `NoGrid` (422 `no_grid`), `NothingToAdopt` when every cue that shows is the user's (422 `nothing_to_adopt`), `NotRekordbox` when a cue to adopt is not claimed by rekordbox (422 `not_rekordbox`), `NotAdopted` for a revert without a live marker (422 `not_adopted`).
  - **A merge does not carry the marker** (dedup skips `CuesAdopted` as it skips `CueOnBeat`): without its cues it would hide the survivor's imported ones.
  - The stick a cue came from is not recorded: no fact holds it.
- **Phrase starts (#305).** The user's phrase starts are lattice indices too, each with its type, in one `Sections` fact written whole as the user's (assert the new, retract the old; the latest live one shows). They are shown at the shown grid's time for their beat, so they follow their beats through every grid edit and undo, as cues do. One request, `EditSections { edit, expect, sections }`, at the beat of the shown grid nearest `position_ms` (not before the track), planned by `plan_sections` and written by the one `write_user_edit`:
  - `Place { position_ms, kind }`: a start of `kind` on the first beat of the cursor's bar, or on the track's first beat when that bar starts before the track (the one rule of what is in the track, §1, which `Tail` keeps to as well); one there already takes the kind (the same kind writes nothing).
  - `Remove { position_ms }`: the start of the cursor's phrase goes; `NoPhrase` (422 `no_phrase`) before the first start.
  - `Tail { position_ms, bars }`: the next start after the cursor moves by the bars; `NoNextStart` (422 `no_next_start`) when there is none, `WouldCross` (422 `would_cross`) when it would land on or past the start after it, on or before the start before it, or out of the track, `NoLength` (422 `no_length`) when the library does not know the track's length.
  - Checked first, in this order: `NoGrid` (422 `no_grid`), `expect` the grid (`GridChanged`, 409 `grid_changed`), then `sections`, the sections the client shows as `[{beat, kind}]` (`[]` for none), compared beats and kinds (`SectionsChanged`, 409 `sections_changed`); a step (`StepUserGrid`) compares them the same way. A stale-write refusal carries what shows now (one `ShownNow`: grid, author, cues, owner and sections).
  - Every grid, cue and sections answer, and the timeline, carry `sections: [{beat, at_ms, kind}]`, and `phrases_ms` carries the guides of ADR-067 §5. `at_ms` is where the start's guide is (`BeatGrid::position_ms`: in the track at its time, within the tolerance before 0 ms at 0), and signed for a start before the track, as `first_beat_ms` is. A merge does not carry them (dedup skips `Sections`, as `CueOnBeat`), and an import never touches them.
- **A merge does not carry user cues.** A beat indexes the grid of the copy it was set on, so a cue carried to a survivor with another grid would land at the wrong time (and, stamped at the merge, would win the slot over the survivor's own). `CueOnBeat` is skipped by dedup; translating cues across copies is issue #242.
- **Imported positions stay in their claimant's terms.** A rekordbox cue stays in ms, so the claim remains what rekordbox said.
- **The view resolves them,** in `library_projection` only. An ms cue resolves through its claimant's grid:
  - k = the nearest beat, o = the offset from it.
  - It is shown at `shown.beat_ms(k) + o`.
  - This is exact when the shown grid equals the claimant's grid.
  - A cue whose claimant has no grid stays at its ms.
- **The claimant** of a cue is its first asserter: the source of the first live assertion of that exact cue value. A later source stating the same value does not take it over. The claimant's grid is the latest live grid asserted by that same source (same tool and origin kind, any version), not any grid of the same author kind.
- **Index alignment (invariant).** Beats are matched by lattice index k, not by time or bar phase. A shown grid made from the claimant's by a nudge or by moving beat 1 keeps the index base, so k names the same musical beat. A grid re-based onto another anchor (the same lattice, anchor n beats later) moves every cue by n whole beats. Every grid edit of §4 must keep the index base.
- **Clamping.** A resolved position is clamped at 0 ms. It is not clamped at the end of the track. A loop's start is clamped like any cue and its length is kept. Cues may collapse onto 0.
- JS never resolves positions.

### 4. Edits

Each edit is a pure function on `music_primitives::BeatGrid`.

| Edit | Key | Effect |
|---|---|---|
| Bar start here | b | `beat_one` moves to the index ≡ cursor (mod bpb) nearest to it, at most bpb/2 away. No beat moves. |
| Phrase start here | p | `beat_one = cursor`. |
| Nudge Δ ms | h/l | `first_beat_ms += Δ`. Positions move with their beat. |
| ×2 / ÷2 | buttons only | After slice 4. Positions are rewritten as User cue claims in the same batch. |

### 5. Writing an edit

- **An edit writes the whole new grid as the User claim.** No delta facts.
  - Legacy logs: assert `BeatGrid` with origin User, then retract the previous user grid (two ACID writes projected together, not atomic; see §6 for a write cut between them).
  - Claim logs: `BeatGridByUser`.
- **Compare-and-set.** The write names the grid it expects (the rule is in §3: a write compares what it was computed from with what the node shows now). A mismatch is `GridChanged`, 409 (never 200).
- **Revert** (R) retracts the User claim, and the view falls back to the next grid.
- **Until ADR-063 R1:**
  - The shown grid is the latest surviving one.
  - A rekordbox import does a 3-way merge and keeps an MDMA edit unless rekordbox changed too. If both changed (`EditedInBoth`), rekordbox wins and the import reports it.
- **An import leaves an adopted track's cues alone (#250 C4).** On a track whose cues the user adopted (a live `CuesAdopted`), an import neither restates nor retracts rekordbox's cue claims, and reports "kept MDMA cues": MDMA's cues are what is exported, and rekordbox's later changes are not taken in. The rule below holds for every other track. A named exception to ADR-063 §4.4.
- **An import restates rekordbox's cue claims.** A rekordbox cue (raw, as claimed) that the import no longer states is retracted, as the rekordbox source, and listed. Without it, a new rekordbox grid would become the claimant grid of the old cues and slide them back to their raw positions. Cues of other sources (user, MDMA) are never touched. Every cue the import's copies state is restated: hot cues A to H are all user-editable, so all slots are stated, and a rekordbox claim in any slot that the input no longer carries is retracted.
  - A claim is stated by an incoming cue of the same kind, slot and label (an unlabelled incoming cue matches any label). It is at the same raw position when the import writes the grid, else at the same place where the library shows it, or where it would show as rekordbox's own claim.
  - A library track can have several rekordbox copies. A cue any copy states stays. A copy whose cues could not be read (a stick track with a missing or unreadable analysis file) states nothing, not even that there are none; with no copy stating its cues, nothing is retracted.

### 6. Undo and history

- Every edit is a fact on the node at once.
- **u/U undo and redo** by reading the user's previous editor states from the node, so undo survives a reload and works across devices.
- **One editor history over grids and cues (ADR-067 C3a).** A state is what the user's editing holds: the user grid (`None` for "no user grid") and the user's cues that show (each `CueOnBeat` as stored: every memory cue, and the one that shows in each hot slot). A grid edit, a hot cue, a memory cue and a delete are all edits in the same history, so `u` walks them back in the order they were made.
- **An undo is a new forward write.** The history stays in the log. For cues it asserts the cues the target state holds and are not live, and retracts the live ones it does not hold (a hidden older cue shows again once the one over it is retracted).
- **The history is the editor states the log held, in order.** The node folds it with the track (`editor_states`): the state live after the facts of each write that changed it (a user `BeatGrid` or a user `CueOnBeat`, assert or retract). An edit writes the new fact first and then retracts the old one, so one edit is one state: a cue a newer one hides in its slot is not held, which is what makes a moved hot cue one state. A plain edit is derived from the facts and needs no mark.
- **One batch is one state, and the batch stamp is the identity of a write.** One ACID batch shares one stamp and stamps strictly increase across batches (ADR-001 amendment (b)), so the fold reads the facts of one stamp as one state (`EditorState.at`; the bulk fold and the incremental one both see the stamp). A delete of a hot and a memory cue on one beat, or of a cue and its hidden mate, is one retract batch and so one state: one `u` restores both, one `U` deletes both. Every write (an edit, an undo, a redo) is one state; a step's mark relabels it. A write is up to three batches (the asserts, the retracts, the mark). A history written before stamps were per batch has a stamp per fact and is read state by state, as before.
- **Follow-up, deferred:** one mixed ACID batch per `write_user_edit` (asserts, retracts and mark together) would make "one write is one state" exact instead of depending on the order of three batches. It needs a protocol change (a batch that asserts and retracts), so it is not done here.
- **An undo or a redo is marked in the log.** After the facts (grid and cues) of the step, the node writes one `UserGridStep { step, at }` event on the track (`step` is `undo` or `redo`; as the user's source; never retracted by an edit, and a merge retires it with the loser's other facts; only an assert of a mark counts for the history). It is written last: a write cut before the mark reads as an edit, which fails safe. Nothing is marked when the step writes no fact. An older reader sees an unknown attribute (ADR-053).
- **The cursor is read from the marks, never guessed from the editor states.** Each state of the history is an edit unless the mark that follows it says otherwise. Start from "no user grid, no cues". An edit is a new state and clears what could be redone. A marked undo leaves the current state redoable. A marked redo takes the next redoable state back. So `u` writes the earlier state (a revert of the grid when it holds no user grid) and `U` writes the redoable one, and a reload or another device reads the same cursor.
- **Phrase starts are part of the state (#305).** The editor's state also holds the user's live `Sections` (none for no starts), and the fold listens to `Sections` facts as to grids and cues, so a place, a remove or a push (one batch) is one state, `u` takes it back and `U` makes it again, in order with grid and cue edits. A step writes the target state's sections as an edit writes them, and compares them too: `StepUserGrid` carries `sections` as `[{beat, kind}]` (`[]` or absent is none, as from an older client), checked after `seen` (`SectionsChanged`). Y (the cue revert) and a grid revert leave the starts.
- **The wire is unchanged for the facts:** the mark keeps its name (`UserGridStep`, `StepUserGrid`), though it now marks a step of the editor's history.
- **Compare-and-set as for any write** (§3): a step is computed from the grid and the cues, so `StepUserGrid { step, expect, seen }` compares both. `expect` is the grid the editor shows and `seen` the cues. It answers `GridChanged` first, then `CueChanged`, then `NothingToUndo` or `NothingToRedo` at an end; nothing is written on a mismatch. The console maps them to 409 `grid_changed`, 409 `cue_changed`, and 422 `nothing_to_undo` and `nothing_to_redo`. `seen` is not on `SetUserGrid` (shipped in V2): a grid edit is computed from the grid only.
- **States are compared without the grid's method**, as an edit writes it, so an older User-tagged import that carries a method is the same state as the grid written from it.
- **A rekordbox import adds no state and takes no mark.** It writes and retracts as the rekordbox source, which cannot cancel a user grid, so it never pushes a "no user grid" state.
- **A write cut between its assert and its retract** leaves two user grids (or two user cues of a slot) live. The new one shows and is one state; the next edit or undo retracts the other.
- **A history written before the marks reads as edits.** No inference is kept for it: each state is an edit, so `u` walks back through them one by one (including the "no user grid" states that logs written retract-first show between two edits).
- **Editing back is an edit.** States A, A+1, A+2, A+1 (`l l h`) are four edits: `u` goes to A+2 and then A+1, and `U` goes forward again. A revert is an edit too, and `u` takes it back.
- **The mark is an event on the track, not a field of the grid or a cue.** A step that only retracts (a revert's undo, an undo of a set cue) has nothing to carry it, and the grid also goes out over IPC and in exports. The log has no fact ids to refer to, so the mark follows the facts it marks.
- Fact-log compaction will limit undo depth later (#178, "gone gone" purge). It drops the `UserGridStep` lines (ADR-063 §7.3), so the undo history restarts at the live editor state (grid and cues).

### 7. Comparing grids

- **Grids compare by lattice, not by field.** There are two relations:
  - **Strict (same lattice):** the same tempo and bar length, and beat 1 at the same time (so the same phrases). Uses: compare-and-set (§5) and "edited in MDMA".
  - **Bar phase:** the same beats and bars at the incoming precision, whichever bar each counts as beat 1 (beat 1 of one is a bar start of the other). Uses: import "unchanged", the MDMA-stick roundtrip (0 facts), and rekordbox's own copies of a track. ~~Rekordbox carries no phrase phase, so the roundtrip cannot tell beat 1 from beat 1 plus whole bars.~~
- ~~**Consequence:** a rekordbox beat 1 moved by whole bars reads as unchanged on import.~~ A beat 1 moved by a part of a bar is a change.
- **Amended (#250, 2026-12-29): rekordbox carries a phrase phase.** The new fact is `Battito`: rekordbox's bar 1 is the bar of its first beat (§1). So the bar-phase relation no longer decides alone:
  - **`BarOne`.** When rekordbox's grid is the one shown, and the incoming grid has the same beats and bars, the same beat 0 (`beat_base_shift` 0), and beat 1 on another bar, the import writes it as a re-read of rekordbox (not an edit in rekordbox), and retracts the old one. The beats stay, so cues on beats stay, an adopted track's too.
  - **Only by the input of the stored grid's method:** a stick re-reads a stick's grid, an XML an XML's. MDMA's exports before #307 named bar 1 differently in the two formats, so a grid of the other method is left as it is; otherwise an XML and a stick import of one grid would take turns rewriting it.
  - It is idempotent (the next import finds the same lattice, so it writes nothing), and counted: in the import report (`of which N with bar 1 re-read`, with a `bar 1 re-read` reason on each grid line), and in the grids-only re-read as the `BarOne` case (`N with bar 1 re-read`). A dry run counts it and writes nothing.
  - A user grid shown above rekordbox's is never replaced or hidden by it: the user's bar 1 is the user's (`p` moves it). Such a track reads as unchanged.
  - A grid numbered from another beat 0 (the same bars anchored elsewhere, #304) is not re-read, since its cues on beats would move: it reads as unchanged, and is counted (`N with bar 1 left late (beat base differs)`) until #304 is done.
- **Exports and the read-back (#307).** The XML names the first beat it can list with its place in the shown grid's bars as `Battito`, as rekordbox's own XML does, so it reads back by rule A with the bars, and with bar 1 when bar 1 is the bar the track starts in. Read back, the incoming grid is compared where it is anchored (its beat 0 is a stored beat at that very ms, and its beat 1 a stored bar start, counted in beats), so the export's whole-ms `Inizio` is not rounded twice.
- Cues compare by resolved position.

### 8. Wire and exports

- **Wire:**
  - `first_beat_ms` becomes signed, under the same key.
  - `beat_one` is skipped when 0.
  - Legacy lines read and write byte-identical.
  - Old readers drop negative anchors.
  - **Gate:** the Mac CLI is upgraded together with prod.
  - **Click on the wire:** an older mdma-audio refuses a whole Load whose click has a negative anchor. This path only exists within one node/release.
- **Exports** (PQTZ, XML) write the shown lattice:
  - PQTZ (the CDJ stick): ~~the first bar start (counted from `beat_one`) at or after 0 ms, as the lattice has it, taken from the lattice's own beats on either side of beat 0; cdj-media fills the beats before it.~~ every beat, as rekordbox lists them (#308): from the first beat the format can list (`first_listed_beat`), each at the lattice's own whole ms with its place in the bar (`BeatGrid::listed_beats`), until the end of the track, handed to cdj-media as `Grid::Beats`. A constant grid from the whole-ms bar start was rounded twice, and cdj-media counted a beat a fraction of a ms before 0 onto 0 ms (Gloria: a beat at 0 ms on bar position 1), so the stick read back as another grid. A legacy grid whose anchor is its first bar start in the track lists the same bytes as before. A legacy grid whose first bar start is another beat may move a beat by 1 ms, to the lattice's own rounding. A fine grid whose tempo is not whole hundredths of a BPM changes most: the constant grid ran at the rounded tempo and drifted from the lattice, up to about 14 ms over 6 minutes at 130 BPM (half a hundredth over some 780 beats); the listed beats follow the lattice and do not drift. A track too short for any beat keeps the constant grid, so its row keeps the grid's tempo (cdj-media 0.5.0 gives an empty beat list the tempo 0). A stick exported before this change still reads back as another grid (#309).
  - XML: ~~`Inizio` is that same bar start, with `Battito` 1.~~ `Inizio` is the first beat the format can list, with `Battito` its place in the bar (#307, §7).
  - **Pre-V3 stick-form grids (`LegacyStickRebuild`).** An import before V3 rebuilt a stick's downbeat from the stick's first beat (`F + round(n · beat length)`), and stored that. A real stick rounds every beat to whole ms on its own, so its own downbeat can be 1 ms from that. The reader anchors at the stick's own downbeat and also carries the first beat it saw. An incoming stick grid equals a stored grid if either its own downbeat or the rebuilt one matches at the stick precision. One rule, for the library's grid and the last import's alike, so an unchanged old stick is "unchanged" and a user's edit is not lost. A user grid that lands exactly on the stick's own downbeat (a nudge of the 1 ms the rebuild is off by) is the stick's grid, so it reads as "unchanged". Remove it when ADR-063 compaction has dropped those stored forms.
  - Both name the downbeat in the ms the lattice has it. Rebuilt from an earlier beat it can be 1 ms off (whole-ms rounding of half-ms beats). The stick reader anchors at the stick's first downbeat, so the import compares the very ms that was written.
  - Cues at their resolved ms.
  - cdj-media owns the formats.

### 9. Metronome and keys

- **Metronome:**
  - The click is mixed on the node into the editor preview only, sample-aligned at the track's rate.
  - No latency offset.
  - Bar starts (from `beat_one` on) are accented.
  - Each grid shift restarts the playing preview from the cursor (accepted).
- **Keys (editor):**
  - c toggles the metronome (normal mode).
  - T is grid mode until Esc; t is grid mode for one action.
  - In grid mode: h/l shift 1 ms and H/L 10 ms (counts multiply, e.g. `10l`, `5L` = 50 ms), b bar start, p phrase start, R revert.
  - u/U undo and redo.
  - +/- stay zoom.

## Slices (usable vehicles)

| Slice | What |
|---|---|
| V1a | Readout: bar.beat, BPM, source; a beat-1 marker. |
| V1b | Metronome. |
| V2 | Shift the grid in ms and keep it; revert. |
| V3 | b / p. |
| V4 | Cues follow their beat; a ½-beat shift button (dropped again: ADR-067 §9, editor slice 1; H/L nudge 10 ms instead). |
| V5 | Undo and redo from the node. |
| V6 | ×2 / ÷2 buttons, after ADR-067 slice 4. |

## Alternatives considered

- **Re-anchor beat 0 on a bar fix.** Rejected: it rewrites every position stored as an index.
- **Convert imported cue ms to beats at import.** Rejected: the claim would stop being what rekordbox said.
- **A level exponent for ×2/÷2.** Rejected.
- **Delta edit facts.** Rejected: grids are whole, from one source.
- **Page-local or localStorage undo.** Rejected: lost on reload, and stale across tabs and the CLI.

## Open questions

None.
