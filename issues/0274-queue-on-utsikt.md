---
status: doing
needs: [279, utsikt#34]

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

The harness (2026-12-25, `feature/upnext-measure`): `just console-measure-upnext <node> <label> [cpu]` (in the devenv shell: its Chromium is devenv.nix's, Joakim, Ludwig question 977) opens the node's console in headless Chromium on the Up next view and measures whatever rows the deployed console draws, so the deploy is the one variable: deploy develop, run it with label `dom`, deploy `feature/up-next-rows`, run it with label `utsikt`, then `just console-measure-upnext-compare <dom.json> <utsikt.json>`. The node is reached over plain HTTP at the address its ssh config gives (`ssh -G <node>`'s `hostname`, resolved once by `scripts/deploy/node-address.sh`, which the production guard uses too; a `.local` name does not resolve for Deno or Chromium where the harness runs); the recipe hands that address to the harness, which may speak only to it (and to Chromium on 127.0.0.1); a config with no address for the node, or a console that does not answer at it, stops the run before anything is saved. Not an ssh tunnel: stage2's sshd refuses port forwarding (2026-12-25, `feature/upnext-measure-address`). It refuses a playing node or a preview (and checks again before each length), saves Up next to `target/measure/` first, fills it through `actions.editQueue` (`/api/queue/edit`), and puts it back through the same route from the queue the node holds, if that is the one it last set; anything else it leaves and says so. An edit it cut off may still land after the browser is closed, so the restore first watches Up next for 150 s (longer than any page call the run waits for): if the edit lands, it restores from it; if Up next stays as it was, that edit never landed; any other change fails the restore. Ctrl-C (or SIGTERM) cuts off the page call under way, closes Chromium (it runs in its own process group) and restores; so does a page call or a request to the node that takes over 120 s. Chromium and its temporary profile are removed on every exit but a `kill -9` of the harness. Then it checks the queue and the player state. A first draw is the router mounting the view; a no-change redraw is a `player` event; a one-row change edits the first row whose hash has no copy after it (the second, or in a queue that repeats the library, a late one), with a hash that has none after it either, so only that row's key changes, and back. A queue longer than the library repeats it, so at 1,000 and 10,000 rows (whenever the library is smaller) the edited row is near the end (off-screen), not row 2; read those one-row figures with that in mind; an Alt-move is a real Alt+Up/Down on the top two rows. Each scenario runs 3 discarded warm-ups, then 20 samples; a first draw or no-change redraw that leaves no Up next row fails the run.

What a sample spans: from its start (the call that redraws; for an edit, the moment the answer's body has been read, so the network is outside it) to the next paint: a `requestAnimationFrame` callback posts a `MessageChannel` message, which runs after that frame's style, layout and paint. Chromium runs with `--disable-frame-rate-limit --disable-gpu-vsync`, so the frame comes as soon as it is needed and no wait for a vsync is in the sample. While a sample runs, no fetch answer and no server event (SSE) reaches the console (a gate installed before the page's scripts holds them), so a Recently played page or a QueueChanged lands after it; between samples the harness waits until no request is in flight. The browser runs on the machine that runs the recipe, so `cpu` (DevTools CPU throttling) stands in for a phone.

The first run on stage2 (2026-12-25, develop b18d049d, `dom`, 967 tracks) passed every scenario at 60 rows and the first three at 967, then failed the Alt-move: the driver let the key's edit 10 s (`keyed(10000)`), a deadline of its own beside the 120 s call timeout, and at 967 rows stage2 takes about 15 s to answer an edit (#279, an edit's lookup per row). The edit landed after the probe gave up, the restore found it and put Up next back. Settled (`feature/upnext-measure-altmove`): the key's edit has no deadline but the run's call timeout, and fails at once, saying so, when the key sent no edit or the edit's request got no answer; a missed edit says what differs (whether the node took it, whether the page still holds the queue from before, and the rows that differ, not "967 rows, expected 967"); the partial file keeps the scenarios that ended at the length under way. At 10,000 rows an edit would take about 150 s, over the 120 s call timeout: the 10,000-row step needs #279 first, or a longer timeout.

Shared row built (2026-12-23, `feature/track-row`; Joakim, Ludwig question 807: the row now, Up next onto it once utsikt's gestures land): utsikt v0.15.0, `trackRow.ts` (`trackRow(RowIn, ListCtx)`, keyed `hash#nth`, frozen `RowIn` kept by `stableRow`, swipe, drag and row heights from the state), and `rowKeyAction` in `lists.js` for both rows. Nothing imports `trackRow.ts` yet; the parity tests in `trackRow.test.ts` draw tracks both ways and find only the approved differences, plus `type="button"`, which utsikt requires.

Before Up next switches onto `trackRow.ts` (from the review of `feature/track-row`):

- Settled (2026-12-24, `feature/row-keys`, utsikt v0.16.0): the row's keydown handler called `event.preventDefault()` inside an utsikt handler, which is impure, and it stopped Alt+Up on the first row (and Alt+Down on the last), where the DOM row lets the key through. Now the row sets `keys: "own"`, so utsikt stops the default of a key the handler gives an action for and keeps it for null; `rowKeyAction` takes `reorder: { at, count }` and gives null for a move with no room, for both rows (trackList.js's own room check on a key is gone). Tests: `rowKeyAction.test.ts`, `trackRow.test.ts` and `queueRows.test.ts`.
- A click on a button inside an utsikt row also reaches the document (utsikt doesn't stop it; the row's own handler ignores it). Check that no click listener on the document outside utsikt reacts to it. Settled (2026-12-24, by reading the code): the three document click listeners are `player.js` (acts only on the closest button or link carrying `data-pp`, `data-next`, `data-mute`, `data-back`, `data-open-queue`, `data-close-player`, `data-menu-current`, `data-like-now`, `data-macro` or `data-open-player`), `queue.js` (`[data-clear]`) and `adminConfirm.js` (`button[data-confirm]`, admin page only); `trackRow.ts` draws none of these, and a row's button is its own closest match, so none reacts.
- Unavailable lines and `opts.end` buttons aren't drawn yet. History and playlists need them; Up next doesn't.

## S1 built (2026-12-25, `feature/up-next-rows`, utsikt v0.18.0, not merged)

The full player's Up next panel is `upNext.ts` on `trackRow.ts`: swipe (from anywhere in a row, its buttons too, while a tap stays a click: utsikt v0.18.0), keys, the menu, Clear, counts and drag to reorder. Left in the DOM world:

- lists.js's `rowNav` still moves the focus between utsikt rows with `focus()` and `scrollIntoView()` (utsikt is asked for focus from state). Its focusin keeps the roving tabindex to the lists `pagedList` makes; an utsikt list draws its own.
- The header's column resizers (utsikt#36), the `[data-qcount]` pills, and the `queue` view (S2).

## Measured on stage2 (2026-12-25, develop 2bdd381f, after #279)

`dom` is develop with the S1 merge reverted (a throwaway branch); `utsikt` is develop. JSON files in `target/measure/` (`upnext-{dom,utsikt}-2026-12-25T19…20…`). p95 in ms, cpu 1 / cpu 4:

| Scenario | dom | utsikt |
|---|---|---|
| first draw | 74–84 / 307–400 | 82–93 / 330–394 |
| no-change redraw | 122–139 / 547–610 | 80–85 / 346–374 |
| one-row change | 123–157 / 550–614 | 87–111 / 360–418 |
| Alt-move | 129–134 / 568–609 | 94–100 / 410–443 |

utsikt's redraws are 23–43% faster at p95 than the DOM rows; first draws are about even (0.83x–1.23x). Neither grows with the row count from 60 to 10,000, so the time is not spent per row. Every redraw is over the 16 ms mark, in both. Three medians are split in two groups (utsikt's 10,000-row one-row change, dom's 10,000-row Alt-move at cpu 4), not yet explained.

## Profiled on stage2 (2026-12-25, Ludwig question 1043; devops, 967 rows, cpu 1)

The harness opens `#/queue`, so its samples include the queue view, which is still DOM (`queue.js` `renderRows` → `trackList.js` → `lists.js`; S2 not built) and rebuilds its paged rows (about 110 of 967) on every `player` event. The table above therefore compares the panel's old and new rows plus the same DOM view in both; the view is about 75–85 ms of each redraw:

| Route (no-change redraw) | median / p95 |
|---|---|
| `#/queue` (DOM view, utsikt panel, player bar) | 89 / 119 ms |
| `#/library` (a DOM track list of 60 rows) | 80 / 103 ms |
| `#/settings` (panel collapsed, player bar) | 9.9 / 12.1 ms |
| `#/settings`, full player open (panel visible) | 12.9 / 20 ms |

Per DOM-view redraw: `trackList.js:114` `paint` reads `wrap.clientWidth` right after the rebuild (a forced style and layout, 24 ms) and then sets `--tlist-cols` (a second layout); building the rows is 13 ms; style, layout and paint of the rebuilt subtree are about 60% of the redraw. utsikt's reconcile of the panel is 7.6 ms, so `memo` (utsikt#33) is not where the time is. Rows are paged, which is why nothing grows with the queue.

The split medians are the harness's: a sample ends at the next frame after its call, and in 3–7 of 20 samples the redraw's long tasks run after that frame, so the sample holds no redraw (0.5–44 ms against about the full cost). The p95s are the real costs. Profiles and scripts: the session's scratchpad `profile/`.
