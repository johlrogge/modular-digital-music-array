# ADR-068: Console UI in TypeScript with a data-driven view layer

## Status

Proposed, 2026-12-19. Points marked **Decided** are Joakim's (2026-12-19). D1-D5 in §9 are accepted (the operator said so on 2026-12-21); D6-D9 were decided by Joakim on 2026-12-23 (Ludwig questions 537-540): D7 and D8 as proposed, D6 and D9 not. Amended 2026-12-21 (view layer in utsikt).

- **Supersedes:**
  - ADR-040 Decision 1, its "no build step" half only ("The front end stays vanilla JS with no build step"). The rest of Decision 1 stands: view models are computed in Rust.
  - ADR-040 "Amendment, 2026-12-01 (Joakim): types and budget", first bullet "Gradual JSDoc typing, no switch to `.ts`", and its "raw ES modules … with no build step" clause. Gradual opt-in stays; `.ts` becomes the target form.
- **Amends:**
  - ADR-049 Context ("JS is vanilla with no build step", under "Constraints already in force").
  - ADR-049 §6 (host v1 stays; host v2 adds `host.ui`, D8, slice S4).
  - ADR-049 §4 (plugin pages on the framework, #243, S4).
- **Keeps:** ADR-040 Decisions 1 (server view models), 3 (drift tests) and 4 (no import-time DOM); ADR-056 (tests in memory); ADR-067 §9 (keyboard rule).
- **Builds on:** ADR-040, ADR-049, ADR-056, ADR-067.

## Context

- **Size.** The console has 66 hand-written ES modules: 712 KB raw, about 256 KB gzipped. Comment lines are about 42% of the gzipped size. `JS_BUDGET_GZ` (`assets.rs`) has been raised 25 times since 2026-12-01.
- **Serving.** `src/assets.rs` keeps a hand list of `include_str!` and serves under immutable `/static/<tag>/`. `scan_imports` rejects dynamic imports and URLs.
- **Rendering.** `core.js` `h()` builds DOM with closures, and each module hand-picks what to redraw. Recurring bugs:
  - focus is not tracked across redraws;
  - menus don't return focus to their opener;
  - `window` listeners depend on their order;
  - closures go stale.
- **Typing today.** 28 of 66 files use `// @ts-check` with JSDoc. `types/api.d.ts` and `types/host.d.ts` exist. `deno check` runs in CI and the tests use Deno.
- **Toolchain.** `deno` is in `nix/ci-base.nix`. There is no bundler or transpiler in `ci-base.nix` or `devenv.nix`.
- **Joakim's direction (Decided):**
  - Move the console to TypeScript.
  - Build our own small, function-oriented, type-safe view layer, inspired by Replicant (https://codeberg.org/cjohansen/replicant) and partly by SolidJS.
  - **No JSX, ever.**
  - The DOM is built in code, with typed components and functions that keep behaviour consistent.

## Decision

### 1. TypeScript, compiled per file at cargo build time (Decided: TS; mechanism D1–D3)

- **Build.** `projects/mdma-console/build.rs` runs esbuild per file: one `.ts` becomes one `.js`, with no bundling.
  - It generates the asset table that `assets.rs` includes, replacing the hand list of `include_str!`.
  - `scan_imports`, the external-URL check and the content tag all run on the emitted JS.
- **Toolchain.** `pkgs.esbuild` is added to `nix/ci-base.nix`, pinned by the flake lock, so CI and the developer shell share it. Adding it needs a devenv shell restart for agents and for Joakim.
- **Outside devenv,** `build.rs` fails with a message that names the missing esbuild and says to enter `devenv shell`. It never falls back to shipping unbuilt sources.
- **Packaging is unaffected.** The Void template for mdma-console is metadata only; CI builds in the devenv shell.
- **Specifiers.** Sources import `./x.js`, and Deno resolves them to `x.ts` with sloppy imports (D3). Browser paths and the import scanner stay unchanged.
- **`.ts` and `.js` coexist.** A file converts when it is touched (S5). Existing `.js` also passes through esbuild, which drops most comments (the JSDoc blocks; some one-line comments remain) and saves about 100 KB (D2).

### 2. The view layer (Decided: our own, no JSX)

The view layer lives in utsikt (`../utsikt`). The console has a marked copy of it in `static/js/ui/` (`view.ts`, `reconcile.ts`, `app.ts`), never edited there. Not built yet: `focusAfter`, the overlay stack, canvas hooks and memoised parts. Each waits for a page that needs it.

- **Taken from Replicant:**
  - views are data;
  - one top-down render with a keyed reconciler;
  - events and lifecycle hooks are data sent to one dispatcher;
  - lazy, memoised parts;
  - per-node hook memory.
- **An Elm-like loop.**
  - `update(state, action) → { state, effects }` is pure.
  - An effect runner performs the effects.
  - Rendering is batched to the next animation frame.
- **Typed `h(tag, attrs, ...kids)`** returns plain data, with attributes and events typed per tag (D4).
- **Actions are discriminated unions.** An event names an action, or a pure `(event) → action` extractor (D5).
- **Hooks for canvases.** Mount, update and unmount hooks handle canvases. The editor's `editorView` and `waveform` objects become hook memory, which covers fine-grained updates where they matter.
- **One delegated listener per node and event type.** No `window` listener depends on registration order.
- **`start(app, host)` coexists with legacy pages,** so modules move one at a time. It replaces the `mount(el, app, init, run)` first planned.

### 3. Focus and overlays

- **A kept node is moved, never recreated.**
- **A pure `focusAfter(old, new, path)`** picks:
  1. the same path;
  2. otherwise the nearest keyed sibling;
  3. otherwise the nearest focusable ancestor.
- **An overlay stack owns Esc and `inert`.** Menus and dialogs open with their opener's path, and focus returns to it when they close.

### 4. The keyboard rule is a compile-time type

ADR-067 §9 holds: no frequent action on `[ ] { } \ | ~` or backtick. A key binding's type excludes these keys, so breaking the rule fails `deno check`.

### 5. Invariants kept

- **The JS derives nothing** (ADR-040 Decision 1). `update` handles UI state only; domain logic and view models stay in Rust.
- **Tests are memory-first and deterministic** (ADR-056).
  - The reconciler and focus code are tested against an in-memory node shim, with no DOM library and no timers.
  - The frame scheduler is injected.
- **The budget is raised deliberately, to the measured size.**
  - It is measured on the emitted JS.
  - After the esbuild pass it is lowered to the measured size, rounded up to a whole KiB.
- **No import-time side effects** (ADR-040 Decision 4). No external requests (ADR-049 §5).

### 6. Order (Decided)

1. The beat grid editor (ADR-067) reaches a usable release in today's JS first.
2. The TS build step and the view layer are built in parallel, without touching editor files.
3. The editor moves onto the view layer afterwards.

### 7. Slices

- **S0 (done, pending merge; D1–D3 accepted 2026-12-21):** the TS build step (§1), plus one leaf module converted. Pick a pure, already-typed, tested leaf that is not an editor file.
  - `projects/mdma-console/build.rs` runs one esbuild process over every script in `static/` (`--format=esm --target=es2022`, no bundling, `--charset=utf8`, `--legal-comments=none`) and generates the asset table that `assets.rs` includes. The stylesheet is listed in the same table; one walk of `static/` is the only list.
  - Converted leaf: `storage.js` became `storage.ts` with real types. Importers still write `./storage.js`; Deno resolves it with sloppy imports (`deno.json`).
  - Measured JS gzip (each file on its own): 259547 B before, 149759 B after esbuild (most comments dropped). `JS_BUDGET_GZ` is lowered 254 to 147 KiB.
  - No minification, not even of whitespace. esbuild keeps some short comments and adds `/* @__PURE__ */` markers, and whitespace minification would gain little under gzip. Readable output is worth keeping. Decided by Joakim, 2026-12-19.
  - `scan_imports` needed no change: it accepts what esbuild prints.
- **S1 (done):** utsikt v0.2.1 is in the console, with Settings > Speakers (`speakers.ts`) as the first consumer. Settings > Updates is next.
- **S3:** menus and dialogs move onto the overlay stack, behind a shim compatible with today's callers.
- **S2:** the editor becomes an App, and stays a mode, not a page (D6). This comes after the editor's first usable release, and after S3 if D7 applies.
- **S4:** plugin pages (#243, amends ADR-049 §4); a keymap registry with conflict detection and user rebinding (D9); host v2 `host.ui` (D8). Host v1 stays supported.
- **S5:** the remaining files convert as they are touched.

### 8. Plugins until S4

Plugin `console/` directories stay `.js`. The ADR-049 §5 validator and plugin size cap are unchanged until S4 decides how plugin sources are emitted.

### 9. Decisions (D1-D5 accepted 2026-12-21, D6-D9 decided 2026-12-23)

| # | Question | Proposed |
|---|----------|----------|
| D1 | How TS is built | `build.rs` with esbuild through Nix (§1) |
| D2 | Existing `.js` | Passes through esbuild too; the budget is lowered to the measured size |
| D3 | Import specifiers | `./x.js` with Deno sloppy imports |
| D4 | View syntax | Typed `h()`, not literal tuples |
| D5 | Event handlers | Pure `(event) → action` extractors allowed |
| D6 | The editor's place | Stays a mode (ADR-067 §1 unchanged). Proposed was a page at `#/edit/<hash>` with Back; Joakim: "No, keep it a mode" |
| D7 | S2/S3 order | S3 before S2 if focus loss hurts |
| D8 | Plugins | The view layer exposed as host v2 `host.ui`, in S4 |
| D9 | User keybindings | Stored on the node, shared by all browsers. Proposed was per browser |

## Alternatives considered

- **SolidJS without JSX.**
  - Its `html` templates are not type checked, its `h()` is loosely typed, props need getters, events are closures, and tests need a DOM shim. About 10 KB.
  - It is better at fine-grained updates, but canvas hooks cover that here.
  - Rejected: build our own.
- **JSX (with any framework).** Rejected by Joakim (Decided).
- **Committing the compiled output.** Merge conflicts on generated files. Rejected.
- **A just recipe only.** Two sources of truth for what is served. Rejected.
- **swc or oxc linked into `build.rs`.** No Nix dependency, but compile time grows. Kept as the fallback if esbuild through Nix proves fragile.
- **Staying with JSDoc `@ts-check`** (the ADR-040 amendment). Comments ship to the browser, and the budget keeps climbing. Rejected.
- **A Rust UI framework or WASM.** Already rejected or deferred by ADR-040. Unchanged.

## Amendment, 2026-12-21: the view layer lives in its own repo, utsikt

Amends §2 ("in `static/js/ui/`") and slice S1. Decided by Joakim, 2026-12-20: the view layer is its own project, used for all web needs across his projects, and governed by its own architect.

- **Where.** The view layer is **utsikt**, a separate repository (`../utsikt`): "a tiny, typed view layer for web pages, in TypeScript". Views are plain data, drawn top-down from one state; events give actions that make the next state. This is the design of §2.
- **How a project takes it in.** The files are copied into the project, marked "Copied from utsikt vX.Y.Z", and never edited there. A change is made in utsikt, and a project updates by a recipe at a tag (utsikt `UPDATING.md`). Each `.ts` file compiles to one `.js` file with esbuild and no bundler, which is the build of §1.
- **Effect on this ADR.**
  - The `view.ts`, `reconcile.ts`, `focus.ts` and `app.ts` of §2 are utsikt's, not files in `projects/mdma-console/static/js/ui/`.
  - The content of §2, §3 and §5 is the requirement on utsikt, not a plan for this repo. Its detail now lives there.
  - S1 means taking in a utsikt version, plus the first consumer in the console. S1 waited for utsikt to exist.
- **State when written.** Checked in this repo on 2026-12-21: `projects/mdma-console/static/js/ui/` does not exist, and nothing in the console refers to utsikt. Only the S0 build step (`build.rs`, esbuild) is here. utsikt has a recipe to take it in (its issue 0002, done), and the console is named as its next user after Ludwig. It is not yet in the console.

## Consequences

- **A new build-time tool.** esbuild joins `nix/ci-base.nix`. Agents and Joakim restart their devenv shell once, and a console build outside devenv fails with a clear message.
- **The asset table is generated,** and `assets.rs` stops listing files by hand.
- **The gzipped budget drops** by about the size of the dropped comments, and is re-baselined to the measured size.
- **Two kinds of source during the migration.** `deno check` covers both `.ts` and `@ts-check` `.js`.
- **Pages on utsikt need `Map.groupBy`** (Safari 17.4, Chrome 117, Firefox 119). Older browsers are not supported.
- **The minimum is raised to browsers with CSS anchor positioning** (Chrome 129, Safari 26, Firefox 148: 148 for `position-try-order`, raised from 147 by Joakim in Ludwig question 761; Chrome raised from 125 to 129 on 2026-12-27, because Chrome 125–128 know `position-area` and `position-try-fallbacks` only by their old names `inset-area` (renamed in 129) and `position-try-options` (128), which the console's CSS doesn't use), so menus are placed by CSS, with no measuring in JS and no mount hooks in utsikt. Decided by Joakim, 2026-12-23 (Ludwig question 754).
- **Focus, Esc and redraw behaviour get one owner** (§3) instead of one per module.
- **The editor is not touched until its first usable release.**
