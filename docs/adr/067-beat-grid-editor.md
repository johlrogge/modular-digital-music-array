# ADR-067: The beat grid editor: positions on beats, phrases as structure, cues by hand and by pattern

## Status

Accepted, 2026-12-16 (product model, decided by Joakim in a brainstorm). Amended 2026-12-28 (§9: hot cue slots are capitals after every prefix, and `ml` likes; Joakim decided, Ludwig 1688). Amended 2026-12-28 by #250 C4 (rekordbox's cues become yours, docs/design/250-c4-adopt-cues.md, Joakim's answers in Ludwig 1701): §3 the off-beat offset exists, for adopted cues; §9 the adopt offer and the revert key, `y` and `Y`; open question 4 is answered.

Amended 2026-12-29 by #305 S1 (your own phrases, docs/design/305-s1-phrase-starts.md, Joakim's answers in Ludwig 1718, 1849, 1854 and 1855): §5 the user's typed phrase starts are the phrases, the 16-bar guides, and place, remove, `>`/`<`; §6 phrase jumps follow the guides.

- **Priority:** above every open issue (#221 rekordbox export date in the plan, #222 console extension JS tests in the baseline, #223 USB copy inbox-name error, #224 stick drop reads as cancelled, #225 same-named stick playlists). ROADMAP Priority 20 M4 and the structure half of M9, moved first.
- **Builds on:** ADR-054 (spectrum and display profiles), ADR-063 (per-source claims), ADR-057 (rekordbox stick import), ADR-031 (preview hold and seek), ADR-040 (JS views, Rust view models), ADR-045 (CDJ stick export), ADR-056 (tests in memory).
- **Split:**
  - This ADR is the product model.
  - [ADR-059](059-musical-time.md) (musical time, written, accepted) holds the value formats and the position encoding. It is needed before slice 2.
  - ADR-061 (reserved) keeps set roles only; track structure moves here.

## Context

- **How Joakim sets cues.** He finds where the intro ends and the buildup starts (the multicoloured waveform helps), jumps 16 bars back and cues there. He cues the starts of buildup, drop, outro and other parts.
- **Where grids go wrong.** Often on beat 1, rarely on tempo.
  - Hypnotic techno and dub have double kicks, and the analysis picks the wrong one of the pair.
  - Breakbeat is hard even by ear.
  - His fix: find an obvious start of some phrase, mark that beat as a bar start, count from it.
  - Half/double is fixed by re-analysing with another BPM range.
- **What rekordbox gives.** It only skips n beats. He wants phrase jumps.
- **What exists today:**
  - The preview overview drew every bar line. Fixed in develop (654e71a7): it draws phrase lines, from `BeatGrid::lines`.
  - No waveform is stored (ADR-054 is designed, W1–W7 unbuilt).
  - A grid is one constant-tempo anchor (`music_primitives::BeatGrid`, signed beat numbers before the anchor).
  - Cues are `position_ms`.
  - The projection shows the latest grid from any source (ADR-063 is not built).
  - Rekordbox phrase analysis is readable through cdj-media 0.5 and is not imported.

## Decision

### 1. Where: a mode in the web console

The editor is a mode on one track. It is entered from a selected row in any list (a key on the row, plus the track menu). Esc leaves it, and that track is the selected row in the list you came from. Esc first leaves a sub-mode or clears a pending count, and never closes the player.

### 2. Two views

- **The scrolling view** (zoomed in): the multicoloured ADR-054 waveform, beat lines, stronger bar lines, phrase lines, cues and the playhead. Zoomable. The view is centred on the cursor, and while a preview plays on the playhead (the track scrolls continuously under it; the cursor is then drawn where it is, when in the window). The playhead is predicted locally from the node's last reported position and its arrival time, run on by wall-clock time at the playback rate; each new node position is eased in (small drift closes within about 150 ms, no visible jump), and a big difference (seek, restart) snaps. Pause and stop end the prediction.
- **The overview** (whole track): the zoomed-out waveform, phrase lines and cue markers only, never beats or bars. The playhead, the visible window marked, click to seek.
- Every line comes from the node (`BeatGrid::lines`, "every n beats from the anchor"). The browser draws what it is given.
- The scroll is snapped to whole device pixels once, and every element (waveform pages, grid lines, cues, cursor, playhead, beat 1) is placed relative to it: pages are blitted on a pixel and every line is snapped by its own centre, so as the view scrolls nothing changes its distance to anything else by a pixel (lines of different widths do not wobble against each other or against the waveform).

### 3. Positions sit on beats

Cues, the load cue and phrase starts are beats, never times or samples. The grid is mathematical and extends backwards: audio before beat 1 is on negative beats.

A cue belongs to a beat, not to a beat number:

- **Nudging the grid phase or tempo** moves every beat, and the cue moves in time with its beat. This is wanted: for example the wrong kick of a dub double kick gets fixed.
- **Setting the bar start** ("this beat is 1") moves no beat. The cue stays on the same sound although its number changes.
- **Doubling** keeps cues on their beats. **Halving** removes half the beats; a cue on a removed beat snaps to the nearest remaining one.

ADR-059 must store positions so they survive renumbering.

**Off-beat cues:** set by hand, quantized only, for now. Research found vocal pickups before beat 1 and finger drumming; neither is in Joakim's workflow. The ±ms offset exists for adopted cues (#250 C4, ADR-059 §3): `CueOnBeat.offset_ms` (default 0, absent on the wire; old facts read unchanged), and for a loop `loop_end_offset_ms`. An imported cue that is adopted goes to the nearest beat and keeps its offset, so it shows, and is exported, exactly where it was, and from then on follows its beat.

### 4. Grids: whole from one source, never mixed

(ADR-057, ADR-063.)

- An edit is a `BeatGridByUser` claim of the whole grid. MDMA edits win by tier.
- A later rekordbox import keeps its own claim and reports "kept MDMA edit". "Revert to rekordbox" retracts the user claim.
- **Edit operations:** mark this beat as bar start; mark this beat as phrase start; half/double; nudge phase; fine tempo (ADR-059).
- Re-analysis with another BPM range comes with aubio (M7).
- Editing by ear is valid. Import fidelity is not by ear: imported grids equal rekordbox's.

### 5. Structure: phrases

- **Model.** A sequence of non-overlapping phrases. Each is a start beat plus a block, and lasts until the next one starts.
- **Blocks** (genre-free, for electronic music now; hip hop, pop and rock later): Intro, Buildup, Breakdown, Drop, Main, Break, Outro. A closed list that only grows.
- **Phrase size.** The usual size per track: 16 bars by default, 32 as a preset.
- **Entry.** Set the phrase size; pick a position and name the phrase that starts there; name the phrases before and after. Lengthening or shortening a block shifts every later block (head to tail).
- **Rekordbox prefill.** Rekordbox phrase analysis prefills a draft:

  | Rekordbox | MDMA |
  |---|---|
  | Up | Buildup |
  | Down | Breakdown |
  | Chorus | Drop or Main |
  | Bridge | Break |
  | Intro, Outro | as is |
  | Verse | unnamed |

  The draft is a `…ByRekordbox` claim; accepting it writes the user claim. cdj-media reads the analysis (MDMA never parses ANLZ). The mapping lives in `rekordbox_import`.
- **Proposed storage.** One value per claimant (the ordered phrases): latest within a claimant, tiered across claimants. Folded only in `library_projection`.
- **Your own phrases (#305 S1, 2026-12-29; Joakim, Ludwig 1854 and 1855).** This replaces the draft storage above for the user's phrases:
  - **The user's starts are the real phrases.** A phrase runs from its start to the next start or the end of the track; there is no end marker (1718). The bars before the first start are undefined. Bar 1 (beat 1, `p`) has nothing to do with phrases: a phrase may start on any bar, before bar 1 too.
  - **Each start has a type**, one of the blocks above: Intro, Buildup, Breakdown, Drop, Main, Break, Outro. It is required. Its colour belongs to the type and is the page's, never stored. The editor's letters for them may still change; the names would not.
  - **The fact.** One `Sections` fact per track, written as the user's: an ordered, non-empty map from a lattice index (a beat, as a `CueOnBeat`'s) to a section with its kind. Wire `{"t":"Sections","v":[{"beat":272,"kind":"drop"},…]}`; an empty, repeated or unsorted list, or a section without a known kind, is refused when read, and no starts is the retract. It is written whole, the old one retracted, and the latest live one shows. A start sits on its beat as a cue does, so a nudge moves it; `p`/`tp` move only bar 1. A merge does not carry it (#242), a rekordbox import never touches it, and it is not exported: the starts are markers that cues exported to a stick hang on (1849).
  - **Guides** (`music_primitives::Phrasing`, `BeatGrid::phrases`, the timeline's `phrases_ms`): one at each start, then every 16 bars from it until the next start; before the first start, every 16 bars from bar 1. A guide that falls on a start is that start. With no starts they are exactly the grid's every 16 bars, as before. They are only visual guides: nothing is refused because of them. Beats, bars, the metronome and the exports stay on the lattice.
  - **Edits**, at the cursor (the beat of the shown grid nearest it):
    - **Place** a start of a type on the bar that holds the cursor (on that bar's first beat); a start on that bar already takes the type. On a partial first bar, whose first beat lies before the track, the start goes on the track's first beat instead.
    - **A start is in the track** by the one rule of what is in the track (ADR-059 §1: at or after 0 ms, or less than the beat tolerance before it): place puts it there and `>`/`<` keep it there. A start shows where its guide does: one in the track at its time (within the tolerance before 0 ms, at 0, as Gloria's bar 1), one before the track (a nudge moved it there) at its signed time, never clamped.
    - **Remove** the start of the cursor's phrase; before the first start there is none to remove (`no_phrase`).
    - **`>` and `<`** move the next start after the cursor by a bar; a count multiplies (`4>`). Refused only when it would land on or past the start after it, on or before the start before it, or out of the track (`would_cross`); with no start after the cursor there is nothing to move (`no_next_start`). A start moved onto a 16-bar guide stays a start (1849).
    - Each edit is one state of the editor history, so `u`/`U` walk them with grid and cue edits.
  - **Y and a grid revert leave the starts;** #314 decides for the grid and the starts together.

### 6. Navigation

By beat, bar, phrase and section. Without a structure, a phrase is the phrase size counted from the grid's beat 0. With the user's starts (#305), the phrase jumps (`h`/`l` in the zoomed view, the deck's PgUp/PgDn) follow the lines of §5.

### 7. Cues, by hand and by pattern

- **By hand.** Cues, hot and memory, can be set without any structure, on beats.
- **By pattern.** Explicit cues always win. A user pattern fills the remaining slots, hot and memory cues alike. An example: primary mix points, each followed by an "I'm late" cue 8 bars after it.
- **Pattern output is a projection** in `library_projection`, never stored as cue facts.
- **At stick export:**
  - `--auto-hot-cues=3|8`: CDJ-2000/NXS have A–C, NXS2 has A–D plus a bank E–H, CDJ-3000 has A–H (per its manual).
  - `--auto-memory-cues=N`: the per-player limit is unknown. Forums say 10 on older players. To be measured on Joakim's CDJs.
  - The last setting is remembered per stick.
  - Alternative: apply a pattern in the console, which writes explicit cues to adjust by hand.
- **Load cue.** The CDJ loads at the memory cue nearest the start when memory-cue auto load is on (Pioneer XDJ-R1 documentation; otherwise Auto Cue at −60 dB). So the export writes the load cue as the earliest memory cue, and a pattern never places a memory cue before it.
- **Rekordbox 7.** Its CUE Analysis (auto cues from phrase analysis, learned from about 30 example tracks) is the same idea applied to unreliable phrases. MDMA uses stated patterns.

### 8. Metronome

A toggle in the editor. The click is mixed in on the node at the grid's beats, sample-aligned. Display latency is handled by a per-device offset (proposed).

### 9. Keys

Editor mode only. Nothing leaks to the page; outside the editor nothing changes (1–8 still jump to hot cues, m still likes).

- **Moving: an inside-out ruler on the home row**, left key = earlier. j/k beat back/forward, J/K bar, h/l phrase back/forward, H/L previous/next memory cue.
- **Counts** are digits (`16k` = 16 beats). A count starts with 1–9.
- **Hot cues as vim marks with CDJ letters.** `mA`–`mH` set hot cue A–H, `'A`–`'H` jump, `''` jumps back to where the cursor was before the last jump or pause (one place back for both), `ml` likes (or unlikes) the track, as the page's `m` does.
- **Slots are capitals after every prefix** (2026-12-28, Joakim, Ludwig 1688). A hot cue or hot loop slot is always a capital: `mA`–`mH` set, `'A`–`'H` jump, `dA`–`dH` delete. Lower case after `m`, `'` and `d` is never a slot: it is `mm`, `ml`, `''`, `dd` and `dm`; any other lower-case slot letter (`ma`, `'a`, `da`) does nothing and says "Hot cues are A-H". It replaces the earlier `ma`–`mh` and `'a`–`'h` (uppercase accepted).
- **Listening.** Space starts the preview at the cursor, pauses it in place (the cursor moves to where it paused, so `b`, `p` and `mA`–`mH` act there) and resumes it. Keydown only; no hold behaviour.
- **Structure.** `r` + letter names a block: i Intro, u Buildup, k Breakdown, d Drop, m Main, b Break, o Outro. `<` / `>` pull or push the block tail one bar (counts work).
- **Deleting: `d` is a prefix, like `m`.** `dd` deletes every cue of yours on the cursor's beat, `dm` your memory cue (or loop) there, `dA`–`dH` your hot cue A–H wherever it is, as `'A` jumps to it from anywhere (capitals only; lower case after `d` is `dd` and `dm`, and any other key cancels the prefix, as after `m`). Esc cancels the prefix; a count before `d` is ignored. Imported rekordbox cues are never deleted (C4); one your hot cue hid shows again. Nothing of yours to delete is a refusal ("No hot cue A of yours"). Any delete is one undo step.
- **Whose the cues are** (2026-12-28, #250 C4; Joakim, Ludwig 1701: "a key or a button; opening writes nothing", "a revert key that drops my cue edits"). `y` makes rekordbox's cues yours, the same cues on the same beats ("yours"); the head offers it as a button, "Make these cues yours", while the cues shown are the import's. `Y` goes back to rekordbox's cues (`{"op": "revert"}`): your cues go back to what you had before the adoption, dropping your cue edits since; it asks first, and the head offers it as "Back to rekordbox's cues" while the cues are adopted. Each is one undo step, so `u` takes it back; after the adoption `d` deletes any of the cues. Opening a track writes nothing. The head reads "cues: rekordbox's" or "cues: yours, from rekordbox · 28 Dec". A refused delete of a rekordbox cue says that `y` makes the cues yours. Both keys work in grid mode too (it takes neither), and a count before them is ignored. `y` and `Y` were free: hjkl, the shared transport rows (arrows, page keys, `,` `.` `'`), the prefixes `m` `'` `d`, counts, and `r` (structure) and `o` (loops), which are kept for later.
- **Other.** u/U undo/redo, +/- zoom, `?` help.
- **Grid mode.** `t` is grid mode for one action, `T` until Esc. In it: b = this beat is a bar start, p = phrase start, h/l nudge phase 1 ms (H/L 10 ms; counts multiply, `5L` = 50 ms). +/- double/halve, c metronome. j/k/J/K still move. The half-beat shift (and its node op) was removed: you fine-tune in ms, not beats.
- **Keyboard rule.** No frequent action on `[ ] { } \ | ~` or backtick (inaccessible on Swedish/Nordic layouts). Match on `e.key`, and do not drop symbols typed with Alt/Option.
- **Page-level change.** The `[ ]` step-size cycle moves to `,` and `.` (unshifted on Swedish and US layouts).

### 10. Rules

- Single fold: grid, structure, cues and pattern output are computed only in `library_projection`. JS never derives facts.
- cdj-media owns the formats.
- Tests in memory first, and deterministic (ADR-056).
- The console JS gzip budget is raised deliberately per slice, to the measured size.
- One path, no special cases.
- The dev profile ships.

## Slices

| Slice | What | Depends on |
|---|---|---|
| 1a | Overview phrase lines. **Done** (654e71a7). | — |
| 1b | Spectrum format (ADR-054 W1a + W1; ADR-036 §7, no invented sample rate), with a Pi 5 timing gate. Also W2, `waveform_profile` built-ins. | — |
| 1c | Spectrum on the node (W3 + W4). Backfill on every node, dudemusic included when reachable (about 1.5 GB for about 900 tracks). | 1b |
| 1d | Overview waveform in the preview (W6 subset). | 1c |
| 1e | The editor mode's scrolling view (W7), read-only, with the jump keys. | 1d |
| 2 | Grid editing. | ADR-059 |
| 3 | Structure. | 2, cdj-media phrase reading |
| 4 | Cues, patterns and export flags. | 2, 3; CDJ memory-cue limit measured |
| 5 | Metronome. Moved into slice 1 by ADR-059. | — |
| C1 | Set hot cues A to H by hand (`ma` to `mh` on the cursor's beat, amended 2026-12-28 to `mA` to `mH`, capitals only, §9; a user cue wins its slot; `CueOnBeat`, ADR-059 §3). **Done.** | 2 |
| C2 | `mm` sets a memory cue on the cursor's beat (the cursor is the semi cue point; with a loop set, `mm` will make a memory loop later) and the `d` prefix deletes your cues (`dd` on the beat, `dm` its memory cue, `dA`–`dH` a hot cue anywhere, §9); imported cues stay (C4). `EditUserCue`, ADR-059 §3. **Done.** | C1 |
| C3a | `u` and `U` undo and redo cue edits as well as grid edits, in one editor history, one ACID batch per state (ADR-059 §6). `StepUserGrid` gains `seen`, the cues the client shows, compared like `expect` (`CueChanged`, 409); the facts are unchanged. **Done, pending merge.** | C2 |
| C3b | Loops (`<n>o`; `ml` stays "like", §9). | C3a |

## Alternatives considered

- **Positions in milliseconds.** Rejected: a grid fix leaves the cues behind.
- **Mixing grids from several sources.** Rejected (ADR-057).
- **Bar lines in the overview at reduced opacity.** Rejected: noise at track scale.
- **Storing pattern output as cue facts.** Rejected: "explicit wins" is then by construction in the projection, not by bookkeeping.
- **A 3-band envelope stopgap for the editor.** Rejected by Joakim: slice 1 uses the full spectrum.
- **Genre-specific block vocabularies.** Rejected: "analysis paralysis".
- **Hot cues on bare letters.** Rejected: A–H collide with hjkl.

## Open questions

1. Where patterns live: per node, as there is no per-DJ identity yet.
2. The memory-cue limit per player (to be measured).
3. The exact position encoding (ADR-059).
4. ~~Once MDMA exports user memory cues to a stick, re-importing that stick would add rekordbox `MemoryCue` duplicates of them: a rule is needed before export ships.~~ Answered by #250 C4: a re-import leaves an adopted track's cues alone and reports "kept MDMA cues" (ADR-059 §5).
