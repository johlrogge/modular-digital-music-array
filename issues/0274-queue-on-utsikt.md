---
status: open

---

# Up next (the queue) on utsikt

Part of #262 (the console's web UI on utsikt); Joakim chose Bin and Queue next (Ludwig question 761). `queue.js` draws two places: the `queue` view and the Up next panel in the desktop full player (`[data-queue]`), with row actions (menu, swipe-left remove, drag reorder), Clear (a confirm over 5 songs) and the count badges. Every edit goes through `actions.editQueue(expect, next, label)`; keep that. The rows come from `trackList.js`/`lists.js`, which stay as they are for now (the track list core is a later slice): find the smallest seam, and say what is left in the DOM world.

On the model of the Settings pages and `overlays.ts` (state, pure `update`, pure `view`, an effect runner, `reportFault`, view helpers in `listViews.ts`, confirms through `confirmDlg` as an effect). Same markup, classes, texts and routes. Tests first, in memory. Never edit a copied utsikt file; ask utsikt for what is missing. JS budget only to the measured size, with its history line. Checked on stage2 by devops; nothing purged, cleared or deleted there except test data it made itself.

Watch: the panel redraws on `player`, `queue`, `tracks` and `notation` events, and a row's open menu must stay anchored (#272). Keyed rows should keep focus across a redraw.

## Done when

- Tests: the view and the panel, empty and with rows; Clear with Cancel and OK (over 5 songs) and without a confirm (5 or fewer); remove, reorder and their refusals; counts; a redraw on each event keeps focus and an open menu.
- `just check`, `just test`, `just lint` pass; on stage2 devops queues a few tracks (nothing plays), reorders, removes and clears them, in the view and the panel.

## Frame-only slice declined (2026-12-23)

A slice put only the frame on utsikt and kept the rows as DOM inside an element utsikt draws with no children (branch `feature/queue-utsikt`, reviewed, not merged). It relied on utsikt leaving that DOM alone, which Joakim declined to make a contract (utsikt#31, his question 776). So Up next moves onto utsikt with its rows, after the track list core (`lists.js`, `trackList.js`, `narrow.js`). Kept on the unmerged branch for that work: `tests-js/fakeBrowser.ts`, `tests-js/queueRows.test.ts` (real rows, menus and focus across the four events), and the pure queue edits in `upNext.ts`.

Salvaged into develop (`feature/queue-tests`, f18910cc and 12195064): `fakeBrowser.ts`, `overlays.test.ts` on it, `queueRows.test.ts` on today's DOM `queue.js` (plus Clear's Cancel), and `queueCount.test.ts` on the same page. Not taken: `upNext.ts` and its tests, and the pure edits (develop's `queue.js` already edits through `logic.js`, and its reorder rule is already the one `reorderAllowed`, with no silent refusal).
