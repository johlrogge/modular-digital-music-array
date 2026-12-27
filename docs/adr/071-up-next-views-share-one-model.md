# ADR-071: Up next's views share one model

## Status

Proposed, 2026-12-26. From the design of #274 S2 (the queue view on utsikt), approved by Joakim with its plan. Built in S2.1 (`feature/upnext-view`).

- **Builds on:** ADR-068 (the console's UI in TypeScript, with utsikt as its view layer), ADR-056 (tests in memory).
- **Relates to:** #274 (Up next on utsikt), #262 (the console's web UI on utsikt).

## Context

- **Up next is drawn in three places:** the full player's panel, the phone sheet, and the `#/queue` view. Each has the same rows, menus, Clear, reorder rules and keys.
- **S1 put the panels on utsikt** (`upNext.ts`). The view still drew its rows as DOM (`queue.js` → `trackList.js` → `lists.js`), rebuilt on every `player` event: 75–117 ms per redraw on stage2, against 6–8 ms for the panel's no-change redraw.
- **The view narrows** (a search and filters, through `narrow.js`); the panels never do. While narrowed, reordering is off.
- **The DOM rows found a row by "the nth drawn copy of a hash".** That holds only while the drawn rows are the first of Up next, which narrowing, windowing and a page behind the state each break.

## Decision

- **One model, `upNext.ts`** (state, pure update, effects), with a root per place. Each root has its own UI state (Tab stop, open menu, swipe, drag) and its own view function (`panelView`, `queueView`). `queue.js` feeds every mounted root from one snapshot of the store.
- **Narrowing is a field of the view's state:** `all | matched | failed`. A panel's dispatch type cannot carry it. Reordering is off while it is not `all`.
- **Rows are found on the page by their queue index** (`li[data-at]`, from the keys and indexes the root last drew), never by their order among the drawn rows.
- **The track list header with column resizers is `columnHead.ts`,** on utsikt's separator, for every utsikt list. The widths are kept as `trackList.js` keeps them.

## Alternatives

- **A model per place:** two places for Clear, the reorder rules and the keys. Rejected.
- **The view kept on DOM rows:** 75–117 ms per redraw. Rejected.

## Open

- **Windowing waits for a decision on the scroll source:** a list that scrolls itself, or a window that follows the page's scroll (an ask to utsikt). Until then the view is paged by 60, as the panel is.
