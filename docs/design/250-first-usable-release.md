<!-- The architect's plan for #250's first usable release (2026-12-28), from Joakim's answers to Ludwig 1503. -->

# The beat grid editor's first usable release

## Main finding

#250's open points were copied from GitHub before 2026-12-19/20. Three of the four must-haves have been built since: wheel scrolling and cues in the overview (9a1820dd), the colour legend and profile picker (6c93c15b), pause in place (ccc7baa1), and the `d` prefix (b4048d0d). Only loops are missing.

## What exists

- **Scrolling:** built. `editorView.js` listens for `wheel`; `editorLogic.js` `wheelStep`/`wheelTarget` take the larger axis and line/page deltas. Ctrl+wheel (and a trackpad pinch) zooms the page, not the editor. The overview strip takes clicks only.
- **Overview strip:** built. Cue markers (`stripView` `marks.cues`), the legend (`colourLegend`), the switch (`profilePicker`; the node ships `xone-92` and `xone-92-eq`), and `''` after pause in place (`afterPause` → `jumpTo`). Gap: a loop is a point marker "L" (`ApiCue` has no end).
- **Loops (`v`, `mm`, `ma`-`mh`):** not built. The model has `CueKind::Loop { length_ms }` (imports, export); nothing stores a loop on beats; `CueEdit` has no loop; `seen` ignores a loop's length; `slot_of` counts only `Hot`.
- **`d` prefix:** built as `dd`, `dm`, `dA`-`dH` (ADR-067 §9 chose capitals because `dd` collides with lower-case hot cue D). `dm` already deletes memory loops.

## Slices

**L0: check on stage2, fix what fails** (JS, about half a day). Hand check: wheel and two-finger swipe in the zoomed view; click in the overview; cue markers there; switch to Xone:92 and the legend follows; Space, Space (pause in place), `'a`, `''`; `dd`, `dm`, `dA`, and `u` restores each.

**L1: memory and hot loops** (Rust and JS, two briefs, 2-3 days).
- Fact: `CueOnBeat` gains `loop_beats: Option<NonZeroU16>` (serde default, skipped when none, so existing facts stay byte-identical). Kind Memory with it is a memory loop; kind Hot with a slot and it is a hot loop, which holds its slot. The length is in beats, so a loop follows its beats through grid edits (ADR-067 §3). Folded only in `library_projection`, which resolves `Loop { length_ms }` from the shown grid. Hot loops export as memory loops until cdj-media writes hot loops.
- Contract: `POST /api/tracks/<hash>/cue` `{"op":"memory"|"hot","slot"?,"at_ms","to_ms"?,"seen"}` (no `to_ms` = a point cue); 422 `empty_loop`; cues answer `{"at_ms","kind","index","label","end_ms"?}`.
- L1-R (Rust): `music_facts`, `library_ipc_protocol` `CueEdit`, `library_projection` (`plan_user_cue`, resolution, `slot_of`, `seen` with the end), console `api/grid.rs`, `api/timeline.rs`.
- L1-J (JS): loop state in `editorKeys.js` and KEYMAP rows, `editorLogic.js` `sceneOf` spans and `editRequest`, `waveformDraw.js`, `overviewStrip.ts` span marks, `types/api.d.ts`, glue in `editor.js`.
- Hand check: `v`, `KKKK`, `v` shows a 4-bar span in both views; `mm` saves it (it survives a reopen); `Th` moves it with its beats; `dm` on its start deletes it, `u` restores; `ma` makes hot loop A, `'a` jumps to it, `dA` deletes; an imported rekordbox loop shows as a span.

**L2 (optional, not a gate): bar phase** — see below.

## Build here, not in S2

ADR-068 §6 decides it: the editor reaches its usable release in today's JS. The new logic goes into modules S2 reuses unchanged (`editorKeys.js`, `editorLogic.js`, `waveformDraw.js`, `overviewStrip.ts`); `editor.js` gets about 20 lines of glue and no hand-built DOM. Order: L0, L1, the release, then S2.

## Bar phase

ADR-059 §7 already compares imports by bar phase, accepting that a beat 1 moved by whole bars reads as unchanged (`BeatGrid::same_bar_phase`, used in `rekordbox_import::grid`). The editor never causes a shift (every edit keeps the index base). The risk is an import writing a grid numbered a bar off from the stored one, which moves every `CueOnBeat` by a bar. Options: (a) measure it with a "beat base shift" column in the grids-only dry-run report (half a day); (b) re-number an incoming bar-phase-equal grid onto the stored base in `plan_write` (about a day, no ADR change); (c) strict comparison (reopens ADR-059 §7; not recommended). Recommended: (a), then (b) if anything shows up.

## Choices (recommendations)

1. Keep `dA`-`dH` (built; lower case can't work because of `dd`).
2. A loop spans the anchor beat to the cursor's beat, either direction; a zero length is refused with "A loop needs at least one beat"; `v`/Enter sets, Esc leaves, a set loop stays until Esc so `mm` then `ma` both work.
3. A `loop_beats` field, not a new `LoopOnBeat` attribute (that would duplicate the slot and delete logic).
4. Hot loops hold their slot; check whether imported rekordbox loops carry an index.
5. `seen` compares a loop's end.
6. `H`/`L` also visit memory loops.
7. ADR-067's `<n>o` is replaced by `v`.

## Amended (Joakim, Ludwig 1507)

`v` starts a selection, not a loop: moves extend it (as in Helix's select mode), Esc leaves it. A selection can be turned into a loop (`mm` a memory loop, `ma`-`mh` a hot loop); later the same selection names a phrase (slice 3, structure). So the selection is its own concept in `editorKeys.js` state and `editorLogic.js` (a span from an anchor beat to the cursor's beat), and loop saving is one action on it. Choice 2's zero-length refusal applies to turning a selection into a loop.

## Contract as built by L1-J (2026-12-28)

- Refusal: 422 `{"error": "<words>", "reason": "empty_loop"}` — the console's JS reads `reason`, as for every other refusal.
- `seen` echoes each cue's `end_ms` too.
- A hot loop answers `kind: "loop"` with its `index`; a memory loop `kind: "loop"` with `index: null`.
- `at_ms`/`to_ms` are the selection's start and end beat times (nearest beats).

## Open: an utsikt ask

utsikt views take no wheel event, so the overview strip (`overviewStrip.ts`) listens for the wheel on its own element. An ask to utsikt is due for a non-passive `wheel` event (a handler that may call `preventDefault`): S2 needs it for the zoomed view's scrolling and the pinch zoom.
