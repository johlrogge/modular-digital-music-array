# #262 S2: the beat grid editor on utsikt (plan, 2026-12-28)

Proposed; waits for Joakim's OK. Order (Ludwig 1660): finish #250 and the utsikt migration, release that, then #276 S4.

## Facts

- utsikt v0.30.0 has no `wheel` event, no `select` and no `kbd` tag. The wheel ask noted in `250-first-usable-release.md` was never sent.
- Canvas `paint` with per-node memory (utsikt#59) and `capture: "pointer"` are enough for the zoomed view and its drag.
- Only one page test (workbench.test.ts, "E on a row opens…") covers editor.js's 364 lines: key routing, Esc, the edit chain, preview ownership, focus return, inert.
- editor.js mutates timeline.js's cached timeline (`loaded.grid = shown`), and every grid edit rebuilds both views, so the waveform is rendered again on each `h`/`l`.

## Design

The editor stays a mode (ADR-068 D6): a stack of utsikt roots in one dialog host (ADR-073).

- **editorShell:** owns the host `div.editor`, inert, the window capture `keydown`, `hashchange`, held Esc, Ctrl+wheel pinch, focus return. Tests drive it through fakeBrowser.
- **editorApp:** one pure App (state, `update`, effects as data). Load is `loading | failed | ready{…}`; preview is `none | asked | ours`; edits are `{inFlight, queued[], heard}`. It reaches the sibling roots (strip, zoomed view, foot) only through effects.
- **Timeline seam:** timeline.js stays the one owner: `loadTimeline`, `storeTimeline`, `releaseTimeline`. The editor stops mutating the cache.
- **zoomedView.ts** replaces editorView.js, a root on canvas `paint`.
- **overviewStrip.ts** gains a `marks` action (no remount on edit).
- **waveformParts.ts:** profile select, colour legend, waveform note; shared by the deck and the editor.

## Slices (all JS-only)

| Slice | What | Removes | JS gz |
|---|---|---|---|
| S2a (~1 day) | the zoomed view as a root, same API | editorView.js (172), holdStrip's observer (~17) | +0.8–1.2 KB |
| S2b (~1 day, needs utsikt `select`) | the deck's timeline as a root, the timeline seam | ~150 of timeline.js's 307 lines, the deck's ResizeObserver | +1.0–1.6 KB |
| S2c (~2 days, after S2a, S2b) | the editor as an App; first commit pins today's editor.js in editorPage.test.ts | editor.js (364), overview.js's picker/legend/row | +1.5–3.0 KB |
| S5.10 (½–1 day) | `h` only in host.js; structural test with an allow-list | the last hand-built callers | small |

`JS_BUDGET_GZ` 207 → about 211–213 KiB, raised per slice to the measured size.

Hand checks: S2a: wheel, swipe, drag, click, resize, profile, HiDPI, playhead, `v` band. S2b: S5.9's deck list plus steps and keys while previewing, Compute. S2c: #250's L0 and L1 lists, plus no waveform flash on edit, a hot cue showing in the deck after Esc, a menu over the editor keeping its keys.

## Ask to utsikt

`wheel` on `div`/`canvas`, non-passive when owned; `select` with `option selected` and `change`; `kbd`. A host listener stands in for the wheel until it lands; `select` blocks S2b and S2c.

## ADR-073 amendment

2026-12-28 (#262 S2): a mode is a stack of roots in a dialog host. A shell owns the host, inert, the window's keys and focus return. One pure App drives its sibling roots through effects, never closures.

## Questions for Joakim

1. Profile picker: wait for utsikt's `select` (recommended, 9 profiles), or buttons now?
2. The joint release: #250 plus S2a–S2c, or S5.10 too?
3. OK that an edit no longer re-renders the waveform, and the deck keeps its nodes instead of its focus memory?
