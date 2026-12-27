---
status: doing
needs: [279, utsikt#34]
roadmap: console-utsikt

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

The harness (2026-12-25, `feature/upnext-measure`): `just console-measure-upnext <node> <label> [cpu]` (in the devenv shell: its Chromium is devenv.nix's, Joakim, Ludwig question 977) opens the node's console in headless Chromium and measures whatever rows the deployed console draws, so the deploy is the one variable. It measures three targets apart (2026-12-25, `feature/upnext-measure-views`, after the profile below found the first runs mixed the view and the panel): `panel`, the full player's Up next panel (utsikt since S1), on `#/settings` (a route that draws no track list) with the full player open; `closed-panel`, the same panel on `#/settings` with the player closed, hidden but still redrawn on every event (queue.js `syncPanels`); and `view`, what a user on `#/queue` gets: the queue view (queue.js's DOM track list until S2) and, in the same frames, the closed player's panel redrawing beside it. The view's samples watch the view's region, but their time holds both; `closed-panel` beside it says how much is the panel. The harness closes the player with its close button (`[data-close-player]`) and opens it with a click on the bar's now-playing area (`[data-open-player]`), as a user does, once the route's `hashchange` has run (player.js closes the player on it). On an idle node, where `openPlayer` refuses to open, it sets the classes `openPlayer` sets (`#player.open`, `#scrim.on`) and says so in the log. Before a target's samples it checks that the page is at its route, that its region is drawn, shown for the open panel and the view and hidden for the closed panel (`checkVisibility` with `visibilityProperty` and `opacityProperty`, so a closed player counts as hidden; the panel is `.q-panel{display:contents}`, with no box of its own, for which Chromium's `checkVisibility` is always false, so it is shown when its own visibility is visible and its parent, the side, is shown: the first real-Chromium run on stage2 failed every open panel on that, 2026-12-25, `feature/upnext-measure-show`), once the player's opening or closing transitions have ended (bounded by 5 s, else the run fails naming them), that the queue view is drawn only for the view, and that the player is as the target needs; else the run fails, saying which. Every series in the JSON names its target, and the compare recipe pairs a series only with the same target, length and scenario; it refuses a file from before the split, whose samples hold both. To compare two builds: deploy develop, run it with label `dom`, deploy `feature/up-next-rows`, run it with label `utsikt`, then `just console-measure-upnext-compare <dom.json> <utsikt.json>`. The node is reached over plain HTTP at the address its ssh config gives (`ssh -G <node>`'s `hostname`, resolved once by `scripts/deploy/node-address.sh`, which the production guard uses too; a `.local` name does not resolve for Deno or Chromium where the harness runs); the recipe hands that address to the harness, which may speak only to it (and to Chromium on 127.0.0.1); a config with no address for the node, or a console that does not answer at it, stops the run before anything is saved. Not an ssh tunnel: stage2's sshd refuses port forwarding (2026-12-25, `feature/upnext-measure-address`). It refuses a playing node or a preview (and checks again before each length), saves Up next to `target/measure/` first, fills it through `actions.editQueue` (`/api/queue/edit`), and puts it back through the same route from the queue the node holds, if that is the one it last set; anything else it leaves and says so. An edit it cut off may still land after the browser is closed, so the restore first watches Up next for 150 s (longer than any page call the run waits for): if the edit lands, it restores from it; if Up next stays as it was, that edit never landed; any other change fails the restore. Ctrl-C (or SIGTERM) cuts off the page call under way, closes Chromium (it runs in its own process group) and restores; so does a page call or a request to the node that takes over 120 s. Chromium and its temporary profile are removed on every exit but a `kill -9` of the harness. Then it checks the queue and the player state. At each length, after the fill, the open panel's scenarios run, then the closed panel's, then the view's, each target's edits from the fill. A first draw is the router mounting the view; neither panel target has one (said in the log, not faked): the panel is mounted once, when the page loads (queue.js `mountPanels`), no route or click draws it anew, and opening the player only shows it. The closed panel has no Alt-move either: its rows are hidden, so none can take the focus and no key reaches one. A no-change redraw is a `player` event; a one-row change edits a row the target draws, and back (2026-12-25, `feature/upnext-measure-show`): the panel and the view draw a window of Up next (the panel a page of 60, upNext.ts `PAGE`), and a change past it changes nothing there, so it is no sample (the first run of 1,000 rows over a smaller library failed on it, "changed nothing in the full player's Up next panel"). Once the fill is drawn the harness reads the target's rows from the page (`li[data-at] .trow[data-mid]`) and edits the first one, from the second drawn row on, whose track has no copy drawn after it, giving it a track with no copy drawn after it either, one the window lacks when there is one: so of the drawn rows only that one changes key (`hash#nth`). Keys run over the whole queue, so copies of either track past the window may re-key; nothing draws them. With no such row, or fewer than two drawn, the run fails, naming the target. The view's rows are read from its Up next list (`#view .qview`), not from Recently played below it, whose track rows carry their own `data-at`; so are its first row and the row an Alt-move focuses, while its samples still watch the whole `#view`; an Alt-move is a real Alt+Up/Down on the top two rows of the target (the open panel's rows, or the view's). Each scenario runs 3 discarded warm-ups, then 20 samples; a first draw or no-change redraw that leaves no Up next row in its target fails the run, and so does a sample whose call gave no DOM mutation in its target, saying which target, scenario and sample ("view one-row sample 2 of 20 changed nothing in the Up next view …"): it holds no draw, so it is never kept and never dropped. The exception is the panels' no-change redraw: utsikt reconciles it to the same nodes, so it may change nothing, but a frame callback must have run in it (utsikt's draw); a sample with neither change nor callback shows no sign that its redraw ran, and fails the run, named. Once S2 puts the view on utsikt, the view's no-change redraw joins it (`PLANS` in `upnextPlan.ts`).

What a sample spans: from its start (the call that redraws; for an edit, the moment the answer's body has been read, so the network is outside it) until its target has drawn what the call caused. A MutationObserver watches the target's region (`#player [data-queue]` for both panel targets, `#view` for the view, which a first draw fills anew), and the gate (installed before the page's scripts) counts the `requestAnimationFrame` callbacks asked for since the start, utsikt's draw among them. After each paint (a `requestAnimationFrame` callback posts a `MessageChannel` message, which runs after that frame's style, layout and paint) the sample notes whether the region changed or such a callback ran since the paint before; it ends at the first paint after the last of them, once 2 paints in a row found neither and no such callback is still asked for. The quiet paints are not in its time. A no-change redraw that changes nothing in the panel so ends at the paint after the panel's draw callback ran: the marker is the gate's count, not a hook in the console's code. A region still changing after 1,000 paints fails the run. Chromium runs with `--disable-frame-rate-limit --disable-gpu-vsync`, so a frame comes as soon as it is needed and no wait for a vsync is in the sample. While a sample runs, no fetch answer and no server event (SSE) reaches the console (the gate holds them), so a Recently played page or a QueueChanged lands after it; a timed edit holds them from its send, letting only its own answer through. That closes the race the profile found: the node tells the console of the new queue as soon as playback has it (`queue_edit` sends `QueueReplace`, then reads the queue back before it answers), the SSE `QueueChanged` makes the console ask `GET /api/player`, and when that answer landed before the edit's own, the console drew the queue from it before the sample began; the edit's answer then changed nothing (`applyQueue` emits nothing for the same queue) and the sample held an empty frame or the tail of that earlier paint. That is in the code, not yet seen on stage2: it would give the 0.5–44 ms samples, and the edit scenarios are where the medians split (one-row, Alt-move); the re-measure shows whether any remain. What the rule above puts in the sample: work in frame callbacks asked for since its start, utsikt's `schedule` (a `requestAnimationFrame`) among them, and any change of the region up to 2 quiet paints after the last of them; these are the only deferrals on these paths today. What it does not: a timer that fires later than 2 quiet paints, and work that waits on a fetch the gate holds (it runs after the sample). narrow.js's `matchSet` asks nothing while no filter or search is on (it gives `null` at once), so it deferred nothing here. Between samples the harness waits until no request is in flight. The browser runs on the machine that runs the recipe, so `cpu` (DevTools CPU throttling) stands in for a phone.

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

## Measured again (2026-12-25, harness d9788933, stage2 console 2bdd381f, 967 tracks)

p95 in ms at 60 / 967 / 1,000 / 10,000 rows, cpu 1 (JSON: `target/measure/upnext-utsikt-2026-12-25T22-11-04-631Z.json`, cpu 4: `…T22-15-34-240Z.json`):

| target / scenario | p95 |
|---|---|
| panel no-change | 15.0 / 24.0 / 11.2 / 30.1 |
| panel one-row | 46.5 / 37.3 / 35.0 / 70.5 |
| panel Alt-move | 21.4 / 31.8 / 23.8 / 36.0 |
| closed panel no-change | 11.2 / 19.8 / 12.1 / 15.1 |
| closed panel one-row | 29.6 / 33.8 / 29.3 / 42.2 |
| view (DOM, with the closed panel) no-change | 77.1 / 75.0 / 76.9 / 78.2 |
| view one-row | 210.8 / 100.7 / 100.5 / 139.6 |
| view Alt-move | 240.6 / 95.8 / 98.5 / 102.0 |

No fast samples remain (none under 40% of its median); a slow tail does (a few samples 2.5x the median, mostly at cpu 4). At cpu 4 every p95 is over 16 ms (panel 58–630, view 342–1,635). The utsikt panel's no-change is near 16 ms; its one-row change and Alt-move are 2–4x over, and so is the DOM view, by 5–15x.

## The panel's one-row edit profiled (2026-12-25, Ludwig question 1063; devops, stage2, `#/settings` with the full player open)

About 39 ms of work per one-row edit at 967 rows (harness median 34 ms):

- utsikt's reconcile, about 13.7 ms, in **two** draws of about 6.9 ms. The second draw is ours and changes no DOM: each row watches its size (`measure: true` in `upNext.ts`, the watch in `trackRow.ts`, for a drag's drop place), a new row's ResizeObserver reports at once, `update` stores the height on `row-resized`, and the unchanged state is drawn again.
- Our row views, about 1.9 ms (every row's view is built on every draw).
- core.js's edit path, about 1.8 ms (`editQueue` → `applyQueue` → the `queue` listeners: the player bar's `render`, `updateCounts`, `syncPanels`). Its `$$` is 0.35 ms here; the 12 ms seen before was the same query over `#/queue`'s much larger DOM, which S2 shrinks.
- Style, layout and paint, about 23 ms (style 1 ms for the new row's 71 elements; layout 7.3 ms for 140 of 2,969 objects; paint 7.3 ms). The changed row really changes, so memo can't remove this.

At 10,000 rows the panel still draws about 60 rows; the extra 4–5 ms is O(n) work on every `queue` event: `syncPanels` (`synced()` copies and maps every hash, `update` and `view` run `rowKeys` over all of them, `Object.fromEntries` over the heights).

Estimated: memo (utsikt v0.20.0) saves about 14 ms; dropping the second draw about 7 ms (less once memo is in); making the sync incremental about 3 ms at 10,000 rows. What remains, about 23 ms, is native work on the changed row.

Files: the session's scratchpad `profile-panel/` (122 CPU profiles, 20 traces, the served JS the lines refer to).

## After the panel speed-up (2026-12-26, develop 456362dd, stage2 console asset c3afaeca)

utsikt v0.21.0, memo on Up next's rows, one draw per edit, the sync per drawn row (Joakim, Ludwig question 1084). p95 in ms at 60 / 967 / 1,000 / 10,000 rows, before → after (JSON: `target/measure/upnext-utsikt-2026-12-26T02-00-47-896Z.json` cpu 1, `…T01-56-31-093Z.json` cpu 4):

| target / scenario | cpu 1 | cpu 4 |
|---|---|---|
| panel no-change | 15–30 → 6.1–7.7 | 58–191 → 25–28 |
| panel one-row | 35–71 → 18.8–26.4 | 160–630 → 84–94 |
| panel Alt-move | 21–36 → 17.2–25.0 | 109–435 → 72–83 |
| closed panel one-row | 29–42 → 17.5–20.1 | 122–538 → 62–70 |
| view (DOM) one-row | 101–211 → 82–117 | 363–1,550 → 363–379 |

The panel's no-change is under 16 ms; its edits are 1–10 ms over it at cpu 1, the rest being the changed row's layout and paint (as profiled). 10,000 rows now cost about what 967 do (a few ms more on an edit). No fast samples; two slow tails at cpu 1.

## S2.1 built (2026-12-26, `feature/upnext-view`, utsikt v0.22.0, not merged)

The `#/queue` view is a second root of `upNext.ts` (ADR-071, Proposed): `queueView` draws Now playing, the count, the filter bar and the rows, paged by 60; the narrowing (all, matched, failed) is a field of its state, and reordering is off while it narrows. The header and its column resizers are `columnHead.ts` (utsikt's separator), for the panel too, where the compact layout hides them. queue.js feeds every mounted root from one snapshot; the `[data-qcount]` pills are found once. A row is found on the page by the queue index the root last drew it at (`li[data-at]`). Left in the DOM world:

- the topbar, narrow.js's bar above the view, and Recently played below it (S3);
- lists.js's `rowNav` moving the focus between utsikt rows (S2.2);

## S2.1 measured (2026-12-26, develop d049156b, stage2 console asset 9e8181ea, utsikt v0.24.0)

The harness at 60, 967, 1,000 and 10,000 rows; p95 in ms, cpu 1 (before S2.1 → after):

| | before | after |
|---|---|---|
| view no-change | 75–78 | 18.0–20.8 |
| view one-row | 82–117 | 29.5–35.4 (43.7 at 10,000) |
| view Alt-move | 82–117 | 30.6–36.9 |
| view first draw | not measured | 79–89 |
| panel no-change / one-row / Alt-move | 6–8 / 19–26 / 17–25 | 6.6–6.9 / 21.5–25.5 / 19.3–24.2 |

The view's samples include the closed panel's redraw in the same frames (4.5–6.1 ms no-change), so the view's own no-change is about 13–15 ms, as planned. Its cost is flat in queue size. cpu 4 is noisy (view no-change 103–282 ms, one-row 157–370). Sample JSONs: `target/measure/` in the main checkout.

## S2.2 built (2026-12-26, `feature/upnext-focus`, utsikt v0.24.0, not merged)

Up next's rows, in the panel and the view, take their focus from the root's state (utsikt's `focus: { when }`). Up/Down, j/k, Home/End and g/G on a row give `row-step` (lists.js `rowStepAction`, which rowNav reads too); `update` moves the Tab stop among the rows the view shows and counts the ask; the row it went to carries the count (`RowIn.focusAsk`), and the draw focuses it and scrolls it into view. utsikt stops the key's default, so rowNav leaves these rows. Only a step's row carries the ask: a redraw from an event, a row removed above, or the head leaving Up next (a new first row as the Tab stop) moves no focus. Down from the last drawn row draws the next page of 60, and the ask comes in the frame after that draw, since utsikt focuses no row a draw creates; End goes to the last drawn row, as rowNav did, until windowed rows (S2.3). Left in the DOM world, for S4: rowNav's j/k/g/G from the bare page into a list, and Esc letting go of a row.

## S3.1 built (2026-12-26, `feature/list-model`, utsikt v0.24.0, not merged)

One model for every utsikt track list (ADR-072, Proposed; plan approved in Ludwig 1265): `trackListView.ts`, taken out of `upNext.ts`. It holds the rows' UI state, the pure update of every row, list and column action, the list's view, the shared effects and their runner, and `mountList`. A list is data: its items (hashes, plays, unavailable lines), a `ListKind` and a `Narrow`. Owners turn the model's `moved`, `quick` and `menu` effects into their own; an owner's effect that reaches the runner is reported.

- **Up next** is a list of it, with no visible change: `upNext.ts` went from 938 to 328 lines and keeps the queue edits, Clear, Now playing, the count, the filter bar and the panel/view split. Its tests are unchanged but for `queue` becoming `items` in their `synced()`.
- **Recently played** is a root of it (`recentlyPlayed.ts`): kind `history`, a played-at end cell told from the time it was fed, a swipe to the right queues last, More (or Retry) asks queue.js's loader for the next page. Not windowed yet. queue.js feeds it on the player, tracks, marks and notation events; only a play that starts reloads it.
- **`trackRow.ts`:** `RowIn` is a union of a track's row and an unavailable line's (parity with lists.js's `unavailableRow`; a line with no end cell has no tabindex, and steps go past it), the end cell, and `trackRow(r, c, pos)` with `aria-posinset`/`aria-setsize` on the li, outside the memo.
- **`rowWorld.js`:** the node, the world, the store's snapshot and the kept widths, shared by every root's page.
- Left in the DOM world: lists.js's `opts.markCurrent` (still read by trackRow.test.ts's parity cases for Up next and Recently played), everything else of lists.js and trackList.js but `MOVE_ITEMS`, which moved to the model.

## S3.2 built (2026-12-26, `feature/list-window`, utsikt v0.25.0, not merged)

Every utsikt track list is windowed (ADR-072): Up next's panel and `#/queue` view, and Recently played.

- **What is seen:** `#/queue` and Recently played scroll with the page (`watch.viewport` on each list's `ul`, page autoscroll during a drag); the full player's panel scrolls in its own `ul` (its height from `watch.resized`, its top from its `scroll`), with "N tracks" under it. There is no Up next sheet: on a phone, Up next is `#/queue`.
- **Rows:** one height per layout, 60px wide and 81px compact (two lines) at a 16px root font, made from the root font size (`rowPx`, `remPx()` in the world). `windowOf(s)` is the one window, read by the update and the view.
- **Keys:** PageUp and PageDown move a page (`page(s)`: the rows seen, less one) on utsikt rows; rowNav leaves them to the browser on DOM rows. Home and End reach the real ends. With utsikt v0.25.0 (#51) a step's row is drawn and focused in one draw; kept drawn: the Tab stop, the dragged row, the open menu's row and the swiped row.
- **Drag:** the drop place is arithmetic, by row heights and the scroll under the drag.
- **Removed:** paging by 60 (`PAGE`, `shown`, `more`, the sentinel), the row measuring (`heights`, `measure`, `rows-measured`, `dropAt` by heights) and the focus workaround (`focus-drawn`, `focus-asked`). Recently played's More stays.

## S3 library harness built (2026-12-26, `feature/measure-library`, not merged)

`just console-measure-library <node> <label> [cpu]` measures the library's Tracks tab (`#/library/tracks`, samples watching `#view`, rows `#view ul.trows li[data-at] .trow[data-mid]`, the same markup in today's DOM list, views.js `viewLibrary` → trackList.js → lists.js `pagedList`, and in S3.3's utsikt list). `just console-measure-library-compare <a.json> <b.json>` pairs series by target, length and scenario. Lengths: the node's own catalogue (stage2 about 975), then 1,000 and 10,000 rows of a made-up catalogue (Joakim, Ludwig 1265): the gate answers the browser's `GET /api/tracks` with the node's tracks and then copies of them (made-up hashes, a " · synthetic N" title, added 1970-01-01, every other field kept), so nothing is written on the node for it; those series carry `catalogue: "synthetic"` in the JSON and are marked in the tables. Scenarios, 3 warm-ups and 20 samples each: first draw (the router mounting the route), no-change (a `player` event), one-row, sort (a click on the title column's `button[data-sort]`), scroll (one viewport down, from the top) and End (an End keydown on the focused first row, dispatched in the page so the sample starts with it). Scroll and End are judged against the 16 ms budget alone (no b/a ratio in the compare, and a sample may change nothing), since the DOM build draws nothing on most scrolls. One-row is real mark calls on the node (Joakim's choice): the console's own `actions.mark`/`actions.unmark` (POST /api/marks) on a drawn track of the node's that is not liked, timed from the answer as Up next's edits are. The answer is applied in place (core.js fires "marks", lists.js repaints the row's heart); the catalogue is not loaded again. After each call the run checks that the row's heart shows it, and waits for a catalogue reload only if a Facts event of the owned log reached the page. No Facts event reaches the page on a node today (#285, console never hears Facts events). The run says per length how many marks repainted in place, how many Facts events came and how many reloads followed. Each call is a fact in the node's log for good: at most 24 per length (72 a run at three lengths), the count said before the run, in the JSON (`markFacts`) and at its end ("N mark facts written on <node>"). Every track it marked is unmarked from the harness (POST /api/marks) on every way out, a failure or Ctrl-C included, after 150 s when a call was cut off, then checked; a mark it cannot take off fails the run loudly ("MARKS NOT PUT BACK", naming the track). It refuses production by name or address, from check-host.sh's `PRODUCTION_NAMES` (read, not copied), with no override, and a playing node or a preview, as Up next's does. The Up next harness and this one now share the gate (gate.ts: the hold, the frame watch, the paint sampling, the timed calls, `calm`, the served catalogue), CDP, the address, the refusals (refusals.ts), the run kit (runKit.ts), the command line (cli.ts) and the stats, tables and compare (results.ts); Up next's plan and numbers are unchanged. The `dom` baseline was taken on stage2 on 2026-12-26 (asset 9ceeb22d, cpu 1, 967 real tracks, 72 mark facts), and the `utsikt` build is measured the same way once S3.3 is on stage2. A seventh scenario, no-change deep, is a `player` event with the page scrolled to row 1,000, from a fresh list at the top, the same steps each sample (libraryProbe.ts `deep`), at every length with a row 1,000. It measures what windowing removes: today's list draws again every row it has paged in on each event (views.js `refresh({keep: true})`, trackList.js `redrawList`). Its p95 in the baseline is 2.4 s at 1,000 rows and 1.7 s at 10,000. The probe is tested in the fake browser over trackList.js's DOM list (standing in for views.js), with the console's own event stream (core.js startSync) carrying only the events a test sends: the mark through `actions.mark` and its timing, settle (the heart repainted and no reload; a Facts event held while timed, then its reload 2 s later; another log's ignored; a reload that never lands, said after 5 s), End, the sort click, the served catalogue and the drawn rows; the run with a stubbed page and a fake node. After review: a mark whose heart does not show it, or one followed by a Facts event whose catalogue reload does not come within 5 s, fails the run, naming the sample (the first stage2 run, 2026-12-26, failed on a reload that no event would bring); a call the run stopped on without knowing whether it landed (cut off, or said not to land) is counted from the node's marks afterwards; a `PRODUCTION_NAMES` entry that is not a plain `[a-z0-9.-]+` name is refused, never read as no production (the JS tests read the real check-host.sh); and the compare pairs a series only with one of the same catalogue, never real with synthetic. Every length, and every scroll and End sample, starts from the library mounted anew at the top (its first page of rows): the first stage2 run drew the made-up lengths where the last End left the page, and End paged 60 more rows in each sample, so first draws took 6–9 s and End 1.5–3 s from the harness's own leftovers (from the top: 70–80 ms, as the real catalogue).

## Library DOM baseline (2026-12-26, stage2 console asset 9ceeb22d, harness 576a671d, cpu 1, machine idle)

`target/measure/library-dom-2026-12-26T16-38-56-198Z.json`; 1,000 and 10,000 rows are synthetic. p95 in ms:

| rows | first draw | no-change | one-row | sort | scroll | End | no-change deep (row 1,000) |
|---|---|---|---|---|---|---|---|
| 967 | 78.2 | 59.4 | 17.7 | 69.4 | 1.8 | 78.0 | – |
| 1,000 | 70.5 | 61.7 | 22.3 | 71.8 | 1.2 | 170.6 (median 76) | 1,168 (median 913) |
| 10,000 | 126.5 | 88.7 | 20.7 | 134.8 | 1.1 | 83.2 | 1,286 (median 1,037) |

A mark repaints its heart in place: no Facts event reached the page and no catalogue reload followed (#285). The harness runs on stage2 wrote 336 mark facts in all (each liked, then unliked).

## S3.3 built (2026-12-26, `feature/library-list`, utsikt v0.25.0, not merged)

The library's Tracks tab (`#/library/tracks`, which is also the search) is a root of the track list model (`libraryTracks.ts`, ADR-072): the whole catalogue in the store's sort, windowed in the page (`scrolls: "page"`), what plays marked, a swipe to the right queues last. The tabs, the narrowing bar (narrow.js) and the bulk bar stay views.js's DOM; the Albums, Artists and Playlists grids are drawn as before.

- **Feeding:** views.js sorts the catalogue's hashes only when the catalogue or the sort is new (`sortTracks`, kept by `store.order` and `store.sort`), and dispatches `sourced` with them and the store (rowWorld.js `rowSource`, which now carries the sort) on the player, marks and notation events, and on each answer of the bar, which it also dispatches as `narrowed` (`narrowOf(state, ctx, data => data.tracks)`). A player event refreshes nothing on this tab: only the rows of what stopped and started playing change, and only their class. The root is mounted at the bar's first answer, so a narrowing kept from before draws narrowed at once.
- **The model:** `Narrow` carries the filter groups on (`matched.filters`) and why a search failed (`failed.reason`, errors.js `reason`), so the notes are drawn from the state: the search failed, no music yet, nothing matches these filters, or no matches. `shownItems(items, narrow)` applies a narrowing for the model's rows and the bulk bar (views.js still filters the catalogue itself for the tabs' counts and the grids, until S3.4/S4); a sync with the same items keeps the rows found without a pass. `ListSource.sort`, `ListWorld.sort` and the `sort` effect: a sorted list's header (columnHead.ts `sort`, `Column.sortKey`, `col-sort`) draws trackList.js's `button[data-sort]` with its `aria-label` ("Title / Artist, sorted ascending"), and a click sorts the store (narrow.js `setSort`), which feeds the rows sorted anew.
- **Moved:** the failed-search and filters wordings to listViews.ts (narrow.js derives its `searchFailedNote` from them). Which note a library tab shows is one pure rule, libraryTracks.ts `libraryNote({ failed, catalogue, shown, filters })`, read by the Tracks tab and views.js's grids alike.
- **After review:** a failed search's note no longer adds "Try again in a moment." to the reason: errors.js `reason` alone says when to try again (a 503, a 5xx), so it is said once; offline reads "The node did not answer." alone, as in every other failure note.
- **Sorted again after Set energy:** a mark's or Set energy's answer puts the node's copies of the changed tracks in the catalogue (core.js `settled`) and fires "marks", with no catalogue reload (#285). Today's DOM list sorted again on the next player event; the root's rows are sorted only when the catalogue or the sort is new, so views.js keeps each track's sort key as sorted (logic.js `sortKeyOf`, the one `trackComparator` reads) and sorts again when a changed track's key is another (energy, after Set energy; any key the node's copy changes), then draws the bar's answer again (the bulk bar's order too). A mark that changes no key, and every player event, sorts nothing. Measured in Deno on a dev machine at 10,000 rows: sorting with the keys 14 ms median by energy (ties broken by hash), 3.4 ms by title; the marks check and the root's sync with the new items under 1 ms. Tests: Set energy re-orders an energy-sorted list and a player event then changes no node; a changed key re-sorts a list sorted by each of title, artist, album, bpm, added and energy; a mark that changes no key keeps the order and draws only its row.
- **Left:** views.js's grids still redraw through trackList.js `redrawList` (with no list); everything else in trackList.js stays for Marked, the collection pages and the workbench (S3.4, S4).
- **Tests:** `libraryTracks.test.ts`, the route on the fake page behind a fake node: the sorted rows and header, a sort by a click (and back), a player event changing only the two rows' class (nothing else, the same nodes), a search narrowing (rows, bulk bar, tab counts), no match, filters that match nothing, a failed search (offline, 503, 500), a grid tab's notes, the note rule itself, no catalogue then one, End and Home on 10,000 rows, a mark repainting the same heart, and the bulk bar's Queue last on the narrowed rows in their order. `columnHead.test.ts` draws the sort buttons. JS budget 184 to 185 KiB (measured 189224 B).
- **Measured on stage2** (2026-12-26, console asset 8f7d3d27, cpu 1, machine idle; `target/measure/library-utsikt-2026-12-26T17-28-42-997Z.json` and `upnext-utsikt-2026-12-26T17-36-16-471Z.json` in the main checkout). p95 in ms, against the DOM baseline above:

| library rows | first draw | no-change | one-row | sort | scroll | End | no-change deep |
|---|---|---|---|---|---|---|---|
| 967 | 268 (DOM 78) | 7.3 (59) | 10.9 (18) | 24 (69) | 67 (1.8) | 55 (78) | – |
| 1,000 | 269 (71) | 7.9 (62) | 11.3 (22) | 25 (72) | 75 (1.2) | 55 (171) | 19 (1,168) |
| 10,000 | 320 (127) | 7.0 (89) | 11.8 (21) | 65 (135) | 91 (1.1) | 43 (83) | 19 (1,286) |

  Up next's `#/queue` view first draw: 252–268 at 60, 967, 1,000 and 10,000 rows, against 84–96 before S3.2; its redraws and the panel's stay 4–18. The first draw and the scroll are the two slowdowns below (S3 draw cost).

## S3 draw cost (2026-12-26, `feature/list-draw-cost`, not merged)

The first draw's flat ~250 ms and the library scroll's 62–91 ms, found by timing every frame callback, ResizeObserver callback, focus call and scroll in the harness's browser against stage2.

- **First draw: a draw and a measure every frame of the view's fade.** `.view` fades in (app.css: `translateY(4px)` over .24 s), which moves the list a fraction of a pixel each frame. utsikt measures a list in the page (`watch.viewport`) in the frame after each draw, so each frame told a new place. The update kept the state, since the rows were the same, but utsikt's `start` draws after every action, and that draw asked for the next measure. So there was a draw and a forced layout every frame until the fade ended (the list's top 258 → 254 px over 120+ frame callbacks), and the sample ran as long as the fade. Fix: `mountList` draws a state only once, and counts it as drawn only once its draw has ended, so a draw that threw is tried again by the next action. The loop now stops at the first place that draws the same rows.
- **Scroll: the harness's page had no focus.** Headless Chromium gives the page no focus, so no `focusin` fires. The probe's focused first row never became the list's Tab stop (trackRow.ts `focusin`), and the scroll's draw windowed it away. utsikt then gave the focus to a row near it with a plain `focus()`, which scrolled the page back (813 → 178 px) and drew the rows twice. A person's focused page hears the `focusin`, keeps the row drawn and never jumps. Fix: both harnesses open the page through `openConsole` (measure/cli.ts), which turns on focus emulation (`Emulation.setFocusEmulationEnabled`) and refuses a page without `document.hasFocus()`. The DOM baseline above was taken without focus emulation; its list has no windowing to lose the focus in.
- **Numbers, not deployed:** measured with a scratch harness that served the fixed trackListView.js in place of stage2's (asset 8f7d3d27 otherwise), in the harness's browser at cpu 1. Up next's queue was faked in the browser only, and nothing was written on the node. Library first draw at 1,000 rows: 255–285 → 34–46 ms. `#/queue` view at 60 and 1,000 rows: 246–270 → 34–46 ms. Library scroll at 1,000 rows, with both fixes: 40–66 → 19–28 ms. What is left of a scroll is one draw (5–7 ms of script), its layout and paint (~11 ms), and one frame of lag. 10,000 rows and the other scenarios are to be measured again once this is on stage2.
- **Asked of utsikt (Ludwig 1293), done in utsikt v0.26.0 (2026-12-27, `feature/utsikt-0.26`, merged):**
  - `start` skips the draw when `update` returns the same state; that would take the loop away in utsikt itself. Done (utsikt#53, #56): `start` views only a new state, a kept state writes back only the elements an event acted on, and `watch.viewport` is measured only after a draw that changed something. `mountList`'s own same-state skip is gone; its screen is the state and its views, so a kept state is the same screen.
  - an action from the measure frame (`watch.viewport`) is drawn in the same frame, not the next (today `schedule` is a requestAnimationFrame inside one). Done (utsikt#54): one frame queue per page, `pageFrames.ts`, given to every root's renderer (`frames`) and app (`schedule: frames.draw`): the pages, the track lists and the overlay layer.
  - `refocus` focuses with `preventScroll`, so a lost focus never scrolls the page away from where the user is. Done (utsikt#55): focus the renderer moves on its own doesn't scroll the page.
- **Next, perhaps:** a list in the page could start from the window's height rather than 0. Its first draw would then draw the rows seen at once, not 4 rows and then the rest a frame later: about one frame and one draw saved.

## S3.1–S3.3 measured with the draw-cost fix (2026-12-26, develop 4b349912, stage2 console asset 804ed1d8, cpu 1, machine idle)

`target/measure/library-utsikt-2026-12-26T18-30-05-653Z.json`, `upnext-utsikt-2026-12-26T18-34-25-580Z.json`. p95 in ms, library DOM baseline → utsikt:

| rows | first draw | no-change | one-row | sort | scroll | End | no-change deep |
|---|---|---|---|---|---|---|---|
| 967 | 78 → 51 | 59 → 7.9 | 18 → 12 | 69 → 26 | 1.8 → 25 | 78 → 40 | – |
| 1,000 | 71 → 36 | 62 → 7.2 | 22 → 13 | 72 → 24 | 1.2 → 23 | 171 → 44 | 1,168 → 11 |
| 10,000 | 127 → 83 | 89 → 6.6 | 21 → 12 | 135 → 69 | 1.1 → 21 | 83 → 36 | 1,286 → 19 |

Up next, `#/queue` first draw 246–268 → 34–37 ms at every length; the other scenarios are as before (view no-change 8–10, one-row 15–18, panel 4–14). Scroll now draws (the DOM list drew nothing until its next page) and is judged against the frame budget only.

## S3.4 built (2026-12-26, `feature/page-lists`, utsikt v0.25.0, not merged)

The library's Tracks tab, Marked, and the album, artist and playlist pages draw their lists as panes of one module, `rowPane.ts`. It is trackList.js `narrowedTracks` without the DOM rows' hooks.

- `rowPane(o, view)` is the pane under a bar the page draws itself. The library uses it, since its grid tabs share the bar. The pane takes each of the bar's answers.
- `narrowedRows(o)` is narrow.js's bar over a pane, for the other four pages.
- The options are `kind`, `rows` (`{ order: "sorted", keep? }` or `{ order: "own", tracks() }`), `empty: { missing(), none }`, `above(rows, narrowed)`, `onChange` and `setOf`. `narrowedRows` adds `key`, `instance` and `placeholder`.
- The bar stays narrow.js's DOM, and so do the library's bulk bar and the artist's album grid (`above`), and a collection's header (`onChange`).
- libraryTracks.ts's own root is gone. What is left there is the tab's kind, its notes and `libraryNote`.

- **Kinds** (trackListView.ts `pageKind`, which the library's Tracks tab uses too): what plays is marked, a swipe to the right queues the track last, and the list scrolls with the page. Marked and an artist are sorted in the store's sort, with the sorting header. An album is in its own order, with track numbers. A playlist is in file order, read-only, with line numbers and its unavailable lines (no tabindex, and steps go past them).
- **One sort:** `sortedHashes()` holds views.js's former sort-key cache. It sorts the catalogue's hashes again only when the catalogue or the sort is new, or when a changed track's key differs from the one it was sorted by. A sorted pane keeps its tracks from that one sort, so the Tracks tab, Marked and an artist sort nothing on their own.
- **Feeding and events, in one place:**
  - Every answer of the bar reads the items and feeds `sourced` and `narrowed`.
  - The catalogue asks the bar again, which is left alone while it is typed in (`catalogueRefresh`, which the library's grids use too).
  - A player or notation event only feeds `sourced` with the same items, so it changes only the cells it affects, and the header is not drawn again.
  - A marks event asks the bar again while the pane is narrowed, since a mark filter's or an energy range's answer changes with the marks (narrow.js empties its answers on "marks"). The DOM pages did so, and the Tracks tab had lost it in S3.3. Unnarrowed, it reads the items and feeds them, with no bar re-ask. Either way it sorts again only if a key moved, as after Set energy. On Marked, a removed heart takes the row out. "No music yet" is one note: collections.js `NO_MUSIC` is libraryTracks.ts `NO_MUSIC_NOTE` with the link back.
  - While the items read the same, the root keeps them and the page's DOM around it is left alone.
  - The rows shown come from `shownItems` in the pane alone, for `above` and `onChange`.
- **Notes from the state:** `listNote(shown, { missing, none })` is the one rule, in the library's order: a failed search first, then the page's note for no items with its link ("No music yet", "Album not found", "Empty playlist", "Nothing marked yet"), then the filters' note, then the page's words for no match. `libraryNote` is that rule with the library's notes. A page under `narrowedRows` hides its bar while it has no tracks, as before. `listViews.ts` `note` takes the link.
- **Read-only playlist:** no drag handle, Alt+arrows move nothing, and a swipe to the right queues the line's track last.
- **The window follows the grid:** an artist's album grid shrinks with a narrowing, and utsikt reads the list's place again after the root's draw, so the window follows.
- **Retry advice, from errors.js alone:** `reason` (and `nodeWords`) add " Try again in a moment." for each class where trying again can help, the classes of `isDown`:
  - no answer: "The node did not answer. Try again in a moment.", which a failed search had lost in S3.3;
  - a 503;
  - any 5xx, in the node's words or ours, with a full stop added to words that lack one.
  - A refusal (400, 403), a gone (404, 410), a conflict or any other status gets none.
  - The playlist page's load failure no longer adds its own "Open it again in a moment.", and no caller of `reason` adds its own advice now. A failed load's "Try again" button still follows the note.
- **Left in the DOM world:** `narrowedTracks`, `trackList()`, `unavailableRow` and `pagedList` are now reached only from the workbench, plus trackRow.test.ts's parity cases and the library probe's test. `narrowedTracks`'s `above` lost its last caller and is gone. views.js's grids still use `redrawList`.
- **Tests:** `rowPane.test.ts` covers the four routes on the fake page behind a fake node:
  - Marked: sorted with sort buttons; a player event changes only the two rows; a heart takes a row out; nothing marked; narrowing, no match and a failed search.
  - Album: its own order and numbers; narrowed header buttons, which a player event leaves alone; not found, with its link and no bar; a mark repaints the same heart; End and Home on 3,000 tracks.
  - Artist: sorted with the grid of the shown rows; the window follows a grid that shrinks by 1,000 px with a narrowing.
  - Playlist: line numbers; an unavailable line drawn without a tabindex, which Down and Up go past; the header counts it; a player event changes only its row; a narrowing never shows it; empty and failed notes.
  - The note rule itself.
  - Each retry class, on a playlist's load and in a search.
  - Set energy reorders Marked and an artist page sorted by energy, and a player event after it changes no node.
  - An unnarrowed marks event that moves no key keeps the same sorted array, asks the bar nothing and draws only its row. A narrowed one asks the bar again.
  - Under a Liked filter, un-hearting takes the row out; under an energy range, Set energy out of it does. Both on an album and on the Tracks tab. The test page runs narrow.js `init`, as app.js does.
  - The playlist page is read-only.
  - `errors.test.js` tests the advice by class. The library's tests (`libraryTracks.test.ts`) pass unchanged on the pane, but for the offline search's advice.
- **Budget:** the JS budget goes from 185 to 187 KiB (measured 190970 B).

## S3.4 on stage2 (2026-12-26, develop e7e02e2c, console asset 0a6f681d, cpu 1)

The library harness after the Tracks tab moved onto the shared pane (`target/measure/library-utsikt-2026-12-26T20-07-14-100Z.json`): p95 within 3 ms of 804ed1d8 everywhere, first draw at 10,000 rows 83 → 49 ms. The deep no-change median at 10,000 rose 9 → 18 ms (p95 unchanged at 19). The four pages were not drawn by hand yet. The harness runs have written 552 mark facts on stage2 in all, each put back.

## S4 workbench harness built (2026-12-27, `feature/measure-workbench`, not merged)

`just console-measure-workbench <node> <label> [cpu]` measures the playlist workbench; `just console-measure-workbench-compare <a.json> <b.json>` pairs series by catalogue (length and kind), playlist length and scenario. Read-only (Joakim, Ludwig 1312): nothing is written on the node.
- **Route and rows:** `#/playlist/mdma-measure-workbench/edit`, samples watching `#view`. Rows `#view [data-pane="lib"|"pl"] ul.trows li[data-at] .trow[data-mid]`:
  - today's DOM: workbench.js's `section.wb-pane[data-pane]` around trackList.js `narrowedTracks` → lists.js `pagedList` rows (the bar's pane tabs carry `data-pane` too, on buttons that hold no list);
  - S4.2/S4.3's utsikt panes (the design's section 5): the same sections around rowPane.ts `narrowedRows`, with trackRow.ts's `li[data-at]` and `.trow[data-mid]`.
- **Data, labelled synthetic in the JSON:** the gate answers the playlist's GET itself (gate.ts `serveGet`, new): the node is never asked for it, and the answer is never held, since it stands for no server event. Playlists of 60 and 1,000 lines over the node's tracks in turn, so every line has its track in every catalogue; each starts at the track at its length, so the two differ from their first line (at 967 tracks). Catalogues: the node's own, then 1,000 and 10,000 made-up rows, the library harness's (`lengths`, `syntheticCatalogue`). Six steps at 967 tracks.
- **Scenarios, 3 warm-ups and 20 samples each, every sample from a fresh top** (the workbench mounted anew at the top of the page): first draw (the playlist's load included), no-change (a `player` event), library scroll (one viewport), library End (on the focused first library row), cursor step (ArrowDown on the focused first playlist line). Scroll and End are judged against the budget alone, as the library's. A scroll that moves nothing fails, and so does a step that leaves the focus on its line; before a step's samples, the run checks that the playlist pane draws the served lines at their places and that its heading's count is the served length.
- **Refusals:** production by name or address (check-host.sh's `PRODUCTION_NAMES`), with no override; a playing node or a preview. `productionRefusal` now takes the harness's reason.
- **Tests:** the plan, the served playlist, the gate's served answer and the pairing (`measureWorkbench.test.ts`); the probe on today's real workbench.js in the fake page behind a fake node, its selectors against the DOM panes, and the node sent only reads (`measureWorkbenchProbe.test.ts`); the run with a stubbed page (`measureWorkbenchRun.test.ts`).
- **Next:** devops takes the `dom` baseline on stage2 before S4.2 merges.

## S4.1 built (2026-12-27, `feature/preview-deck`, not merged)

The first slice of S4 (the workbench on utsikt; plan approved in Ludwig 1312). The preview timeline left the rows, while both panes are still DOM.

- **The deck:** one `.wb-deck` per workbench (workbench.js `previewDeck`), under the panes. It says "Previewing “title” · artist" and holds the timeline (timeline.js `timeline(el, t)`, which was `timeline(li, t)`).
  - It shows whatever the node previews, also when narrowing hides every row of the track, and is hidden (its timeline gone) while nothing is.
  - It is painted on every player and "tracks" event, but `timeline(el, t)` draws again only what is out of date: another track, a `spectrum_url` the drawn one lacked (a reload or deep link draws a placeholder track before the catalogue loads; a spectrum computed elsewhere), or a fetch that failed (marked `data-failed` by `withTimeline`). Otherwise it stays as drawn, its playhead on player.js's clock. The title follows the catalogue.
  - It is sticky at the bottom above the player bar (`--deck-bottom`: above the floating bar and the tab bar on a phone, above the bar from 1024px). While it shows, `html.wb-decked` sets `scroll-padding-bottom` from the deck's height (`--wb-deck-h`, from a ResizeObserver), so a focused row is kept clear of it.
- **Rows:** no row holds a timeline. `decorate` is gone from the library pane, and in the playlist pane it is only `editable` (Delete). Rows still show as previewing.
- **timeline.js:** every behaviour stays (pins, the overview with seek, compute-waveform, the profile picker, beat steps and step size, the document keys, the focus kept across a redraw). One change: `releaseTimeline(hash)` (the editor closing) now draws the previewed track's timeline again from the same cached object, so the editor's grid and cue edits show in the deck. Before, the next player event redrew the rows and so the timeline.
- **PageUp/PageDown:** unchanged. DOM rows leave them to the browser, and the timeline takes them while previewing.
- **Tests:** `workbench.test.ts`, the first tests of the workbench, on the fake page behind a fake node, with player.js's own wiring (position events feed its clock):
  - the deck: hidden with no preview; one timeline, in the deck, named after the track, and none in a row; a preview already on when the page opens; a player or tracks event for the same preview leaves it as drawn; it follows a preview to another track; it hides when the preview ends, and plain playback shows none; it shows with both panes narrowed past the track; `html.wb-decked` and `--wb-deck-h` while it shows, off when the preview ends, gone after leaving the page mid-preview;
  - drawn again: a preview before the catalogue loads, once it has; a spectrum computed elsewhere; a failed fetch, at the next player event, after which the keys work;
  - the timeline: Left/Right, Shift+Left/Right, PageUp/PageDown from a told position; 1..7 and a missing 8; `.`/`,`; no keys without a preview; an overview click (snap) and Alt+click (free); Compute waveform (queued); a profile picked is kept and shown after a redraw; the focused control survives a redraw;
  - the editor: E opens it, a hot cue set there (`mh`) is a new pin in the deck once it closes, and 8 then jumps to it.
  - fakeBrowser.ts learnt the `>` combinator, keeps attribute values as text, as a browser does, and its `getComputedStyle(e).getPropertyValue` reads a custom property set on `e` or inherited from above it (all tested).
- **Lines:** code +94 −29 (workbench.js +53 −14, timeline.js +29 −13, app.css +12 −2), tests +487 −10.
- **Budget:** JS measured 192347 B, so 188 KiB holds; CSS 15309 B of 15 KiB.
- **For devops on stage2, by hand:** the deck's layout at 390, 800 and 1280 px wide (one pane under 1024px, both above; the deck above the player bar, and above the tab bar on a phone); with a preview on, Down through the library's last rows and Tab into the playlist's: the focused row is never under the deck; Left/Right, Shift+Left/Right, PageUp/PageDown, `,` `.` and 1..8 while previewing; a seek by click (and Alt+click) on the overview; E on a row and Close, and the deck still runs.

## utsikt v0.26.0 and the workbench DOM baseline on stage2 (2026-12-27, develop 2cca51d5, console asset a960db00, cpu 1, this machine idle)

Up next (`target/measure/upnext-utsikt-2026-12-27T10-46-03-570Z.json`) against 804ed1d8: `#/queue` no-change 8.4–9.7 → 5.8–6.4 ms; one-row and Alt-move about as before (p95 12–22 ms, the highest at 10,000 rows); first draw 33–39 ms; panel 4–14 ms.

The workbench, DOM panes with the preview deck (`target/measure/workbench-dom-2026-12-27T10-50-11-632Z.json`; nothing written on the node). p95 in ms, 60- and 1,000-line playlists:

| catalogue | first draw | no-change | library scroll | library End | cursor step |
|---|---|---|---|---|---|
| 967 | 111–114 | 110–113 | 0.8–1.0 | 50–78 | 7–9 |
| 1,000 | 107–110 | 116 | 1.0 | 51–79 | 7 |
| 10,000 | 190–195 | 144–145 | 2.5–3.2 | 49–80 | 7 |

## S4.2 built (2026-12-27, `feature/workbench-library`, utsikt v0.26.0, not merged)

The workbench's library pane (`wb-lib`) is a root of the track list model: rowPane.ts `narrowedRows`, owned by the new `workbenchRows.ts`. The playlist pane is still trackList.js's (S4.3); nothing structural is deleted yet.

- **The owner** (`workbenchRows.ts`, pure update plus a mount, as `upNext.ts`): `LIB_KIND` (sorted, preview rows, the Add tool, a swipe to the right that is the owner's). `libUpdate` turns the `tool` and `quick` effects and the menu's `add-track` into `add {track}`, and puts "Add to playlist" (primary) first among the menu's own items. The menu's Add names the track the menu was opened on (the `menu` effect's), never a row index: the sorted rows may move under an open menu (a reload, an import, Set energy). `libraryMount(playlist)` is rowPane's `mount`, made with rowPane's `mountOwned` (an owner's update and effect runner; `mountPane` is it with the pane's own), which S4.3's playlist mount uses too; its `add` effect reaches `WorkbenchWorld.playlist.add`, which is workbench.js's `addTrack`: the insert at the cursor's gap, the toast and "(hidden by the filter)" stay the page's.
- **The model** (trackListView.ts, trackRow.ts): `ListKind.previews` and `ListKind.tool` (every kind says them; `pageKind`, Up next and Recently played say false and null).
  - Preview rows: a click previews, and pauses or resumes the previewing row (previewAction, as before); P previews; `preview-step` (Shift+Up/Down) gives the Tab stop and the focus ask to the next track row among those shown, drawn or not, past unavailable lines, and previews it.
  - Preview rows carry `data-previews` and take no PageUp/PageDown (no `row-step`, and `PAGE_KEYS` left out of their `aria-keyshortcuts`): the timeline seeks a phrase while previewing, the browser scrolls otherwise (Joakim, Ludwig 1312).
  - The tool: one button first in the actions cell, "Add “title”", whose click gives `row-tool` and the owner's `tool {key, at}` effect; an unowned one is a fault, said, like `moved` and `quick`. The actions column counts it (`actionsPxFor`).
  - `MenuEntry.primary` reaches the menu as its primary item.
- **rowPane.ts:** `NarrowedOptions` gains `fetch` and `relative` (passed to `narrowedView`); `PaneOptions` gains `filtersNote(state, {text, f, nFilters})`, fed to the root as `Source.filters` and read by `listNote` (the filters' own words, else `FILTERS_EMPTY_NOTE`), and `mount` (`PaneMount`; `mountPane` is the default). `narrowedRows` returns `refreshSoon`, which the page's `syncLibrary` calls when the cursor's neighbours change (`shouldRequery`).
- **Space:** player.js reads `data-previews` in place of the `_preview` expando. The DOM playlist rows carry `data-previews` too, so there is one check; `_preview` is left only for the DOM rows' own preview-step until S4.4.
- **Departures from the design:** `Tool` has only `icon` and `label`; `key` (Delete) and `lines` (focusable unavailable lines) come with the playlist pane in S4.3, which needs them. Of the pane's returns only `refreshSoon` is built; `reread`, `act` and `told` wait for S4.3, which has their callers. `WorkbenchWorld` reaches the root through `libraryMount(playlist)` rather than through rowPane's `world()`.
- **Tests:**
  - `workbench.test.ts`, on the page: the catalogue in the sort under a header that sorts and resizes; a click previews, a click on the previewing row pauses, P previews; every row of the previewed track, in both panes, previewing with its pause button; a player event changes no node in the library pane but the rows of the two tracks (and none for the same preview); Shift+Down/Up previews and focuses; Space on a library row pauses (it fails with the old `_preview` check); PageUp/PageDown page nothing, and while previewing seek with the focus kept; Add at the end, at the gap after the focused playlist line, and "(hidden by the filter)"; the menu's primary "Add to playlist" adds; no music (and no bar), no match, a failed search; a relative key filter asks with the cursor's neighbours and again, debounced, after the cursor moves (the timer run by the test); a relative key that leaves nothing says so in emptyHint's words; a 409 whose current playlist gives the cursor new neighbours makes the library ask its relative bar again (debounced); a marks event repaints the marked library row's heart in place, changing no other node of the pane.
  - `workbenchRows.test.ts`: the kind; the tool, a swipe past the threshold (not a short one) and the menu's Add add the track; Add is first and primary in the menu; the menu's Add adds the track it was opened on after the rows were re-sorted under it.
  - `trackListView.test.ts`: preview rows; `preview-step` past two unavailable lines both ways, with the ask; past the end, or in a list that doesn't preview, nothing; a narrowed list steps among the rows shown, past 500 hidden ones; the tool effect, none without a tool; a primary menu entry; `tool` reaching the runner is a fault. `trackRow.test.ts`: `data-previews`, no page keys, Space not the row's, Shift+Down a step; the tool button first, its label and action. Parity: the DOM preview rows match with `data-previews` and without the page keys. `rowPane.test.ts`: the note rule with the filters' own words.
  - `measureWorkbenchProbe.test.ts`: the fake page's window shows 800 px, since the windowed library pane draws only what is seen; the selectors hold unchanged.
- **Lines:** code +281 −54 (workbenchRows.ts +89, rowPane.ts +91 −21, trackListView.ts +49 −9, trackRow.ts +31 −7, workbench.js +12 −14), tests +461 −12.
- **Budget:** JS measured 193605 B: raised 188 to 190 KiB. CSS unchanged (15309 B).
- **For devops on stage2, by hand:** at 390, 800 and 1280 px: the library pane's rows, header sort and column resizers; a click previews, a second click pauses and resumes; P; Shift+Up/Down previews and moves the focus; Space on a focused library row plays and pauses; PageUp/PageDown on a library row scroll the page with nothing previewing, and seek a phrase while previewing with the focus staying; Add (the plus), a swipe to the right on a phone, and the menu's "Add to playlist" all add at the cursor (focus a playlist line first), and with the playlist filtered past the insert the toast says "(hidden by the filter)"; a key or tempo filter from the cursor: moving the cursor in the playlist asks the library again, the chips say what it resolved to, and a key that leaves nothing says "No tracks mix with …". Then `just console-measure-workbench mdma-stage2.local utsikt` against the `dom` baseline above.
