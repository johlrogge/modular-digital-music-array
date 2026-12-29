# ADR-073: A console page is a stack of utsikt roots

## Status

Proposed, 2026-12-27. From the architect's design for the rest of #262 (`docs/design/262-rest-of-console.md`, section 7), approved by Joakim with D1 as recommended (Ludwig 1421). Built in part in S5.0 (`feature/page-roots`): `pageRoots.ts`, with the settings pages, the Bin, the overlay layer and `mountList` on it.

- **Builds on:** ADR-068 (the console's UI in TypeScript, with utsikt as its view layer); ADR-072 (track lists share one windowed model), which it keeps as it is; ADR-056 (tests in memory).
- **Relates to:** #262 (the console's web UI on utsikt), #287 (the template-painted shell on utsikt), utsikt#31 (utsikt keeps no DOM it didn't draw).

## Context

- **#274 left the pages built from DOM** with core.js `h()` around utsikt roots.
- **utsikt keeps no DOM it didn't draw** (utsikt#31, declined), so a root can't host the page's DOM parts, and a page's DOM can't sit inside a root.
- **ADR-072 makes each track list a root** that its owner extends.
- **Every root copied the same lifecycle:** `start`, a `renderer` on the frame queue, `report`, and a `gone` guard on every way an action comes in. There were 13 copies, and only `mountList` drew the host empty on stop.

## Decision

- **A page is an ordered stack of parts,** each a root in an empty host made by `pageRoots.mountPage`, which stops every part when the route leaves.
- **`pageRoots.mountRoot` is a root's one lifecycle.** It draws through the page's frame queue and reports what an update, view or draw threw. Its `stop` is utsikt's (v0.27.0, #58, which was utsikt ask 2): it draws nothing in the host at once, which releases the renderer's observers, the window's listeners and any open gesture, and drops every action and draw after it. mountRoot adds only what its effects started outside utsikt (a poll, a job followed), handed over with `onStop` and released by the stop, also when the empty draw throws.
- **What depends on a list's shown rows, or changes height directly above a windowed list, is drawn in that list's root** (rowPane `above` returns a view). Independent parts are sibling roots.
  - **Amended 2026-12-27 (#262 S5.4):** a part that depends on a list's shown rows but sits above the page's narrowing bar is a sibling root fed from the pane's answer, never a closure. The collection head (album, artist, playlist) is one: it is dispatched what the pane shows (rowPane's `onChange`) with each answer and each change of the items, and stays above the bar as before.
- **Amended 2026-12-28 (#262 S2):** a mode is a stack of roots in a dialog host. A shell owns the host, inert, the window's keys and focus return. One pure App drives its sibling roots through effects, never closures. Built for the beat grid editor in S2c (`editorShell.ts`, `editorApp.ts`).
- **The shell (player bar, full player, rail links) stays template-painted** until a decision of its own (#287). Host v1's DOM `h` lives only in host.js.

## Alternatives

- **One root per page with nested list states:** it amends ADR-072, every list owner needs rework, and two-list pages (`#/queue`, the workbench) need a composition that doesn't exist. Kept as the fallback if utsikt declines ask 1.

## Consequences

- **Every page is written as parts.**
- **Cross-root data flows through existing interfaces** (`answer`, `dispatch`), never through closures.
- **A windowed list's window depends on utsikt re-measuring after a sibling root draws.** Settled by utsikt v0.27.0 (#57, which was utsikt ask 1): every root on the page's frame queue that watches the viewport measures again after any root's draw that changed something. On `#/queue`, a Clear that shrinks Up next moves Recently played's window with no scroll; `queueView.test.ts` pins it. Not yet checked on stage2.
- **A page whose effects must outlive it** (a copy or a speaker switch that still toasts after the page is left: Command line, Rekordbox, Speakers) keeps its root running and hands no stop to the router, as before.
