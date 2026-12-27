---
status: dropped
why: superseded by the utsikt migration, #262.
---

# Console JS: make modules testable (import-time DOM wiring)

Moved from GitHub #251.
Labels: enhancement

Audit (2026-11-30): only `static/js/logic.js` is testable, because every other module imports `core.js`, which wires the DOM at import; 24 of its 43 functions are untested (sortTracks, visiblePlaylists, queue reorder, groupAlbums…). Duplicated per view: 3 failure wordings, 4 pollers with 4 policies, 8 `gone` flags, 3 queue-menu builders, inconsistent 409 checks.

Plan: step 0, test logic.js (about 45 tests); step 1, an `init()` per module and pure modules split out (format, errors, menus, outcomes, history, clock/playerView, poll, routeMatch, playerDiff; about 200 tests), with query, grouping and config-form models moving to the server as Rust view models shared with the TUI; step 2, consolidate the duplicates; then 5-7 Playwright smoke tests, needing a fake-node console mode and browsers in devenv. New UI lands on pure, tested view models; ADR-068 (TypeScript and utsikt) changes how, not why.

Rust gaps from the same audit: the upload, ingest, updates and admin routes; the status classifiers in `api/mod.rs`; the parsing in `packages.rs`. Related: #222, #245. Done when every console module can be imported in a test without a DOM.

Closed without doing: superseded by the utsikt migration, #262.
