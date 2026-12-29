---
status: done
needs: [260, 261, utsikt#12]
roadmap: console-utsikt
---

# The console's web UI on utsikt

The whole migration of `projects/mdma-console/static/js/` onto utsikt, our view layer (`../utsikt`), in the slices of ADR-068 §7. Task from Ludwig's coordinator (message 569): Joakim wants this repo busy on it now. Each slice is an issue of its own, built, reviewed and merged into develop, and usable on stage2.

- **S1:** utsikt v0.6.0 (#260), then Settings > Updates (#261). Then the other Settings pages, one issue each.
- **S3:** menus and dialogs onto utsikt's overlay stack, behind a shim for today's callers. Waits for utsikt#12 (an overlay stack for menus and dialogs), which waits for Joakim on utsikt's VISION.
- **S2:** the beat grid editor as an App. It stays a mode (D6). After its first usable release, and after S3 if focus loss hurts (D7).
- **S4:** plugin pages (#243), a keymap registry with user rebinding stored on the node (D9), host v2 `host.ui` (D8).
- **S5:** the remaining files, as they are touched.

Done when no page builds its DOM with `core.js` `h()`, and `core.js` has no view code left.

## Plan for the rest (2026-12-27, Joakim, Ludwig 1421)

A console page is a stack of utsikt roots (ADR-073, Proposed). Slices S5.0 (root lifecycle, `pageRoots.ts`), S5.1 (home), S5.2 (library grids, bulk bar, artist's album grid, rail playlists), S5.3a/b (narrowing bar, filters sheet), S5.4 (collection headers), S5.5 (Find duplicates), S5.6 (Recordings, after #237 if that is soon), S5.7 (plugin nav), S5.8 (heads, toast, text asks, router, core.js trim), S5.9 (workbench frame, then the deck and overview strip on utsikt canvas hooks), S2 (the editor as an App, after #250's must-haves and the canvas hooks), S5.10 (h only in host.js). Decided: S4 (plugin pages, keymap, `host.ui`) leaves this issue for #243; host v1's `h` stays in host.js for plugins; the template-painted shell is #287. The design: `docs/design/262-rest-of-console.md`. The build log: `docs/design/262-log.md`.

Where it stands (2026-12-28): every page is on utsikt except the editor. S2 (the editor as an utsikt App) waits for #250's first usable release (D4); S5.10 (h into host.js, the structural test) waits for S2, since the editor, timeline and overview are the last hand-built DOM.

2026-12-28: S2a (the zoomed view as an utsikt root, `zoomedView.ts`; editorView.js and holdStrip deleted) built on `feature/editor-zoomed-root`; hand checks on stage2 and review left. Plan: `docs/design/262-s2-editor-on-utsikt.md`.

2026-12-28: S2b (the deck's timeline as an utsikt root, `timeline.ts`; the profile select, colour legend and waveform note as views in `waveformParts.ts`; the timeline seam `loadTimeline`/`storeTimeline`/`releaseTimeline`, the editor no longer changes the cached timeline; the deck's height through `watch.resized`) built on `feature/deck-timeline-root`; hand checks on stage2 and review left.

2026-12-28: S2c (the beat grid editor as an utsikt App: `editorShell.ts` owns the dialog host, inert, the window's keys and focus return; `editorApp.ts` is one pure App with effects as data, driving the strip, the zoomed view and the foot; an edit no longer remounts either view; editor.js and overview.js's DOM builders deleted; `editorPage.test.ts` pins the page's behaviour) built on `feature/editor-app`; hand checks on stage2 and review left.

2026-12-28: S5.10 (`h` only in host.js, host v1's for plugins; pageRoots.ts `emptyHost` the one maker of a root's host; a structural test in `tests-js/imports.test.js` with a named allow-list) built on `feature/h-in-host`; review left. The done-when, checked: no page builds its DOM with `core.js` `h()` (holds: core.js has no `h`, and the test fails on any `createElement`, markup write, clone or parser outside its listed function); `core.js` has no view code left (holds: it exports none of `h`, `fill`, `icon`, `toast`, `askText`, `route`, tested; it still toggles the template's `#app.offline` class, a shell paint, #287). The log: `docs/design/262-log.md`.

Done (2026-12-28): S2a, S2b, S2c and S5.10 merged; every console page and the editor are utsikt roots, `h` lives only in host.js, and imports.test.js holds the allow-list of element makers. Two known gaps in that text scan: a `/*` inside a string hides what follows until `*/`, and the router entry allows any `innerHTML` in `renderRoute`, not only the empty clear.
