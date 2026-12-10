# ADR-040: Console front end: JS views, Rust view models on the server, WASM deferred

## Status

Accepted, 2026-11-30 (Joakim).

- **Builds on:** ADR-030 (single fold), ADR-038 §6.5, ADR-016, ADR-027, ADR-036, ADR-039.

## Context

- The console (`projects/mdma-console`) has about 6,100 lines of vanilla ES-module JS with no build step, and only 35 Deno tests (`logic.js`).
- An audit found about 330 untested decision points. Most are UI orchestration (pollers, failure wording, menus, 409 handling), not domain logic. Every module does DOM work on import, so nothing but `logic.js` is testable.
- A WASM assessment found the browser re-implements little Rust: the server already does matching, key notation, key-reach membership, queue CAS and the idle guard. The real overlaps are:
  - `keyReach` writes the `library_search` key grammar (narrow.js:138);
  - the added-date filter computes dates from the browser clock (narrow.js:166-169);
  - sorting uses `Intl.Collator` (accent-insensitive, natural numbers) in logic.js:14/168, while `library_projection::sort_catalog` (read.rs:227) uses `to_lowercase`, so the console and CLI sort differently;
  - `groupAlbums`/`groupArtists` aggregate in the browser (logic.js:205-241), which breaks ADR-030's single fold;
  - queue reorder ops mirror the server;
  - the Bandcamp config form is hand-built.

## Decision

1. **The front end stays vanilla JS with no build step.** Domain logic and view models are computed in Rust on the server and sent as JSON; JS renders them thinly.
   - The shared view logic lives in native components, so the console API and mdma-tui can both use them.
   - **S3b:** the source status and config form are server-side view models built from `SourceDescription` + `ConfigPage::missing`.
   - Album and artist grouping move to `library_projection` (single fold, ADR-030).
   - Added-date filters are sent as relative expressions and resolved on the server by `date_expression`.
2. **One string sort order for the console and CLI, decided (2026-11-30):**
   - Swedish collation: Å, Ä, Ö sort after Z.
   - Case- and accent-insensitive otherwise, so "É" sorts with "E".
   - Natural-number ordering: "Track 2" before "Track 10".
   - A fixed locale, never the browser's or host's default. The current console uses `Intl.Collator(undefined, …)`, whose order varies with the browser locale.
   - Implemented once in Rust (`library_projection`). The console uses the server's order.
   - The Deno tests in `tests-js/logic.test.js` pin the accent and natural-number semantics as the spec. Å/Ä/Ö cases are added when the Rust implementation lands.
   - **Grouping stays exact-string, decided:** album and artist grouping does not merge "Café"/"Cafe"/"cafe". This is pinned by the existing tests, and the server-side grouping keeps it.
3. **Drift tests.** Where JS must still write server grammar (`keyReach`), a shared golden fixture is checked by both a Rust test and a Deno test. JSON shapes the JS reads are pinned by Rust tests.
4. **JS testability.**
   - Every module exports `init()`, called by app.js, so importing a module never touches the DOM.
   - UI orchestration moves into pure, tested JS modules: errors, poll, menus, outcomes, history, clock/playerView, routeMatch, playerDiff.
   - The JS query, grouping and config-form models are **not** built; they move to the server.
   - Playwright smoke tests come later (separate decision).
5. **WASM is deferred.** Revisit it when logic must run in the browser:
   - offline playlist edits (ADR-016 and ADR-027 CAS ops client-side);
   - the beatgrid/waveform editor (ADR-036), with per-frame work over waveform data.

   A one-day probe is defined for that time: compile `library_search` parse + `sort_catalog` to wasm32 via wasm-bindgen and wasm-opt, then measure gzipped size, instantiate time on a throttled phone, and a 10k-track sort including marshalling against JS. Kill it if it is over ~100 KB gzipped or more than 2× slower.

## Step plan

- Step 1b (errors.js, poll.js) raised the gzipped JS budget (`JS_BUDGET_GZ`) from 89 to 92 KiB on purpose: each extracted module pays its own gzip and import cost, and the budget is re-baselined per step.

## Alternatives considered

- **A full Rust UI framework (Leptos/Dioxus):** rewrites about 6,100 lines; stalls S3b, ADR-039 Devices/Recordings and explore; bigger bundle and slower iteration; no gain for big lists or the position display. Rejected.
- **Specific pure cores compiled to WASM:** per-comparison JS/WASM boundary cost, marshalling large catalogues, a third home for logic, and Rust sorting without ICU4X loses locale collation. Deferred.
- **Pure JS with JS models for query, grouping and config form:** duplicates server logic and breaks the single fold. Rejected for those parts.

## Consequences

- The console API gains view-model endpoints, e.g. album/artist groups, the source form and status, and date-filter resolution.
- `sort_catalog` changes collation, so CLI sort order changes.
- No new toolchain is needed now.
- This builds on and references ADR-030, ADR-038 §6.5, ADR-016, ADR-027, ADR-036 and ADR-039.

## Amendment, 2026-12-01 (Joakim): types and budget

- **Gradual JSDoc typing, no switch to `.ts`.**
  - Modules opt in with `// @ts-check` and JSDoc types, and are checked by `deno check` (`just console-js-check`, a CI step). The JS stays raw ES modules, embedded with `include_str!`, with no build step.
  - Types are checked only by `console-js-check`. `just console-js-test` and the test baseline run `deno test --no-check`: the tests prove behaviour.
  - `projects/mdma-console/deno.json` holds the compiler options (`strict`, `lib` with `dom`). `checkJs` is off, so only files with the pragma report.
  - The pure modules (logic, format, errors, poll, routeMatch) opt in first; DOM modules follow as they become testable (Step 1).
- **Server-shape types live outside `static/`.**
  - `projects/mdma-console/types/api.d.ts` names the JSON the server sends after the Rust view models (`ApiTrack`, `ApiPlayer`, `InboxView`, ...). It is not served or embedded, so it costs nothing on the wire.
  - JS refers to it with one-line `@typedef {import("../../types/api.d.ts").ApiTrack} Track` comments. `assets.rs` ignores comment lines when it rejects `import()`, so these typedefs are allowed and real dynamic imports are still rejected.
  - Later the file is generated from the Rust view models (ts-rs), so the shapes cannot drift. Until then, the Rust shape tests (Decision 3) and this file change together.
- **The gzipped JS budget is raised to 184 KiB** (`JS_BUDGET_GZ`, Joakim's decision), landing in another branch. JSDoc ships to the browser, and the budget is a tripwire for growth, not a target.

## Amendment, 2026-12-08 (Joakim): one track list

- **Every track list is `trackList.js`** (Library, Up next and its side panel, album, artist, Marked, playlist page, both workbench panes). A list differs only by its preset, a column list per `listId` in `trackListLogic.js` (the pure side, tested in `tests-js/trackListLogic.test.js`). `lists.js` keeps the row, menu and paging building blocks.
- **The drag handle is always the first cell, on the left.** Dragging uses pointer events from the handle only (touch and mouse), with Alt+Up / Alt+Down and the menu's Move up / Move down as alternatives. No whole-row HTML5 drag.
- **Columns resize and the widths are remembered per list** (localStorage, key `mdma.tracklist.widths.v2.<listId>`). One CSS variable `--tlist-cols` carries the grid for header and rows; a resize writes only it. The title, artist and album cells carry the full text as `title=`.
- **Layout follows the list's own width, not the screen's:** `trackList.js` measures the list and below 640px makes it compact (handle, lead, title and actions; no header). Above that, columns that do not fit are hidden, Added first, then Energy, then Album. One constant (`COMPACT_PX`) decides, in JS. Not exposed to extensions (host API v1 is unchanged).
