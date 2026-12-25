---
status: doing
needs: [utsikt#34]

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

## Plan: rows as utsikt views (2026-12-23)

Joakim approved (Ludwig questions 789, 794): track rows become utsikt views, one shared `trackRow(row, ctx) → View` in `trackRow.ts` inside `trackListView.ts`, one utsikt root per list, rows keyed `hash#nth`, Up next first (S1: the full player's panel and the phone sheet), then the queue view (S2), the other lists (S3) and the workbench (S4), where lists.js's DOM rows are deleted. Meanwhile both row implementations share the cell formatters, `keyText`, `trackMenuItems` and a pure `rowKeyAction`, and a parity test draws a track both ways. Deliberate differences: cells that don't fit are left out (not `hidden`); a busy quick button shows `aria-busy`; after an Alt-move with duplicates the focus stays on the same nth copy.

Gestures are utsikt's way, not page code writing on its nodes (Joakim, 794): a gesture is state; pointer events give actions through pure handlers that capture the pointer; continuous values live in the state and the view draws them; observers are utsikt events; autoscroll is an effect. utsikt#34 (focusable rows, button attributes) gates S1; #35 (pointer events, swipe), #36 (separators), #37 (size and visibility), #38 (Esc cancels a gesture), #39 (drag to reorder) gate the gestures. Rows keep varying heights: the list's handler reads its children's rects for the drop position (utsikt's option (a), pending Joakim's answer there).

Measure on stage2 (approved): fill Up next through the real edit route at 60, stage2's library count, 1,000 and 10,000, then restore; 20 runs each of a first draw, a no-change redraw, a one-row change and an Alt-move, median and p95, against today's rows; utsikt's `memo` (utsikt#33) if a redraw's p95 is over 16 ms at the largest count a user reaches.

The harness (2026-12-25, `feature/upnext-measure`): `just console-measure-upnext <node> <label> [cpu]` opens the node's console in headless Chromium on the Up next view and measures whatever rows the deployed console draws, so the deploy is the one variable: deploy develop, run it with label `dom`, deploy `feature/up-next-rows`, run it with label `utsikt`, then `just console-measure-upnext-compare <dom.json> <utsikt.json>`. It refuses a playing node or a preview, saves Up next to `target/measure/` first, fills it through `actions.editQueue` (`/api/queue/edit`), and puts it back through the same route, checking the queue and the player state afterwards. A first draw is the router mounting the view; a no-change redraw is a `player` event; a one-row change edits row 2 and back; an Alt-move is a real Alt+Up/Down on the top two rows. Each sample runs from the start (for an edit, the answer's body read) to the end of the task, with style and layout forced. The browser runs on the machine that runs the recipe, so `cpu` (DevTools CPU throttling) stands in for a phone.

Shared row built (2026-12-23, `feature/track-row`; Joakim, Ludwig question 807: the row now, Up next onto it once utsikt's gestures land): utsikt v0.15.0, `trackRow.ts` (`trackRow(RowIn, ListCtx)`, keyed `hash#nth`, frozen `RowIn` kept by `stableRow`, swipe, drag and row heights from the state), and `rowKeyAction` in `lists.js` for both rows. Nothing imports `trackRow.ts` yet; the parity tests in `trackRow.test.ts` draw tracks both ways and find only the approved differences, plus `type="button"`, which utsikt requires.

Before Up next switches onto `trackRow.ts` (from the review of `feature/track-row`):

- Settled (2026-12-24, `feature/row-keys`, utsikt v0.16.0): the row's keydown handler called `event.preventDefault()` inside an utsikt handler, which is impure, and it stopped Alt+Up on the first row (and Alt+Down on the last), where the DOM row lets the key through. Now the row sets `keys: "own"`, so utsikt stops the default of a key the handler gives an action for and keeps it for null; `rowKeyAction` takes `reorder: { at, count }` and gives null for a move with no room, for both rows (trackList.js's own room check on a key is gone). Tests: `rowKeyAction.test.ts`, `trackRow.test.ts` and `queueRows.test.ts`.
- A click on a button inside an utsikt row also reaches the document (utsikt doesn't stop it; the row's own handler ignores it). Check that no click listener on the document outside utsikt reacts to it. Settled (2026-12-24, by reading the code): the three document click listeners are `player.js` (acts only on the closest button or link carrying `data-pp`, `data-next`, `data-mute`, `data-back`, `data-open-queue`, `data-close-player`, `data-menu-current`, `data-like-now`, `data-macro` or `data-open-player`), `queue.js` (`[data-clear]`) and `adminConfirm.js` (`button[data-confirm]`, admin page only); `trackRow.ts` draws none of these, and a row's button is its own closest match, so none reacts.
- Unavailable lines and `opts.end` buttons aren't drawn yet. History and playlists need them; Up next doesn't.
