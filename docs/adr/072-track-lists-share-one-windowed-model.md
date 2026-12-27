# ADR-072: Track lists share one windowed model

## Status

Proposed, 2026-12-26. From the design of #274 S3 (the console's other track lists on utsikt), approved by Joakim with its plan (Ludwig 1265: S3.1 to S3.4 in that order). Built in part in S3.1 (`feature/list-model`): the model, Up next on it, and Recently played as a root of it. Windowed in S3.2 (`feature/list-window`), on utsikt v0.25.0.

- **Builds on:** ADR-071 (Up next's views share one model), which it widens from Up next to every list; ADR-068 (the console's UI in TypeScript, with utsikt as its view layer); ADR-056 (tests in memory).
- **Relates to:** #274 (Up next on utsikt, and its S3), #262 (the console's web UI on utsikt).

## Context

- **The console draws many track lists:** Up next's panels and view, Recently played, the library's Tracks tab (and search), Marked, albums, artists, playlists, and the workbench's two panes.
- **Up next was the first on utsikt** (`upNext.ts`, about 940 lines). Its rows' UI state, keys, menus, swipe, drag, focus and header were all in that one file, beside what is Up next's own (its edits, Clear, Now playing, the filter bar).
- **The other lists still draw DOM rows** (`trackList.js`, `lists.js`), rebuilt on every `player` event: 80–103 ms per redraw on the library at stage2.
- **Paging by 60 has costs:** End doesn't reach the end of a list, the scrollbar lies, and the DOM grows as the user scrolls.

## Decision

- **Track lists share one windowed model.** Every utsikt track list (Up next's panels and view, Recently played, the library, Marked, albums, artists, playlists; the workbench in S4) is a root of `trackListView.ts`: its UI state, pure update, view and generic effects.
- **A list is data:** its items (hashes, plays, unavailable lines), a `ListKind` (preset, sub line, number, end cell, quick action, order `sorted | own{reorder}`, scroll source `self | page`) and a `Narrow`.
- **Owners extend the state** (it is flat: an owner's state is a `ListState` with its own fields) **and turn the model's intent effects (`menu`, `moved`, `quick`) into their own edits; there are no callbacks.** An owner's effect that reaches the list's runner is reported as a fault.
- **Lists are always windowed** (utsikt `windowed`, `watch.viewport` or the list's own scroll), with one row height per layout (wide, and compact at two lines), made from the root font size so a larger text size gives taller rows, not clipped ones. One function, `windowOf(s)`, gives the window to both the update and the view.
  - **Kept drawn wherever the window is:** the Tab stop (the focus stays in the page), the dragged row (its handle holds the pointer), the row whose menu is open (the menu's anchor) and the swiped row (it holds the finger).
  - **A key's step reaches any row:** utsikt v0.25.0 focuses a row the draw creates with a new token, so Home, End, PageUp and PageDown go to the list's real ends and pages in one draw. A page is the rows seen, less one (`page(s)`).
  - **A drag's drop place is arithmetic:** its row's place moved by how far the pointer went and the list scrolled under it, in rows, to the nearest.
- **Rows are found by their index** (`li[data-at]`). Each row's li says its place among the rows the narrowing shows, drawn or not (`aria-posinset`, `aria-setsize`), outside the row's memo.
- **The page-side wiring is one module, `rowWorld.js`:** the node a row's effects ask, the world, the store's snapshot the rows are drawn from, and the kept column widths.

## Alternatives

- **A model per list:** the menus, keys, swipe and focus would be in N places. Rejected.
- **Paging by 60:** End doesn't reach the end, the scrollbar lies, and the DOM grows as the user scrolls. Rejected.
- **Measured row heights:** they need utsikt's `Heights` interface, and Joakim chose fixed two-line compact rows (utsikt question 1061). Rejected for now.

## Open

- **The root font size is read as a list is mounted:** a text size changed while a list is mounted (the full player's panel lives as long as the page) takes effect on the next load.
- **Find in page finds only the drawn rows.**

## Amendment 2026-12-27: the workbench (S4), Proposed

From the design of #274 S4, approved by Joakim with its plan (Ludwig 1312). Built in S4.1 (the preview deck), S4.2 (the library pane) and S4.3 (the playlist pane); S4.4 deletes the DOM rows.

- **The workbench's panes are roots of the track list model,** under rowPane.ts `narrowedRows`, owned by `workbenchRows.ts`: the library pane (sorted, Add) and the playlist pane (own order, reorder, Remove).
- **`ListKind` gains `previews` and `tool`.**
  - `previews`: a click previews; Shift+Up/Down previews the next track row; preview rows take no PageUp/PageDown, which stay the timeline's.
  - `tool`: one end-cell button and an owner `tool` effect, optionally on Delete, and on unavailable lines, which then take the focus.
- **The playlist cursor (ADR-062 §2) stays the page's,** and its rules stay in cursorLogic.js. The owner turns row focus, a step past the first row and Esc into cursor intents, and the model draws the owner-fed insertion marker on the rows. `focus-at` puts the Tab stop on a row by index after an edit.
- **Esc on a row lets go of it** (`let-go`, a `blur` effect), and j/k/g/G from the bare page enter the last-used list through a registry of mounted lists (`list-enter`), replacing lists.js's rowNav.
- **The preview timeline leaves the row for one deck per workbench:** rows are one height, and utsikt keeps no DOM it didn't draw (utsikt#31, declined).
- **lists.js's DOM rows, rowNav and trackList.js are deleted.**

Alternatives:
- The timeline under its row: it needs varying row heights and DOM inside an utsikt row, both refused.
- The cursor in the playlist root's state: the page's edits and undo need it, so there would be a mirror either way, and the page already owns it.
- The whole workbench as a pure model, its edits and undo moved out of workbench.js: larger, and left for #262 S5.

ADR-062 needs no amendment: §2.7 still holds.
