# #274 (the console's track lists on utsikt): build and measurement log

Moved out of `issues/0274-queue-on-utsikt.md` on 2026-12-27, when the issue passed Ludwig's 64 KiB limit. Each section is as it was written at the time.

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

## S4.2 measured on stage2 (2026-12-27, develop a13bb3ce, console asset 20b25e54, cpu 1)

`target/measure/workbench-utsikt-2026-12-27T12-07-28-491Z.json` against the DOM baseline; the library pane is on utsikt, the playlist pane still DOM. p95 in ms:

| catalogue | first draw | no-change | library scroll | library End | cursor step |
|---|---|---|---|---|---|
| 967 | 114 → 117–145 | 110–113 → 61–93 | 1 → 16–25 | 50–78 → 34–39 | 7–9 → 7–10 |
| 1,000 | 107–110 → 111–170 | 116 → 62–77 | 1 → 16–19 | 51–79 → 39–44 | 7 → 7 |
| 10,000 | 190–195 → 121–219 | 144–145 → 72–87 | 3 → 19–25 | 49–80 → 37–38 | 7 → 8–13 |

A player event is about half the DOM cost; what remains is mostly the playlist pane's DOM rebuild, which S4.3 removes. First draw is not better yet at 967–1,000 rows (two list systems mount); check again after S4.3. The run started at a load of 1.94 on the dev machine.

## S4.3 built (2026-12-27, `feature/workbench-playlist`, utsikt v0.26.0, not merged)

The workbench's playlist pane (`wb-pl`) is a root of the track list model too: rowPane.ts `narrowedRows`, owned by workbenchRows.ts. Nothing calls trackList.js `narrowedTracks` now (`grep -rn narrowedTracks projects/mdma-console/{static,measure,tests-js}` finds only trackList.js itself and comments); lists.js and trackList.js are deleted in S4.4.

- **The owner** (`PL_KIND`, `plUpdate`, `playlistMount`): its own order with line numbers and its unavailable lines in place, preview rows, reorder (the handle, Alt+Up/Down, the menu's Move up and Move down; all off while narrowed, the page's "Clear the filter to reorder" hint from `onChange`), a swipe to the right that queues last, and Remove as its tool: the end button on every line, an unavailable one too, which then takes the focus; Delete or Backspace with no modifier; and the menu's "Remove from playlist (Del)", first among the moves. A move or a menu Remove made on items a new snapshot replaced does nothing (`expect`).
- **The cursor** (ADR-062 §2) is the page's alone; the root holds the copy it is fed (`cursor`) and draws its marker. By cursorLogic.js's rules, unchanged: the focus landing on a line selects it (`followFocus`); Up from the first line that takes the focus puts the cursor before it and Down selects it again, the step swallowed and the focus staying (`firstStop`, `stepCursor`); Esc lets go (`escapeCursor`). Each comes back to the page as the `cursor` effect, read out (`announce`) only when it is not the focus's. The page clamps it on every snapshot, and Undo and Redo put back the one saved with the edit.
- **The focus after an edit** (`refocus`): a Remove's goes to the line after it, a Move's to `to`, else the line that had it; the line it lands on is selected at once, since a moved line that keeps its node gets no new focus event. After Undo or Redo the focus stays at its place and the cursor is the saved one: the asked line's focus event is swallowed once (`kept`). After an add, the inserted line is the Tab stop (`focus-at` without the ask) and the focus stays in the library; "(hidden by the filter)" reads the pane's `told()`.
- **The model** (trackListView.ts, trackRow.ts, lists.js): `Tool` gains `key` (Delete, Backspace too) and `lines`; `focusable(r, c)`; the tool and Delete act on any line (`tool` effect); `lineKeyAction` gives Esc's `let-go` (the `blur` effect, whose runner blurs what has the focus in that row) and Delete; `OwnerAction` (`insertion`, `focus-at`), which no view gives, so Up next's views take none; `firstStop`, `atOfKey`. The marker (`ins-before`, `ins-after`) is drawn on the li from `pos.insert`, outside the row's memo, among the rows shown, drawn or not; the CSS line is inside the li, which clips what overflows. A DOM row leaves Esc to rowNav as before.
- **rowPane.ts:** `mountOwned<S, X, E>` takes an owner (`PaneOwner`: its state `init`, `update` of `Action | X`, `run`), so `paneView` is generic and its cast is gone; `PaneMount<X>`; `narrowedRows` returns `reread()`, `act()` and `told()` (PaneHandle). The library's mount is the same helper.
- **workbench.js:** `followCursor`, `editable`, `reorder`, `tool`, the DOM marker of `paintCursor` (now `sayCursor`), `focusRow`, `roveTo` and `previewRow` are gone. cursorLogic.js `markerFor` and its test went with the DOM marker.
- **Departures from the design:** the marker is in `RowPos` (the li's data), not `RowMarks`, so a cursor step changes no row object. `refocus` (the owner's, around `focus-at`) is new: the design's `focus-at` alone let a moved line's cursor stay behind, and let the focus landing after Undo override the restored cursor. `OwnerAction` is outside `ListAction`, as panels' views can't carry it.
- **Tests:** `workbench.test.ts` on the page: lines, numbers, an unavailable line with its Remove, the count and tab count; empty; a click previews; a player event changes no node in either pane but the affected rows; Alt+Down (focus and cursor follow), the menu's Move up; narrowed: hint, no Alt-move, no moves in the menu, handles off; Remove by button, Delete, Backspace (not with Shift), on an unavailable line, by the menu, each with the focus after it; the cursor at the end, following the focus quietly, before the first line and back, narrowed, Esc (focus gone, read out, the preview and the library's words untouched), Esc on a line, clamped on a 409, renamed when the catalogue loads; the add's Tab stop; Undo and Redo restoring the cursor, and Undo with the focus on a line; the 409 (redrawn, history emptied, read out, Try again at the new version). `workbenchRows.test.ts`: the kind, Remove, the menu, moves and stale ones, narrowed, the swipe, and every cursor rule. `trackListView.test.ts`, `trackRow.test.ts`, `rowKeyAction.test.ts`: tools on lines, Delete, Esc, `focus-at`, `firstStop`, the marker, the blur runner. `measureWorkbenchProbe.test.ts`: a player event now changes no node of either pane.
- **Lines:** code +502 −266 (workbench.js +58 −162, 481 → 377 lines; workbenchRows.ts +179 −12; trackListView.ts +116 −15; rowPane.ts +78 −36), tests +671 −33.
- **Budget:** JS measured 194313 B, within 190 KiB (194560 B); CSS 15323 B of 15 KiB. Neither raised.
- **For devops on stage2, by hand:** at 390, 800 and 1280 px: the playlist pane's numbers and an unavailable line (it takes Tab, shows Remove, and Delete removes it); the marker line visible above and below rows (it is drawn inside the row now); click a line, Up on the first line (marker above it, "Adding before the first track" read out), Down, Esc (the focus leaves, "Adding at the end"); Alt+Up/Down and a drag on the handle, the focus following; filter the playlist: the hint, handles off, no moves in the menu; Remove by button, Delete, Backspace and the menu, the focus on the next line; an add from the library lands at the marker and the inserted line is where Tab enters the playlist; Undo and Redo put the marker back; a swipe right on a phone queues last. Then `just console-measure-workbench mdma-stage2.local utsikt` against the S4.2 run above.

## S4.3 measured on stage2 (2026-12-27, develop 4af12d4d, console asset 3bf60665, cpu 1, dev machine idle)

`target/measure/workbench-utsikt-2026-12-27T13-07-32-870Z.json`; both panes on utsikt. p95 in ms, DOM baseline → now, over 967, 1,000 and 10,000 tracks and 60- and 1,000-line playlists:

| first draw | player event (no-change) | library scroll | library End | cursor step |
|---|---|---|---|---|
| 107–195 → 65–70 | 110–145 → 6.3–8.2 | 1–3 → 18–20 | 49–80 → 42–50 | 7–9 → 10–10.4 |

A player event is now one frame at every size, and first draw is flat at about 60 ms. The cursor step costs about 3 ms more than the DOM pane did (still under one frame); scroll now draws (the DOM pane drew nothing until its next page).

## S4.4 built (2026-12-27, `feature/list-cleanup`, utsikt v0.26.0, not merged)

The bare page's keys are the list model's, and the old DOM list code is gone: every track list is a root of trackListView.ts.

- **The bare page's keys** (`list-enter`): with nothing focused, j and k enter a list at its Tab stop (the first row that takes the focus when it has none, or when the narrowing hides it), g at its first row and G at its last, past the unavailable lines, drawn or not; the focus comes at the draw, as a step's does. The list is the one the focus was last in, while it is shown and has a row to enter, else the first such one in the page's order. A registry of the mounted lists in rowWorld.js (`listRegistry`, `ListWorld.lists`) holds them: mountList adds each list and its stop drops it, and one document keydown reads a small table (`BARE_KEYS`, for #262 D9 to take over). The arrows and Home/End stay the browser's; a key with a modifier, Shift but on G, one a handler took, or any key while something has the focus, is left alone.
- **Esc** has one implementation, S4.3's `let-go`; rowNav's went with it.
- **Deleted:** lists.js's DOM rows (`trackRow`, `resolvedRow`, `unavailableRow`, `pagedList`, `swipe`), rowNav and its helpers (`setRove`, `ownLists`, `lastList`, `shownRows`, `isShown`, `focusRowEl`, the focusin and marks listeners), `rowAt`, `rowFocus`, `rowRove`, `focusedRow`, `rowOwnsKey`, `addKeys` and the `_preview`/`_msync` expandos (lists.js 1117 → 666 lines); all of trackList.js (445) and pointer.js (37) and its test; `dropIndex`, `dropEdge` and `moveTargets` and their tests; `redrawList` and its test (views.js's grid empties its region and puts the scroll back itself); playlist.js `PLAYLIST_ROW`; app.css `.tlist-drop` and `.tlist [data-col][hidden]`, which only the DOM list drew. `grep -rnE "trackList\.js|pointer\.js|captureDrag|dropIndex|dropEdge|moveTargets|_preview|redrawList|pagedList|setRove|rowFocus|rowRove|focusedRow|addKeys|lists\.rowAt|rowNav|narrowedTracks|_msync|PLAYLIST_ROW|tlist-drop" projects/mdma-console/{static,measure,tests-js}` finds only comments saying they were deleted.
- **Kept in lists.js:** the menu and its items, the bin, the key rules (`rowKeyAction`, `lineKeyAction`, `rowStepAction`, `keyPlace`, `ownsKey`, the key lists), `CELL_FMT`, `rowLabel`, `previewAction`, `SWIPE_THRESHOLD`, the bulk bar and queue buttons, the page builders and cards, and `rowHome`/`anchorIn` (the menus' and the editor's focus return; `rowsOfKey` and `NAV` are internal now). `init` only sets the focus home.
- **The S4.3 review:**
  - The `kept` hold: `refocus` says whether the focus is on the row itself (`onRow`); when it is, and the landed line is the Tab stop, its node stays and gives no focus event, so no hold is set. Without it, a later Tab back onto that line was swallowed once.
  - rowPane.ts: `rowPane` and `narrowedRows` are overloads, a pane with an owner (`Owned<X>`, its mount required) or one with none (`Unowned`), and the default mount is chosen with no cast; a type test in rowPane.test.ts holds it. workbenchRows.ts's `[e as PlEffect]` and `[e as LibEffect]` needed no cast.
- **Parity:** the old rows' markup is frozen once (Joakim, Ludwig 1312) in `tests-js/fixtures/dom_rows.json`, written from develop 203c25fd before the deletion: each case's li as `shape` reads it, and the inline styles. trackRow.test.ts compares the utsikt rows with it under the same approved differences.
- **Tests:** model (`list-enter` at the stop, first and last, past lines; a hidden stop; no row to enter) and mountList (added while it runs, dropped once by stop) in trackListView.test.ts; the panel's j, k, J, g and G, and what is left alone, in queueRows.test.ts; the last-used pane and the first pane on a page just opened in workbench.test.ts; the hold, in workbenchRows.test.ts and on the page; a grid tab keeping the page's scroll when drawn anew for a new catalogue, and not for a new search, in libraryTracks.test.ts (what redrawList's test held). measureLibraryProbe.test.ts's stand-in is rowPane.ts's pane over the same fake page, the selectors unchanged. The DOM list's own tests went with it (redrawList, pointer, the drop functions, `addKeys`, rowNav's PageUp/PageDown).
- **Lines:** code +211 −1044 (lists.js +18 −470, trackList.js −445, pointer.js −37, trackListLogic.js −25 +5, rowWorld.js +65 −3, trackListView.ts +37 −5, rowPane.ts +39 −16); tests and the harness +347 −355.
- **Budget:** JS measured 186162 B (194313 B after S4.3): lowered 190 to 182 KiB, with its history line. CSS 15291 B of 15 KiB.
- **For devops on stage2, by hand:** nothing a user sees changes. With nothing focused: j, k, g and G on the library's Tracks tab, an album, Marked, the queue view and the workbench (the pane last used; on a page just opened, the first); Esc on a row lets go of it; the library's Albums, Artists and Playlists tabs keep their scroll when the catalogue changes under them.
- **After review (same branch):**
  - A list is entered while its first row that takes the focus is shown, by the row's `checkVisibility({ visibilityProperty: true })`. It used to be the box's `offsetParent`, which is null for Up next's panel (`.q-panel` is `display: contents`), so the panel was never entered. rowNav's `offsetParent` on the rows would miss the closed player as well, which is `visibility: hidden` (so its panel rows keep an offsetParent). fakeBrowser.ts's `checkVisibility` now answers like a browser's: false out of the page, under `display: none` or `[hidden]`, on a `display: contents` element itself, and under `visibility: hidden` when asked.
  - The last-used list is the one whose row (`.trow[tabindex]`) last took the focus; a header button in a list's box doesn't change it.
  - The bare keys are `rowStepAction`'s steps, limited to j, k, g and G (`bareKey`), with its guard; `BARE_KEYS` is gone. trackListView.ts's `stepTo`, `previewStep`, `focusAt` and `enter` share `asking` (the Tab stop and the ask) and `keyOfPlace`.
  - New tests in listRegistry.test.ts: hidden lists passed for a shown one, a `display: contents` box entered, the panel entered over a page with no list and not entered once the player closes, Esc from the panel then j back to the panel, a header click not counting as use, a dropped list, and focus elsewhere.
  - JS measured 186267 B, so 182 KiB holds.

## S4.4 on stage2 (2026-12-27, develop ac4c65de, console asset 5d390b33, cpu 1)

`target/measure/workbench-utsikt-2026-12-27T14-25-23-158Z.json` against S4.3: the 967- and 1,000-track groups within about 3 ms everywhere. The 10,000-track group ran last as the dev machine's load rose to about 4, and came out 1.5–15 ms higher (End p95 61 ms); likely load, not the deletion. Re-measure on an idle machine before reading anything into it.
