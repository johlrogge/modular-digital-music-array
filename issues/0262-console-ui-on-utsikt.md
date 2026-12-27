---
status: open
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

A console page is a stack of utsikt roots (ADR-073, Proposed). Slices S5.0 (root lifecycle, `pageRoots.ts`), S5.1 (home), S5.2 (library grids, bulk bar, artist's album grid, rail playlists), S5.3a/b (narrowing bar, filters sheet), S5.4 (collection headers), S5.5 (Find duplicates), S5.6 (Recordings, after #237 if that is soon), S5.7 (plugin nav), S5.8 (heads, toast, text asks, router, core.js trim), S5.9 (workbench frame, then the deck and overview strip on utsikt canvas hooks), S2 (the editor as an App, after #250's must-haves and the canvas hooks), S5.10 (h only in host.js). Decided: S4 (plugin pages, keymap, `host.ui`) leaves this issue for #243; host v1's `h` stays in host.js for plugins; the template-painted shell is #287. The design: `docs/design/262-rest-of-console.md`.

## Grids harness for S5.2's baseline (2026-12-27, `feature/measure-grids`)

`just console-measure-grids <host> <label>` measures the library's Albums tab (`measure/grids*.ts`), at the node's catalogue and at 1,000 and 10,000 tracks (the library harness's made-up catalogues; their copies keep the node's albums, so the grid has the same cards at every length). Read-only: production is refused, and nothing is written on the node.

- **Why a recipe of its own:** the design asked for an `albums` target in `console-measure-library`. But that harness's one-row change marks a track liked and unmarks it, real mark facts on the node for good, on every run. Put there, the grids' baseline would write facts too. Its own read-only harness (on runKit.ts `readOnlyRun`, as the workbench's) writes nothing.
- **What S5.2 must keep** for the harness to read it is listed above gridsPlan.ts `PLACE`.

- **Cards:** `#view .grid a.card`, with the name in `.t` and the artist in `.m`. That is lists.js `card()` in views.js's `div.grid` today; S5.2's cards are listViews.ts views with the same markup. A page test runs the probe on today's real `viewLibrary`.
- **Scenarios**, each sample starting from the tab mounted anew with an empty bar:
  - first draw: the switch from Tracks;
  - catalogue event: core.js `loadCatalogue`, timed from its answer, with the first card's album's artist changed in the served catalogue, then changed back; the run checks that the card shows it;
  - narrowing answer: the second card's name typed in the bar, timed from the node's answer (narrow.js's kept answers are cleared first by a `tracks` event); the run checks that the card is still drawn;
  - player event.
- **No-change:** only for this target, the player event's sample may change nothing and run no frame callback (`mayDrawNothing`), since S5.2 drops the grid's `player` subscription. Today's grid draws itself again on each player event (the page test shows it). The table and the log say in how many samples the DOM changed.
- **Shared code:** runKit.ts `bounded`, `sampled` and `readOnlyRun`, and cli.ts `readOnlyMain`, replace the copies in the Up next, library and workbench harnesses.
- **Not yet taken:** the DOM baseline on stage2.
