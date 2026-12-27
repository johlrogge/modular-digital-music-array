# ADR-049: Console extension points for optional plugins

## Status

Proposed, 2026-12-07. Points marked **Decided** are Joakim's (2026-12-07); the rest is the architect's proposal. The five open questions of the first draft are answered (502 for `failed`, 409 plus `Retry-After` for busy, the phone's "On this node" group and Home dot, the label "Drives", `attention` for a failed import and a plan waiting for OK), and the nav gained an `ok` state and per-line actions.

- **Builds on:** ADR-038 (plugins are void packages tagged `mdma-plugin`; sources describe themselves with capabilities, §6.5), ADR-040 (JS views, Rust view models, `init()` modules, no import-time DOM), ADR-044 (mdma-capture), ADR-048 (USB import; this ADR is its slice I4).
- **Amends:** ADR-040 Decision 1 (a plugin's view model lives in its source, Decision 8).
- **Wanted by:** a beta tester who wants to start a USB import from the console.

## Context

- **The console hardcodes every plugin's UI:**
  - `capture.js`, `captureLogic.js` and `api/capture.rs` for mdma-capture;
  - the recordings pages and routes for mdma-usb;
  - Settings entries listed in `settings.js`.
- **It gates those UIs at runtime** with `source_with(state, Capability::X)` and a "not installed" note. So the console knows each plugin's routes, wording, shapes and error statuses (`capture.rs::refusal_status`). A plugin UI change means a console change.
- **Joakim's direction (Decided):** UI for optional parts appears only when the optional package is installed. This is dependency inversion: the package lists the UI parts it brings, and the console knows only the extension points.
- **The USB UI (Decided):** an entry in the left-hand menu next to Recordings: "a multiline button listing everything connected, with an indicator showing activity".
- **Constraints already in force:**
  - assets are embedded and cached `immutable` under a content tag (`assets.rs`);
  - no external requests (the `no_asset_makes_external_requests` test);
  - static, relative imports only (`scan_imports`);
  - the node works offline;
  - plugins install from Settings → Updates without a restart;
  - JS is vanilla with no build step, and modules have no import-time side effects (ADR-040 §4).
- **Exposure:** the gateway (port 5555) forwards any source request unguarded. Only removable-media admin requests are local-only (ADR-048 §9). The console (port 80) is just as unauthenticated on the LAN.
- **Errors (Decided):** "I don't like sending errors as OKs, it is an anti pattern." A refusal is an HTTP error status, never a 200.

## Decision

### 1. A plugin ships its UI as files; Describe says whether it is live

- **Code and manifest come with the plugin's package.** The package installs `/usr/share/mdma/console/extensions/<pkg>/` containing:
  - `extension.json`, the manifest;
  - its `*.js` modules.
- **Liveness comes from the running source** (`DescribeSources`, already cached by the console). An extension is *live* when, for every capability in its manifest's `requires`, exactly one described source has it (the `source_with` rule).
- **Nothing UI-related goes into `SourceDescription`.** Describe stays a protocol shared with the CLI and mdma-tui.

| state | condition | what the console shows |
|---|---|---|
| absent | no directory | nothing (the plugin is offered under Updates → Optional plugins) |
| live | manifest valid, `requires` met | its contributions |
| not running (**Decided**: shown) | manifest valid, a required capability has no source | nav and Settings entries show one muted line "Not running" and no polling; the page says so; panels are hidden |
| broken | manifest or module fails validation (Decision 5), or `host_api` is unsupported | nothing in slots; one line on Settings → About, e.g. "mdma-usb's console part needs a newer console" |

### 2. The manifest

```json
{
  "host_api": 1,
  "requires": ["import", "devices"],
  "module": "main.js",
  "contributes": [
    { "slot": "nav", "id": "drives", "after": "recordings",
      "icon": "usb", "title": "Drives", "poll_s": 10 },
    { "slot": "page", "id": "drives", "title": "Drives" }
  ]
}
```

- **Types:** parsed into closed Rust types in a new component, `console_extension`:
  - `HostApi(u32)`;
  - `requires: BTreeSet<Capability>`, where `Unknown` makes the manifest broken;
  - `Contribution`, an enum with one variant per slot.
- **Fields** (`extension.json`; every field not marked optional is required):

| field | type | rule |
|---|---|---|
| `host_api` | integer | must equal the console's version (1); read first, so a manifest for a newer console is "unsupported", not "invalid" |
| `requires` | array of capabilities, optional | default empty. An empty list means the extension is always live. `config` is rejected at parse time (config keeps its own route); an unknown capability breaks the manifest |
| `module` | string | `[A-Za-z0-9_-]+.js`, a file of the extension |
| `contributes` | array, optional | default empty; one object per contribution, tagged by `slot` |

| slot | fields |
|---|---|
| `nav` | `id`, `after` (a menu anchor, kept as given), `icon`, `title`, `poll_s` (optional) |
| `page` | `id`, `title` |
| `settings` | `section` (`playback`, `library` or `system`), `id`, `icon`, `title`, `sub` (optional) |
| `panel` | `mount` (v1: `recordings.top`), `id` |

- **Validation rules:**
  - the package name is `mdma-[a-z0-9-]+` and equals the directory name (a plugin's own tests pass it explicitly);
  - `id` must be `[a-z0-9-]+` and unique within its slot;
  - a `nav` or `settings` contribution must have a `page` with the same `id` (it links to it); a dangling reference makes the manifest broken, and the error names the id;
  - `title` is 1 to 60 characters;
  - `icon` must be a name from the console's sprite (an unknown name falls back to a default icon);
  - `poll_s` is clamped to 2..60, default 10, and must be an integer.
- **The schema is strict per `host_api`.** An unknown field, slot or mount is an error, so a new field or slot needs a `host_api` bump. Releases are lockstep, so this costs nothing.
- **The manifest is data.** The console can draw entries and titles without loading the module.

### 3. Extension points (slots) in v1

| slot | where | contract | first user |
|---|---|---|---|
| `nav` | the left-hand menu, after a named anchor | a multiline entry drawn from the module's `nav.<id>.status()`; clicking opens `#/ext/<pkg>/<id>` | mdma-usb "Drives" (**Decided**: the label is "Drives", not "USB") |
| `page` | a route `#/ext/<pkg>/<id>[/rest]` | `view(root, ctx) → cleanup?`, like the console's own views | mdma-usb drives page |
| `settings` | an entry in a Settings section (`playback`, `library`, `system`) | links to a `page` of the same plugin | (none in v1; kept for config-like plugin pages) |
| `panel` | a named mount point on a built-in page; v1 has one, `recordings.top` | `mount(el, ctx) → cleanup?`; `ctx` carries the page's documented events (`recordingEnded(session?)`: the id of the session that ended, so the page shows it as "Saving…" until it is a recording) | the mdma-capture Record panel (E6) |

- **Routes are namespaced** under `#/ext/<pkg>/…`, so they can't collide with built-in routes.
- **The `ext` route belongs to the host.** It waits for the extension registry before it renders, so a deep link or a reload works whatever order modules load in.
- **Not in v1:** a Devices list action, an Add music tile, slots on library pages. Each is added when a plugin needs it, as a new `Contribution` variant behind `host_api`.

#### 3.1 The nav slot

- **Anchors.** The console's fixed menu entries are named: `home`, `library`, `queue`, `playlists`, `recordings`, `bin`, `settings`.
  - `after` names one of them;
  - an unknown anchor places the entry just before `settings`;
  - several entries after the same anchor are ordered by package name, then by id.
- **The status function.** The module provides `nav.<id>.status()` for the entry (Decision 6). The console calls it, checks the result with a pure validator (`navStatusOf`, a console function: drops unknown fields, clamps numbers, truncates text), and draws it. The console never interprets the text; it only places it.
  - Returned by the module, not named as a source request in the manifest, so a plugin can combine requests (USB: `Devices ListDevices` and `Import Status`) without a new protocol request.

**Nav status shape, exactly** (what `nav.<id>.status()` resolves to):

```json
{
  "activity": "busy",
  "progress": 0.42,
  "lines": [
    { "key": "sda1", "text": "MUSIC", "detail": "Copying 3 of 9", "activity": "busy", "progress": 0.42 },
    { "key": "sdb1", "text": "NO NAME", "detail": "Ready", "activity": "ok",
      "action": { "id": "eject", "icon": "eject", "label": "Eject NO NAME" } }
  ],
  "empty": "No drives",
  "summary": "Drives: MUSIC copying, 42 percent; NO NAME connected, ready",
  "poll_s": 2
}
```

| field | type | rule |
|---|---|---|
| `activity` | `"idle"` \| `"ok"` \| `"busy"` \| `"waiting"` \| `"attention"` | required. `ok` means connected and nothing is wrong (a medium that is present and healthy). `busy` means work is going on. `waiting` means normal flow that waits for the person (**Decided**, 2026-12-07: a plan waiting for OK). `attention` means something is wrong and the person should look (a failed import). `idle` means nothing to show. Anything else counts as `idle`. The overall activity of an entry is the plugin's to derive; the convention is attention > waiting > busy > ok > idle. |
| `progress` | number 0..1, optional | for the entry's indicator. When `busy` without it, the indicator is indeterminate. |
| `lines` | array, ≤ 8 kept | each line: `key` optional string, ≤ 60 chars, stable across polls and unique within `lines` (required when the line has an `action`; a later line with a repeated key loses its `action`); `text` required, ≤ 60 chars kept; `detail` optional, ≤ 60; `activity` optional, default `idle`, the same five values as above; `progress` optional; `action` optional, see below. |
| `lines[].action` | `{ id, icon, label }`, optional | a small icon button for this line. `id` is a short token the plugin understands (`[a-z0-9-]+`); `icon` must be a name from the console's sprite (the sprite gains `eject`; an unknown name falls back to the default icon); `label` is required, ≤ 60 chars, and is the button's accessible name and tooltip. A line with an `action` but no `key` is drawn without the action, and so is every line when the nav part has no `action` function. |
| `empty` | string, optional | shown as one muted line when `lines` is empty. Without it, no lines are shown. |
| `summary` | string, optional | the accessible description. The default is built from the title and the lines: `"<state> <text>, <detail>"` joined with `; `, where `<state>` is "connected" (`ok`), "working" (`busy`), "waiting for you" (`waiting`), "needs attention" (`attention`) and nothing for `idle`. |
| `poll_s` | number, optional | a hint for the next poll, clamped to 2..60. A plugin asks for 2 while busy and returns to its manifest default when idle. |

- **Drawing, desktop rail.** The entry is a container holding one focusable `<a href="#/ext/<pkg>/<id>">` (a link because it navigates, styled as a multiline button) and, beside the link, one small icon `<button>` per line that has an `action`. A button is never nested inside the link (interactive content inside a link is invalid and confuses assistive technology); the container is positioned so a line's button sits at the right of that line.
  - **First row:** the icon, the title, and the activity indicator at the right:
    - `idle`: no indicator;
    - `ok`: a green dot with a check glyph inside, so it is not colour alone;
    - `busy`: a small ring, filled to `progress` when there is one, otherwise spinning (static under `prefers-reduced-motion`);
    - `waiting`: an accent dot with an "i" glyph (information: the person is wanted, nothing is wrong);
    - `attention`: a warning-coloured dot with an exclamation glyph.
  - **Then the lines:** up to 4, then "+N more", each with a small activity indicator (the same five), `text` and a muted `detail`. One line each, truncated with an ellipsis (CSS).
  - **Colour is never the only cue.** Each indicator has its own shape or glyph, and the state is in the accessible text: the console prefixes a line's accessible text with "connected" (`ok`), "working" (`busy`), "waiting for you" (`waiting`) or "needs attention" (`attention`) unless the plugin's `summary` is given, which replaces the generated text.
  - **Accessible structure.** The link is named by `aria-labelledby` pointing at the title span, so the name stays the title. Its `aria-describedby` points at a visually hidden element holding the `summary` (or the generated text with the state prefixes above). The visible lines are `aria-hidden="true"`, so they are not read twice; the line buttons are outside the link and stay reachable.
  - **Line actions.** The button shows the sprite icon named by `action.icon`, has `aria-label` and `title` from `action.label`, and is a separate tab stop after the link.
    - Clicking calls the module's `nav.<id>.action(actionId, lineKey)` (`<id>` is the nav contribution's id) and the console passes the same `host`. While the promise is pending the console marks that line's button `aria-busy` and disables it, and the entry polls again at once when it settles.
    - The plugin shows its own result: a toast on success, and on a refusal the module throws the `HostRequestError` it got, which the console words with `host.failure`. The console does not interpret the action or its answer.
    - A `destructive` confirm, if the plugin wants one, is the plugin's own `host.confirm`.
  - **All plugin text goes in as `textContent`,** never HTML.
  - `aria-current="page"` when its page is shown, like built-in entries.
  - **The console owns one visually hidden polite live region.** It announces only a *change* of the entry's overall `activity`, never every poll:

| change of overall `activity` | announced |
|---|---|
| into `busy` | "Drives: busy" |
| into `attention` | "Drives: needs attention" |
| into `waiting` | "Drives: waiting for you" |
| `busy` to `ok` or to `idle` | "Drives: done" |
| anything else (into `ok` or `idle` from other states, no change) | silent (a drive being plugged in is not an alert) |
- **Drawing, phone width** (**Decided**; the tab bar has three fixed tabs and no room):
  - nav contributions show as the same multiline rows, with their line buttons, in an "On this node" group at the top of Home;
  - when any entry's activity is `busy`, `waiting` or `attention`, the Home tab shows a small dot (not for `ok`); the dot has an accessible label ("Home, activity");
  - the dot follows the entries' polling, which does not depend on the width or the page (see "Polling cost and pausing").
- **Empty state:** the title row alone, plus the `empty` line if the plugin gives one. The USB plugin gives "No drives".
- **Failures:**
  - `status()` throws or rejects: the last drawn status stays, and after 3 failures in a row the entry shows the console's generic muted line "No answer" with `attention`. The poller does not rest (amended in E2n, see "As built"): it goes on asking at 60 s until an answer comes;
  - a not-running plugin is not polled; it shows "Not running" (Decision 1).
- **Polling cost and pausing:**
  - **One poller per nav entry,** through `poll.js` `createPoller` with `pauseWhenHidden: true`. No requests while the tab is hidden; one fetch at once when it shows again.
  - **Polling does not depend on the layout** (**Decided**, amended in E2n: one uniform path): every entry polls while the page is visible, on every width and on every page, so the Home dot is current wherever the person is. The earlier rule (no polling unless the rail or the Home group is on screen) is dropped.
  - **The interval** is `poll_s`: the manifest default is 10 s when idle, the plugin's hint is 2 s while busy.
  - **One `status()` call is one or two `host.request` calls,** each `console → gateway → source` over local NNG, typically a few ms. At 10 s idle that is 0.1–0.2 requests a second per open tab; at 2 s busy, about 1 a second.
  - **A source request answered from a poll must be cheap.** It must not spawn processes or touch the medium. For mdma-usb, `ListDevices` and `Import Status` must be served from in-memory state; E4 measures this first.
  - **Several open tabs each poll.** Accepted at these rates.

### 4. The page and settings slots

- **`page`:** the host renders a back link and gives the view `root` and `ctx` (`{ params, rest, life }`). The view returns its cleanup (or a promise of one), which the router calls when leaving.
  - **Back link:** Settings when the extension lists the page in a `settings` contribution, otherwise Home. Where the person actually came from is not tracked.
  - **`ctx.params`** is the address's query (`{ key: value | true }`). **`ctx.rest`** is what follows the page id, as typed and **not decoded** (the plugin decodes it).
  - **The page follows the registry:** when its extension is reloaded (a new tag), changes state, or is removed while the page is open, the host ends the view's life and draws the page again (or says "Not running" / "unavailable").
  - **A view that throws or rejects** shows "This page could not be shown"; a cleanup that throws is logged and does not stop the other cleanups.
- **`settings`:** adds an entry to a section of the Settings index that links to `#/ext/<pkg>/<id>`.

### 5. Discovery, serving and checks (backend)

- **Discovery:**
  - the console reads the extensions directory at start, and again when it has changed (the directory's mtime);
  - the stamp also holds the mtime of each extension's own directory (a package upgrade replaces files there, not in the parent); a write in place that touches no directory stays invisible until one changes;
  - the directory is configurable with `--extensions-dir`, default `/usr/share/mdma/console/extensions`;
  - each extension is loaded into an in-memory snapshot of its files. The console never serves straight from the file system, so there is no path-traversal surface.
- **What a file must pass** (one validator, in `console_extension`):
  - only regular files: no symlinks and no subdirectories (`symlink_metadata`, then `O_NOFOLLOW | O_NONBLOCK` at open; the extension directory itself must not be a symlink);
  - names match `[A-Za-z0-9_-]+\.js`, plus `extension.json`;
  - a size cap of 256 KiB raw per extension, counted on the bytes actually read. Plugin JS does not count toward `JS_BUDGET_GZ`.
- **What a module must pass:**
  - **`check_imports`** (built on `scan_imports`, moved out of `assets.rs`'s test module and used by both): imports must be static, double-quoted, relative, and resolve inside the extension's own directory. The scan fails closed: a form it cannot follow (`import{`, a `from` clause on its own line, a second statement on an import line, `import (`) is an error, never skipped;
  - **the external-URL check:** no `http://`, `https://`, `ws://`, `wss://`, escaped `:\/\/` or protocol-relative string literal, matched case-insensitively, except the SVG namespace.
  - **What these text checks cannot see:** a URL built at run time (concatenation, template building, `atob`, `String.fromCharCode`) and location assignments. They keep the no-external-requests promise against mistakes; they are not a sandbox.

  An extension that fails is *broken*. It is never partly loaded.
- **Serving:**
  - URL: `/ext/<pkg>/<tag>/<file>`, where `<tag>` is the FNV-1a hash of that extension's snapshot (`fnv1a` and `tag_of` move from `assets.rs` to the component);
  - headers: `immutable` cache and `text/javascript`;
  - an unknown package, tag or file is 404, never cached;
  - each extension has its own tag, so installing or upgrading one plugin doesn't bust the console's or another plugin's cache.
- **`GET /api/extensions`** (`/api/plugins` is already the list of installable plugins): `[{pkg, tag, module, contributes, state: "live"|"not_running"|"broken", missing: [capability], problem?}]`. It reuses the sources cache (5 s TTL, 1 s miss refresh), so a plugin just installed shows up within seconds.
- **CSP** (slice E5, Decided: right after the USB page) on every response:

  ```
  default-src 'self'; script-src 'self' 'sha256-<theme script>'; connect-src 'self';
  img-src 'self' data: blob:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'
  ```

  - The policy as built supersedes this block: it adds `form-action 'self'` and an explicit `style-src` (see "As built: the CSP (E5)").
  - `style-src` stays permissive for now, because views set `style` attributes.
  - The theme script's hash is a constant pinned by a test.
- **Trust model:** extensions are first-party code from the signed MDMA repository, installed as root, and they run with the console's full privileges in the page. The checks catch mistakes and keep the no-external-requests promise. They are not a sandbox: the CSP (E5) is the backstop for fetches and loads, and top-level navigation (a location assignment) is covered only by this trust model.

### 6. The plugin-facing JS API (host v1)

- **Loading:**
  - a module exports `init(host)` and has no import-time side effects;
  - **it never imports console files.** The host is injected, so a plugin depends only on the host contract and a test passes a fake host;
  - `init` returns its parts keyed by contribution id:

```js
export function init(host) {
  return {
    pages: { drives: (root, ctx) => drivesPage(host, root, ctx) },
    nav:   { drives: {
      status: () => drivesNavStatus(host),                        // → Promise<NavStatus>
      action: (actionId, lineKey) => drivesNavAction(host, actionId, lineKey),   // → Promise<void>
    } },
    // panels: { record: (el, ctx) => ... }   // keyed by the contribution's id, not its mount
  };
}
```

- **The loader is `js/extensions.js`, the console's one dynamic `import()` (Decided).** It fetches `/api/extensions` and imports each live or not-running module by its `/ext/...` URL. Each import and each `init` call is in its own try/catch, so a broken plugin can't take down `app.js`.
  - `scan_imports` rejects `import(` everywhere, with no allow-list in E0. E2 adds a tight exception for the loader: an exact token at its position, only in `js/extensions.js`, with a test pinning one occurrence and that it only imports URLs under `/ext/`.
- **Load time limit:** each import and each `init()` is raced against a timeout (10 s, injected for tests). One that does not finish breaks only its extension ("its code did not finish loading"), and a late answer does not mend it.
- **Refresh after install or removal:**
  - a `refresh()` called while one is running gets one more run after it (a dirty flag), so the list read is never older than the call; `refreshIfStale` shares a running one. A refresh that could not fetch the list does not count toward the 30 s;
  - the Updates page, when a plugin install job ends, reloads the page if the console package's version no longer matches the running console (the install pulled in a console update); otherwise it refreshes the extensions at once and once more about 6 s later (the new plugin's source may not be described yet). The router calls `refreshIfStale` at most every 30 s on a route change;
  - newly listed extensions are imported and their nav entries drawn; ones no longer listed are removed from the menu and slots, and their pollers stop;
  - no console restart is needed.
- **The host object, frozen and versioned:**

```js
host = {
  api: 1,
  pkg: "mdma-usb",
  request(sourceRequest, { waitMs } = {}),   // → Promise<success payload>; rejects with HostRequestError (Decision 7)
  h, fill, icon,                            // DOM helpers from core.js
  toast(text),
  confirm({ title, body, confirmLabel, destructive }),   // → Promise<boolean>; destructive.js / confirmDlg
  failure(what, error),                     // errors.js wording; understands HostRequestError
  lifetime(), createPoller(opts), followJob(opts),       // poll.js
  formatBytes(n), formatDuration(s),        // format.js
  navigate(hash),
  refreshNav(),                             // poll this extension's nav entries now (added within v1, E4)
}
```

- **Host details:** `host.h` drops an `html` attribute (plugin text is text); pollers, jobs and lifetimes made through the host are stopped when the extension is dropped, and forgotten as soon as they are stopped or finish; `HostRequestError.kind` is one of the eleven refusal kinds or `unknown` (a kind this console does not know), or `unreachable` for status 0; `host.failure` uses the console's wording when the node sent no sentence; `waitMs` is sent only as a positive whole number.
- **Not in v1:** the shared clipboard, the store, the player, raw `fetch`/`api`.
- **Shape and versioning:**
  - the shape is declared in `projects/mdma-console/types/host.d.ts` (with `NavStatus` and `HostRequestError`). It is not served; plugins refer to it with JSDoc typedef comments;
  - `host_api` goes up only for a breaking change, and additions are allowed within a version;
  - the console supports v1 only for now.

### 7. Backend: one generic forwarder and one error contract

#### 7.1 The forwarder

`POST /api/source-request`, body `{ "request": <SourceRequest>, "wait_ms"?: <=30000 }`:

1. **Parse:** the body must be `Content-Type: application/json`, otherwise 415. This is the CSRF guard: a cross-origin JSON POST needs a preflight, and the console answers no CORS. As a second guard, a request is 403 (`cross_site`) when `Sec-Fetch-Site` says `cross-site` or an `Origin` is present and is not the `Host`. A `wait_ms` of 0 counts as absent. The body limit is 64 KiB. The body is parsed as a typed `SourceRequest`; an unparsable one is 422, and the gateway is not asked.
2. **Check the kind is allowed.** `kind → capability_for(kind)`. The capability must be in the union of the `requires` of the installed, non-broken extensions, and never `Config` (config keeps its multipart route with its caps and secret handling). Otherwise 403.
3. **Find the source:** `source_with(capability)`. If there is none, 503 with `Retry-After: 5`.
4. **Forward** as `GatewayRequest::Source`, waiting `wait_ms` (default: the transport's).
5. **Answer:**
   - **success** is 200 with the source's success payload (the `SourceResponse` JSON);
   - **a refusal** is the error contract below, never a 200 (Decided);
   - **transport and gateway failures** keep `source_request_failure_status` and `gateway_failure_status`, in the same body shape, except `NotInstalled` (the source vanished since `source_with`), which is the no-source answer (503 `unavailable`, reason `no_source`, with the capability and no source name).

**Addressing by capability, not source name.** Clients address what a source can do (the `source_with` rule), so plugin JS never needs a source name.

**Exposure:**
- the forwarder only ever builds `GatewayRequest::Source`, never `Admin`, so `admin_allowed` (ADR-048 §9) stays the only way to mount, unmount or write markers. mdma-usb reaches mdma-admin over the local socket;
- Import and Eject are mdma-usb *source* requests, already reachable over 5555. The forwarder makes nothing reachable that wasn't, and it is narrower (an allow-list, never config).
- Per-client authentication is out of scope (#199).

#### 7.2 The error contract

**`source_protocol` gains one classification, used by every client:**

```rust
/// What kind of "no" a refusal is, whatever protocol said it. Closed; a kind this build does not know
/// reads as `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalKind {
    Invalid,          // the request's values cannot be used
    NotFound,         // what it names does not exist
    Conflict,         // the node's state does not allow it now; something must change first
    Busy,             // a job holds what it needs; the same request later may work
    Unavailable,      // something the source needs is not there (the library, a service)
    Forbidden,        // not allowed
    TooLarge,         // the request is too big
    NoSpace,          // the node's storage is too full
    Unauthenticated,  // the source's login is missing or expired
    RateLimited,      // asked too often (upstream)
    Failed,           // the source failed
    #[serde(other)]
    Unknown,
}

/// A refused request, as every client sees it.
pub struct Refusal {
    pub kind: RefusalKind,
    pub message: String,                // the protocol error's Display
    pub detail: serde_json::Value,      // the protocol error as it serializes
    pub retry_after: Option<Duration>,
}

impl SourceResponse {
    /// The refusal this answer is, or None for a success.
    pub fn refusal(&self) -> Option<Refusal>;
}
```

- **Classification only.** `refusal()` is computed from the typed answer: one exhaustive, trait-free `match` over `SourceResponse` and over each protocol's error enum, in `source_protocol`, which already re-exports every plugin protocol.
  - **The wire between source and console does not change.**
  - **A new error variant in any plugin protocol won't compile** until it is classified.
  - **The console calls this one function** and knows no plugin error.
- **A job that ended badly is not a refusal.** `UsbImportStatus { phase: Failed }`, `ImportStatus::Failed`, `RenderStatus::Failed` are the *state* of a job, read successfully: 200. A refusal is a request that was not carried out.
- **Kind → HTTP**, one function in the console, `api::refusal_status`:

| kind | status | header |
|---|---|---|
| invalid | 422 | |
| not_found | 404 | |
| conflict | 409 | |
| busy | 409 | `Retry-After` when the refusal gives one |
| unavailable | 503, or 504 for a console that gave up waiting (amended 2026-12-27) | `Retry-After` (given, or 5) |
| forbidden | 403 | |
| too_large | 413 | |
| no_space | 507 | |
| unauthenticated | 401 | |
| rate_limited | 429 | `Retry-After` |
| failed, unknown | 502 | |

  - **`failed` is 502, not 500 (Decided).** The console is a gateway in front of the source, and 502 is what `source_failure_status` and the capture routes already answer for a source that failed. 500 stays for the console's own bugs.
  - **Busy is 409, separate from conflict by `kind` and `Retry-After` (Decided).** 503 is kept for "no source / unavailable", so that a page can tell "not running" from "running, but busy".

**Error body, exactly.** Every non-2xx answer of `/api/source-request`, the console's own edge refusals included:

```json
{
  "error": "cannot eject sda1 now: an import is still running; try again in a moment",
  "kind": "busy",
  "detail": { "kind": "busy", "device": "sda1", "what": "an import" }
}
```

| field | rule |
|---|---|
| `error` | always; a sentence for a person (the protocol error's `Display`, or the console's) |
| `kind` | always; a `RefusalKind` in snake_case |
| `detail` | always; an object, `{}` when there is nothing. For a source refusal, the protocol error as it serializes (the plugin's JS reads its own tags there). For the console's own refusals, `{ "reason": ... }` with: `"no_source"` (+ `"capability"`), `"not_allowed"` (+ `"request"`, `"capability"`), `"bad_request"`, `"media_type"`, `"gateway"`, `"too_large"`, `"internal"`, `"cross_site"` |
| `retry_after_secs` | present exactly when a `Retry-After` header is sent |

The console's own refusals:
- 415 is `kind: "invalid"`, reason `media_type`;
- 422 parse is `invalid`, `bad_request`;
- 403 is `forbidden`, `not_allowed`;
- 503 with no source is `unavailable`, `no_source`;
- an unreachable gateway is 503 `unavailable`, `gateway`.
- *Amended 2026-12-27 (Joakim decided, Ludwig 1307: "Try again in a moment." only where waiting can help):* a gateway that cannot reach the source, or a console that gave up waiting, is also `unavailable`, `gateway`: 503, and 504 for the timeout, which no kind says (`transport_kind` gives the kind from the cause, `transport_status` the status). `failed` stays 502 for a lasting fault, as decided above.

**How the existing protocols map** (one exhaustive `match` each, in `source_protocol`; tests pin every variant):

| answer | variant → kind |
|---|---|
| `SourceResponse::Error(SourceError)` | NotAuthenticated → unauthenticated; RateLimited → rate_limited (`retry_after_secs`); ItemNotFound → not_found; InvalidRequest → invalid; ImportInProgress, CheckInProgress, SyncInProgress → busy; PlaylistNotLinked → conflict; SyncFailed, DownloadFailed, Internal, CheckFailed, Unsupported → failed |
| `Devices(DevicesResponse::Error { DevicesError })` | NotFound → not_found; Ambiguous → invalid; Unreadable → invalid; Conflict, AlreadyRegistered → conflict; Busy → busy; MarkerNotWritten, RegistryNotSaved, EjectFailed → failed |
| `Import(ImportResponse::Refused { ImportRefusal })` | Device { cause } → the cause's kind (the row above); Busy → busy; Unusable → invalid; NoPlan, Stale → conflict; NotReady → busy |
| `Capture(CaptureResponse::Error { CaptureError })` | AlreadyRecording, NotRecording, SinkAtOtherRate → conflict; NoInput, SeveralInputs, NoSuchInput, UnsupportedFormat → invalid; NotEnoughSpace → no_space; Failed → failed (the same statuses `capture.rs` answers today) |
| `Recordings(...)`: `Error{ImportError}`, `MetadataRefused`, `BinRefused`, `RenderRefused`, `AdoptRefused` | *NotFound → not_found; AlreadyRunning, ImportRunning, BinBusy, JobRunning → busy; NotBinned and other state mismatches → conflict; NothingToSet, CoverUnsupported, NoParts, PartNotReady, Unrenderable, RenderError::TooLarge (an output-format limit, not a big request) → invalid; Library → unavailable; Environment → failed; `RenderError::CoverNotFound` → failed (a recording that is there names a cover the node does not hold: the node's inconsistency; `MetadataError::CoverNotFound`, where the caller names the cover, stays not_found). Every variant is listed in E1a. |

- **`source_failure_status` becomes `refusal_status(error.refusal().kind)`.** One policy for the console's existing source routes too. The statuses for `SourceError` don't change.
- **mdma-cli and mdma-tui may use `refusal()`** for exit codes and wording later.

**JS side.** `host.request()` resolves with the success payload. It rejects with a typed error:

```js
class HostRequestError extends Error {
  status;      // HTTP status, 0 when the console could not be reached
  kind;        // RefusalKind, or "unreachable" for status 0
  detail;      // the body's detail object
  retryAfter;  // seconds, or null
}
```

`host.failure(what, e)` words a `HostRequestError` with `e.message`, as `errors.js` does for console calls. Plugin logic branches on `e.kind`, and on `e.detail` for its own tags.

### 8. View models for plugins (amends ADR-040 Decision 1; Decided)

- **A plugin's "server" is its source,** and its view model is the source's answer. The console adds no Rust per plugin.
- **Text the CLI prints too is shared in Rust:**
  - for USB, a `usb_view` component takes `plan_lines` and the progress and done wording out of `mdma-cli/src/usb_import.rs`;
  - mdma-usb puts those `lines` into its import status answer;
  - the CLI uses the same component.
- **The plugin's JS** has pure logic modules (`*Logic.js`, tested in Deno) and thin views. UI-only wording lives there: buttons, phase labels, the short nav `detail`s.

### 9. Where plugin UI lives in the repo, and packaging

- **Location:** `projects/<pkg>/console/`, with the deployable it belongs to:
  - `extension.json`, `main.js`, `*Logic.js`;
  - `tests/*.test.js`, which are not shipped.
- **Packaging:** `create-service-package.sh` copies `projects/<pkg>/console/{extension.json,*.js}` into `usr/share/mdma/console/extensions/<pkg>/`. Removing the package removes it.
  - Files are 0644 and directories 0755. The helpers (`console_dir_for`, `console_extension_files`, `install_console_extension`) live in `scripts/package/lib-srcpkg.sh`, shared with the verifier; `just console-ext-package-test` tests them on a fixture.
  - `pkg-verify-static` checks that every `projects/*/console/` belongs to a package (`void-packages/srcpkgs/<pkg>` exists). `pkg-verify` (needs the built packages, so CI) checks that the package holds the same file set with identical content and mode 0644, and its "nothing else is in the package" check knows the extension files.
- **Validation in the plugin's own tests:** each plugin project runs a Rust `#[test]`, in a module of its own, that passes its source `console/` directory through `console_extension::validate_source_dir(dir, "mdma-<pkg>")`.
  - It reads exactly what the package selects (`console_extension_files`): the regular files of the directory itself named `extension.json` or `*.js`. Every subdirectory (`tests/`), every other file and a name that is no text are ignored, as `find -type f` ignores them.
  - What is selected is checked as strictly as an installed extension: a name the loader refuses (`a.b.js`) or a symlink named like a module fails (`symlink_metadata`), then the same snapshot, import and URL checks run.
  - `load`, `load_as`, `validate` and `validate_dir` stay strict about the whole directory, as the console reads an installed one.
- **JS recipes:** `just console-js-test` and `console-js-check` also cover `projects/*/console/` (`tests/*.test.js` and `*.js`). They are bash recipes with `nullglob`, so they work while no project has a `console/` directory.

### 10. Updates: optional plugins are marked (Decided)

- **The installed-packages list on Settings → Updates** gives every package tagged `mdma-plugin` an "Optional" badge.
  - The tag comes from the installed package's metadata, falling back to the synced index (the same whole-word `PLUGIN_TAG` rule as `packages.rs`).
  - Installed tags, when present, decide; the index is consulted only when the installed package has none.
  - Two `xbps-query -p tags -s mdma-plugin` runs (installed, index) serve the whole list, not one per package.
- **No Remove button yet.** A package removed with xbps disappears from the menu at the next `extensions.refresh()`.

### 11. Testing

- **`console_extension`:**
  - the manifest table: valid; unknown slot; `Unknown` capability; bad id; unknown `after` anchor kept as-is (placement is the console's); unsupported `host_api`; `poll_s` clamped (and a float `poll_s` invalid); duplicate ids within a slot; a nav or settings entry without a page of the same id; `config` in `requires` rejected (empty `requires` fine); titles of 1 to 60 characters;
  - the validator: an import outside the directory, a dynamic import, an external URL, a symlink, a symlinked extension directory, an oversize file, a bad file name, a non-UTF-8 file name or module;
  - the fail-closed import forms: no space after `import`, `}from`, `export{`/`export*`, a `from` clause on its own line, two statements on one line, `import (`, single-quoted re-exports, a multi-line re-export;
  - the extra URL forms: any letter case, `ws://`/`wss://`, escaped `:\/\/`, a protocol-relative string literal (and not a `//` comment);
  - stable tags.
- **`source_protocol`:**
  - every error variant of every protocol has a kind (a table test);
  - `refusal()` is `None` for every success answer, and for every status that holds a failed job;
  - `detail` is the variant's serialization.
- **Console Rust:**
  - discovery over a temporary directory; serving (tag, immutable, 404 never cached); `/api/extensions` states;
  - forwarder: 415, 422, 403, 503 `no_source` + `Retry-After`; each `RefusalKind` → status, headers and body, by `FakeGateway`; a success is 200; `wait_ms` capped; nothing forwarded on an edge refusal;
  - `source_failure_status` statuses unchanged;
  - CSP (E5).
- **Console JS (Deno, pure):**
  - the loader with an injected `importer` and fetch: a failure is isolated, refresh adds and drops extensions;
  - `navStatusOf` (clamps, truncation, defaults, junk, the four activities, `key` and `action` rules);
  - a line action calls `nav.<id>.action(actionId, lineKey)` and marks the button busy until it settles;
  - the live region follows the announcement table (into `busy`/`waiting`/`attention`, `busy` to `ok`/`idle` as "done", everything else silent);
  - nav placement by anchor;
  - nav poller pausing (injected `env`);
  - `HostRequestError` built from each body;
  - slot merging.
- **Plugin JS (Deno, in the plugin's directory):**
  - logic over protocol JSON fixtures pinned by the protocol crate's serde tests (ADR-040 §3);
  - a shared `fakeHost.js` (`projects/mdma-console/tests-js/fixtures/`) records `request` calls, answers from a script, and can reject with a `HostRequestError` of any kind.

### 12. Migration and scope

- **Now:** the USB drives nav entry and page are new code on the mechanism.
- **E6 (built, see "As built: the capture panel (E6)"):** the capture Record panel moved to `recordings.top`, shipped in mdma-capture. `capture.rs`, `capture.js`, `captureLogic.js` and the not-installed hint are gone (Decided: the hint goes). Capture's statuses come from the shared refusal contract.
- **Later:** the recordings pages (mdma-usb). They mix library facts with the Recordings capability, so they move when a slot for "a built-in page whose actions come from a plugin" is designed. Until then they stay hardcoded and gated.

## Consequences

- **Plugin UI ships with the plugin's package.** The console changes only for a new slot or host function (a `host_api` decision).
- **The console stops depending on plugin semantics and error policies.** It still compiles `source_protocol`'s closed `SourceRequest` and the refusal classification, so a plugin that grows its protocol needs a console from the same release. Accepted: one repo, lockstep versions.
- **One refusal classification for every source answer.** HTTP statuses for source refusals are decided in one console function; the CLI and TUI can share the classification.
- **Errors are never 200s.** A failed *job* is still a 200 status read.
- **One dynamic `import()`**, confined by the asset test.
- **The menu polls a little** while plugin nav entries are visible: 0.1–1 request a second per tab, nothing while the tab is hidden. Sources must answer status requests from memory.
- **Plugin JS has its own cache tag and size cap,** outside `JS_BUDGET_GZ`.
- **A CSP header** enforces "no external requests" in the browser (E5).

## Alternatives considered

- **Keep hardcoding with capability gating (today).** Every plugin UI is a console change. It fails the dependency-inversion requirement. Rejected.
- **UI declared in the Describe answer only.** The source would also have to serve the JS, UI concepts would enter a protocol the CLI and TUI share, and there would be no page while the source is down. Rejected as the home for code; Describe is kept for liveness.
- **Files only, without liveness.** It would show an import UI for a stopped source. Taken as the code half.
- **A server-side plugin registry over IPC.** Runtime coupling, start ordering and persistence, when xbps already maintains the file system as a registry. Rejected.
- **Iframes per plugin.** They duplicate the shell, theme and router; resizing and focus are awkward; postMessage glue; heavy on a phone. The isolation doesn't buy much with first-party signed packages. Rejected for now.
- **Web components as the mechanism.** A rendering technique, not discovery, versioning or liveness. Custom elements can't be unregistered on refresh. Not mandated.
- **Static imports via a generated module or an import map.** One broken plugin aborts the console's module graph, an import map needs an inline script, and new plugins need a reload. Rejected.
- **In-band errors as 200 with the payload.** Rejected by Joakim: errors as OKs are an anti-pattern.
- **Per-plugin HTTP status mapping in the console** (today's `capture.rs::refusal_status`). The console would know every plugin's errors. Rejected for the classification in `source_protocol`.
- **A refusal on the wire** (every protocol's error replaced by `Refusal`). It changes every protocol, and plugins lose typed errors. Rejected: classify, don't replace.
- **A manifest-named source request for nav status.** The console would map protocol answers to lines, which breaks "the console is ignorant of what the lines mean", and two requests couldn't be combined. Rejected for the module's `nav.<id>.status()`.
- **Raw JSON pass-through** (peek at `type`). Loses typed validation and the refusal classification at the edge. Rejected while releases are lockstep.

## Phases

- **E0:** the `console_extension` component (manifest types, validator, snapshot, tags; `scan_imports`/`fnv1a`/`tag_of` move from `assets.rs`).
- **E1a:** the refusal contract in `source_protocol` plus `api::refusal_status`; `source_failure_status` re-expressed through it.
- **E1:** the console backend: discovery, `/ext/...`, `/api/extensions`, `/api/source-request`.
- **E2:** the loader, the host object, the page and settings slots.
- **E2n:** the nav slot (`navLogic.js`, `navUi.js`; built, see "As built" below).
- **E3:** packaging (built: see section 9).
- **E4:** the USB drives UI in mdma-usb, plus `usb_view` (built, see "As built: the Drives UI").
- **E7:** the "Optional" badge on Updates (built: `optional` on each `/api/packages` row, `packageBadge` in `logic.js`).
- **E5:** the CSP (built, see "As built: the CSP (E5)" below).

These are the tester's goal. After them:
- **E6:** the capture migration (built, see "As built: the capture panel (E6)").

### As built: the Drives UI (E4)

- **`usb_view`** (`components/usb_view`, in both profiles and the root manifest) holds `plan_lines`, `progress_line`, `finished_lines`, `files_text` and a new `status_lines` (the plan while it waits, the progress while it runs, the result after). `mdma usb import` uses them, with its output unchanged and its exact-string tests kept.
  - **Audience.** `plan_lines`, `finished_lines` and the upload's `summary_lines` take an `Audience` (`Terminal` or `Screen`, defined in `library_scan`, re-exported by `usb_view`). A terminal is told the commands: "see --list", `` `mdma library track restore` ``, "Run the command again". A screen is told none: those parentheticals are dropped and the words are "Import again". `status_lines` says the plan, the progress and the result to a `Screen`; a `usb_view` test pins that no screen line contains "command", "--" or a backtick.
  - **Shared words moved down.** The upload's `summary_lines` is in `library_scan::words` (the CLI's `upload` and `usb_view` share it). `duration_text`/`Precision`, `rate_text` and the new `bytes_progress_text` (how far the bytes are, how fast, how long is left; the upload's hashing line and the import's progress line both use it) are in `storage_primitives`, so `usb_view` no longer depends on `recordings_view` (which re-exports them under their old paths). The upload's `files_text` is `usb_view`'s.
- **Protocol (all additive, `#[serde(default)]`; an older node answers without them):**
  - `UsbImportStatus` gained `job: u64`, the node's number for the job, new at every plan (a plan and its copy are one job; it is the plan counter), and `acknowledged: bool`.
  - `ImportRequest::Dismiss { job }` marks the last job `acknowledged`. It is memory only: it touches no hardware and holds no job slot. A job that is not the last, one that is not over, or no job at all is refused as `Stale` (kind `conflict`). Answered with the status.
  - The words for the job are not state: `ImportResponse::Status { status, lines }` carries them, worked out from the in-memory status for every answer that carries one (Plan, Start, Cancel, Dismiss, Status). The CLI ignores `lines` and is unchanged.
  - Compatibility tests: an answer without `lines`, a status without `job` or `acknowledged`, and a request with `Dismiss` all read and write as above (`usb_protocol`).
- **Poll cost, measured:** `ListDevices` is `DeviceTable::entries()` (a lock, a clone, `identify` over the registry in memory) and the import `Status` is a clone of the status under a lock. Neither spawns, mounts or reads the medium; two tests pin it (hardware log empty after five polls of each; a waiting plan holds no slot). Nothing was cached because nothing needed to be.
- **Files** (`projects/mdma-usb/console/`): `extension.json` (as in section 2), `main.js` (`init(host)`), `drivesLogic.js` (pure: `drivesNavStatus`, `pageModel`, `outcomeOf`, `focusTarget`), `drivesApi.js` (requests, `perform`, `ejectByKey`, `createDrives`), `drivesPage.js` (the thin view). `tests/*.test.js` run under `just console-js-test` and use the console's `fakeHost.js` and `navLogic.js` (so a nav status the console would clamp fails there).
- **Fixtures pin both sides.** `tests/fixtures/*.json` (a `DeviceEntry`, a card reader with no card, a `UsbImportStatus` running and one with a plan, and the two `SourceResponse` envelopes) are what the JS tests build every answer from. mdma-usb's `console_part` test reads each into the protocol type and writes it again, expecting the same JSON, so a field renamed on either side fails in both `cargo test` and `just console-js-test`.
- **The nav status gives no `summary`:** the console words it from the lines ("Drives: connected MUSIC, Ready"). Its `empty` is "No drives".
- **Sharing the node's answers.** `createDrives` makes one load at a time (the menu's poll, the page's poll and the actions all ask through it), keeps the last answer and when it came (reused for under a second by the menu), and tells the page of every answer it applies (`onLoaded`), so the page redraws on the menu's polls. An answer asked for before a fresher one came is dropped, not shown over it. The page's own poll and the look after an action always ask again; the page asks through `poller.poke()`, never a second fetch of its own.
- **Dismiss is the node's.** A failed, or partly failed, outcome stays `attention` until `Dismiss { job }` marks the job `acknowledged`, which every open console then sees; a new job that fails the same way is another `job` and not acknowledged. Once seen, the page hides the error and the node's lines. The menu follows at its next poll, so after a dismiss on the page the rail can show the old state for up to one interval (2 s while busy, else the manifest's 10 s).
- **Eject** is one function, `ejectByKey`, for the menu and the page: it looks at the node again before it decides whether a job still works on the drive (and so whether to ask), whatever was drawn a moment ago.
- **Planning a drive while a plan waits on another** says so in a note on the drive and asks first (`host.confirm`), because the node drops the waiting plan.
- **Page behaviour:**
  - buttons carry `data-k="<drive>:<button>"`; a redraw puts the focus back on the same button, else the first of the same drive, else the drive's group (`focusTarget`, pure and tested);
  - a button that waits is `aria-disabled`, not `disabled`, and a click on it is ignored (as the rail's);
  - the progress bar is named "<drive> progress";
  - the page polls at 2 s while a job runs and 10 s otherwise (the poller is replaced when that changes);
  - a refusal that is `busy`, `unavailable`, `rate_limited` or `unreachable` makes the buttons wait for the node's `Retry-After` (5 s without one, at most 60), is shown in the node's words, and when the time is up a timer (injected in tests) frees the buttons and pokes the poller; `not_found` says the drive is no longer connected; any other refusal (a stale plan among them) is worded by `host.failure`, and the page looks again after every action.
- **Decided (Joakim, 2026-12-07)**, confirming the architect's reading of the `attention` decision (which named a failed import and a plan waiting for OK only): a card **conflict** ("Same id as another card"), a drive that is **unreadable** by a failure ("Cannot read the drive") and a **done** import with files that failed ("Imported 8, 1 failed") also show `attention`; an unreadable file system shows `idle`.
- **Decided (Joakim, 2026-12-07, after a real test on stage2): a plan waiting for OK is `waiting`, not `attention`.** It is normal flow, so it shows an "i" (information) in the accent colour, not a "!". The console gained the activity value `waiting`:
  - indicator: an accent dot with an "i" glyph (not colour alone); it counts for the Home dot; the accessible prefix is "waiting for you"; the live region announces into `waiting` as "<title>: waiting for you";
  - overall precedence in the Drives entry: attention > waiting > busy > ok > idle (the console takes the plugin's overall value as it is); an unknown value is still `idle`;
  - mdma-usb: a waiting plan is `waiting`; a failed import, a card conflict, an unreadable drive and a done import with failures stay `attention`. The earlier "a plan waiting for OK" part of the `attention` decisions (above and in section 3.1) is superseded.
  - Adding a value to a field the console already validates (an unknown value reads as `idle`) is additive, so `host_api` stays 1.
- **`host.refreshNav()` (added within host v1).** The menu entry polls at 10 s while idle, so an import started on the page could be nearly over before the entry changed. `host.refreshNav()` asks the console to poll the calling extension's nav entries now: navUi.js pokes each of that package's entries' pollers (`createNavEntry(...).refresh()`; the poller coalesces), and only that package's. It does nothing once the extension's life has ended. Per the `host_api` rule (additions are allowed within a version; a bump is for a breaking change) this is no bump; it is in `host.d.ts` and the fake host. The Drives code calls it after every action that sent a request (`perform`: Plan, Start, Cancel, Dismiss, Eject, also after a refusal, which may have changed what the node says), not when nothing was sent (a declined question, no plan to start).
- **Ejected, safe to remove.** `DeviceEntry` gained `ejected: bool` (`#[serde(default)]`, additive; an older node answers without it). mdma-usb's `Mounts` keeps the ejected `(device, diskseq)` set (cleared when the medium is out and in again), and the service fills `ejected` when it lists. An ejected drive is shown as detail "Ejected, safe to remove", activity `ok`, with no eject action in the menu and no buttons on the page (no Import either); a job's status for it is not said. The fixtures pin it (`device_entry_ejected.json`).
- **Provisional, for Joakim to confirm:** one nav line per partition `DeviceEntry`; a reader without a card is hidden; a registered recorder card shows "Recorder card" and can only be ejected (its import is Recordings').
- **Validation of the plugin's source** uses `validate_source_dir` (section 9), so `console/tests/` and its fixtures are no problem.
- **Icons:** the sprite gained `usb`.
- **For the browser to confirm:** the rail entry and Home group with a real drive; the progress meter and the `.list` rows of the page on a phone; that the focus really stays on a button across a redraw; that ejecting from the rail while copying shows the confirm dialog.

### As built: the capture panel (E6)

- **The panel slot** (`extensionsLogic.js`, drawn by `extensionsUi.js`):
  - `panelsAt(exts, mount)` lists the panels of a mount point: the panel contributions of every **live** extension whose module gave a function under the contribution's id, keyed `<pkg>:<id>` and ordered by that key. Not running and broken extensions give none, so a panel is hidden until what it needs runs (no "not installed" hint).
  - `mountPanels(...)` (pure; the registry, container, slots and lifetimes are injected) gives each panel a slot of its own, runs it as a view (`runView`: a panel that throws or rejects only has its slot emptied, is logged and told to `onFail`; the others still mount), cleans the panels up when the set changes and when the page's life ends, and listens to the registry (`subscribe`). `panelsChanged` compares keys and functions, so a registry change that changes no panel draws nothing, and an extension loaded again (new functions) is mounted again.
  - `extensionsUi.mountPanels(mount, container, ctx, life)` is the page's one call; `recordings.js` makes a `div.ext-panels` above its list and calls it with `"recordings.top"`.
- **`ctx` of `recordings.top`** (`RecordingsPanelContext` in `host.d.ts`): `recordingEnded()` and `life`. The panel calls `recordingEnded()` when a recording session has ended (by its own Stop, or found over by its poll); the page then reads its list every `LIST_POLL_MS` until it is longer than it was (`hasAppeared`), and gives up after `LIST_GIVE_UP_MS` (both moved to `recordingsLogic.js` from the capture logic). `life` ends when the panel is taken off the page. The slot a panel is given is an empty `div.ext-panel` with `data-panel="<pkg>:<id>"` (hidden while empty); the panel may set ARIA attributes on it and uses `ctx.life` for its own cleanup (the console ends it when the panel is taken off).
- **Panel vocabulary.** An extension ships no CSS in host v1, so the console's stylesheet knows a small generic set of classes, documented as `PanelClasses` in `host.d.ts`: `ext-panel`, `panel-fields`, `panel-big`, `panel-clock`, `level-meter`, `pre-line`, `warn`. The console knows no plugin's class names (the old `.capture*` rules are renamed). The level bar keeps the console's `.meter i` with an inline `width` (the way every other meter of the console is drawn; it depends on the CSP's `style-src 'unsafe-inline'`); a `<meter>` would not take the console's look.
- **Files** (`projects/mdma-capture/console/`): `extension.json` (requires `capture`; one `panel` on `recordings.top`, id `record`), `main.js` (`init(host)` returns `panels: { record }`), `captureLogic.js` (pure UI logic: choices, the clock and meters of a live session, the words of each refusal), `captureApi.js` (the typed `SourceRequest::Capture` requests and the unwrapping), `capturePanel.js` (the thin view). Tests in `tests/` (`captureLogic.test.js`, `capturePanel.test.js` against the console's `fakeHost`).
- **Requests are the source's own.** Status, Inputs, Start and Stop go through `host.request` as `{ type: "Capture", op: ... }`; a start and a stop send `waitMs` 15000 (the old `SESSION_TIMEOUT`). The poll is a plain `Status` request on `host.followJob` (1 s, 5 failures lose it), so nothing capture-specific had to be added to the host.
- **The words are the source's (section 8, the E4 `lines` pattern).** The capture wording (`capture_lines`, `session_lines`, `input_lines`, `CaptureView`) moved out of `recordings_view` into a new component, `capture_view` (`recordings_view` re-exports it, as it does `duration_text`). `capture_protocol` gained `lines` (`#[serde(default)]`, so an answer of an older source still reads) on `CaptureResponse::Status` (`capture_lines(&status)`) and `Stopped` (`session_lines(&summary)`); mdma-capture fills them. The CLI ignores them and words as before (its output is unchanged, its exact-string tests are kept). The panel shows `lines` as they come: the live view is the source's progress lines (elapsed, part, space, drops, peaks, clips, clock verdict) under the clock and bars, and a session that ended shows the stop's lines, or, when the poll found it over, the status's own lines ("Not recording", "Last session:" and the session) and then that the list will have it. The panel keeps only UI logic: the clock (`host.formatDuration` of the typed frames), a bar and a hot mark per channel from the typed peaks, the warning colour (clips, lost frames, a clock that is not the input's) and the refusal words. Compared with the old panel, the per-channel dBFS text and the "part · free · clips" line are now the progress lines.
- **Refusals.** The panel words a refusal by `e.detail.kind`, which is the source's `CaptureError` tag (`already_recording`, `not_recording`, `no_input`, `several_inputs`, `no_such_input`, and the node's own sentence for `unsupported_format`, `not_enough_space`, `sink_at_other_rate`); anything else is `host.failure`. HTTP statuses come from `api::refusal_status` (conflict 409, invalid 422, no_space 507, failed 502), the same as `capture.rs` answered. The `already_recording` case looks at the node again, as before.
- **Changed with it.**
  - Whether the panel exists is the registry's call: a node without the plugin, or with its source stopped, shows no Record panel and no hint.
  - A panel that is there and cannot read the recorder never vanishes silently: any failure of a Status shows "Couldn't read the recorder: ..." (by `host.failure`) and "Check again", and a failure that goes on keeps its line. Before, only "not installed" had the hint and any other failure left the panel empty.
  - A start or a "Check again" that overlaps another look gives way to the newest (a generation counter), and the follower of a session is stopped before another starts, so there is only ever one poller.
  - A Stop whose question was answered after the session had already ended sends nothing.
  - As before, an idle panel does not poll: a session a CLI started appears after a reload (or when Record finds "already recording" and looks again).
  - The 503 `no_capture_source` reason is gone with the routes (it is `no_source` in the forwarder's body).
- **Fixtures pin both sides.** `tests/fixtures/*.json` (the five answers with their `lines`, the five requests, the nine `CaptureError` details) are what the JS tests build everything from. `src/console_part.rs` reads each into the protocol types and writes it again (requests are compared as serialized, because an absent field is written as `null`), checks that the `lines` in the fixtures are what `capture_view` says, pins the errors against an exhaustive `match` over `CaptureError` (a new variant does not compile until it is named, and the test fails until the fixture has it), and passes `console/` through `validate_source_dir`.
- **Deleted from the console:** `capture.js`, `captureLogic.js`, `tests-js/capture.test.js`, `src/api/capture.rs` with its four routes and tests, their asset entries, the capture types of `api.d.ts`, and `capture-protocol` as a console dependency (`source_protocol` re-exports `CaptureError` for the one test that needs it).
- **`export.rs` follows the contract.** `export.rs` no longer has its own table: `render_status` asks `source_protocol` for the refusal's kind and `api::refusal_status` for the status, so `Library` is 503 (was 502) and `Environment` 502 (was 500). `RenderError::CoverNotFound` is classified `failed` (502, as before) instead of `not_found`: the recording is there and names a cover the node does not hold, which is the node's inconsistency and not a wrong request (`MetadataError::CoverNotFound` stays `not_found`: there the caller names the cover). Section 7.2's Recordings row says so.
- **For the browser to confirm:** the Recordings page with mdma-capture installed and running (the Record panel at the top, input and rate choices, meters moving, Stop asks first, the recording appears in the list after a stop), with the package installed but its source stopped (no panel, no note), and with the package absent (no panel, no note); after installing or removing the plugin from Updates the panel appears or goes without a reload (the registry change redraws it).

### As built: the CSP (E5)

- **One layer:** `csp::apply` (`projects/mdma-console/src/csp.rs`), the outermost layer of `app()`, sets `Content-Security-Policy` on every response: pages, assets, `/ext`, the API, errors and 404s.
- **The policy:**

  ```
  default-src 'self'; script-src 'self' 'sha256-/wxU0P2Ck+5r+YTBgZqUpJY1vm0CyC64zAQ2mfxi8UQ='; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data: blob:; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'
  ```

  `style-src` is explicit and permissive (views set `style` attributes). The console loads no fonts, so `font-src` falls back to `default-src`. Media (the recordings' `<audio>`) comes from `/api/recordings/...` and is covered by `default-src 'self'`.
- **The policy is one literal** (`POLICY`) with the hash spelled out; a test recomputes the sha256 of the theme script's exact bytes in the *rendered* shell and fails if the literal does not contain it.
- **Regression tests:** the header on a page, an asset, an `/ext` path, an API answer, a 404, the `/classic` redirect, `/admin`, a 413 and a 415; the exact policy; a scan of `templates/` (lower-cased; `<script` without `src`, `[\s/]on[a-z]+\s*=`, `javascript:`) that allows no inline `<script>` but the theme one, with tests of the scan itself (`ONCLICK=`, `<svg/onload=`, a tab before `onload`, `onclick = "..."`, `<SCRIPT>`).
- **Admin confirmations fail closed:** the buttons are `type="button"` with `data-confirm`; `adminConfirm.js` calls `form.requestSubmit()` only after `confirm()` says yes, so without the script nothing is sent. `/admin` is `Cache-Control: no-cache` (it embeds the asset tag, like the shell).
- **Audit result:** the only thing that broke was the admin page's three `onsubmit` attributes (now as above). No eval, `new Function`, string timers, external fonts or origins, workers, service worker or manifest exist. Covers are the console's own `/cover` and `/covers`. The two GitHub addresses in `cliLogic.js` are text and links only (navigation is not restricted by this policy).
- **For the browser to confirm:** no CSP violations in the console log on Home, Library, Queue, Playlists, Recordings, Settings, Updates, About and Drives, nor on `/admin` (its confirmations still ask).

### As built: the nav slot (E2n)

Amendments that settle what 3.1 left open, and the two places where 3.1 was changed (marked "amended in E2n" above: polling does not depend on the layout, and a failing entry never stops asking).

- **Files.** `navLogic.js` is pure and tested in Deno: `navStatusOf`, `describeStatus`, `announcement`, `homeDot`, `navEntries`, placement (`anchorOf`, `entriesAfter`), `entryView` and `createNavEntry` (the poll, status, model flow through the host's `createPoller`). `navUi.js` draws it and follows the registry.
- **Anchors.** The rail has one slot after each of `home`, `library`, `queue`, `playlists`, `recordings`, `bin`, and one just before Settings. `after: "settings"` and any unknown name both mean that last slot (an entry after Settings would sit below the pinned Settings link).
- **The registry entry carries its `host`,** so the nav slot can poll and run actions with the host the plugin was given.
- **`nav.<id>.action(actionId, lineKey, host)`:** the console passes the same `host` as a third argument, as 3.1 says. A rejected action is worded by the console as `host.failure("<label with a lower case start>", e)` and shown with `host.toast`.
- **Limits not given before:** `summary` is cut to 300 characters; `empty` to 60; a `key` longer than 60 characters counts as no key; an action `icon` that is missing is "" (drawn with the default `info` icon, like an unknown one); a status that is not an object is an idle status with no lines; a line without `text` is dropped (before the 8-line cap is applied).
- **Failures.** The last status stays while it fails. At the third failure in a row the entry shows its last lines muted and without actions, then a "No answer" line, with `attention` (announced as "needs attention"). It never gives up: it asks every 60 s while failing, and the first answer restores the entry and its interval. A `status()` has max(10 s, the interval) to answer and counts as a failure after that; an `action()` has 30 s, then the failure toast says "it took too long" and the line is free again.
- **Polling.** Every live entry starts polling when it is created (one status at once, then at the interval) and stops when it is dropped or its extension ends; a hidden page pauses it (the host's poller). It does not depend on the width or the page, so the Home dot is current everywhere. A `poll_s` hint that differs from the running interval replaces the poller (the old one is stopped, the next ask comes one new interval later).
- **The live region** stays silent on an entry's first status unless it needs attention, and sets its text 50 ms after clearing it.
- **Touch size.** Under 1024 px the rows and line buttons are 2.75 rem high.
- **Redrawing.** Each entry is drawn again only when what it shows changed, and replaced in place. A busy line button is `aria-disabled`, not `disabled`, so it keeps the focus; when the focused button is gone the focus moves to the entry's link.
- **Settings slot.** Entries after "Settings" slot (unknown anchors) sit just above the Settings link, which stays pinned to the bottom.
- **Icons.** The sprite gained `eject`.
