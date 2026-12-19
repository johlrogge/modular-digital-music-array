// The host a console extension is given (ADR-049 section 6), and the shapes it works with. Types only:
// this file is not served and not embedded. A plugin refers to it with JSDoc typedef comments; the
// console builds the host in static/js/host.js. Change both together.

/** What kind of "no" a refusal is (source_protocol::RefusalKind); a kind this console does not know reads as `unknown`. */
export type RefusalKind =
  | "invalid"
  | "not_found"
  | "conflict"
  | "busy"
  | "unavailable"
  | "forbidden"
  | "too_large"
  | "no_space"
  | "unauthenticated"
  | "rate_limited"
  | "failed"
  | "unknown";

/** A source request that was not carried out; `host.request` rejects with it. */
export interface HostRequestError extends Error {
  name: "HostRequestError";
  /** HTTP status; 0 when the console could not be reached. */
  status: number;
  /** The refusal's kind, or "unreachable" for status 0. */
  kind: RefusalKind | "unreachable";
  /** The body's detail object: the plugin's own protocol error as it serializes. `{}` when there is nothing. */
  detail: Record<string, any>;
  /** Seconds to wait before asking again, or null. */
  retryAfter: number | null;
}

/**
 * The activity of an entry or a line. Anything else counts as "idle". `waiting` is normal flow that
 * waits for the person (an "i" indicator); `attention` is something wrong (a "!"). An entry's overall
 * activity is the plugin's to derive; the convention is attention > waiting > busy > ok > idle.
 */
export type Activity = "idle" | "ok" | "busy" | "waiting" | "attention";

/** One line of a nav entry (what `nav.<id>.status()` resolves to, `lines`). */
export interface NavLine {
  key?: string;
  text: string;
  detail?: string;
  activity?: Activity;
  /** 0..1 */
  progress?: number;
  action?: { id: string; icon: string; label: string };
}

/** What `nav.<id>.status()` resolves to. The console checks it and draws it; it never interprets the text. */
export interface NavStatus {
  activity: Activity;
  /** 0..1; without it a busy entry shows an indeterminate indicator. */
  progress?: number;
  /** At most 8 are kept. */
  lines?: NavLine[];
  /** Shown as one muted line when `lines` is empty. */
  empty?: string;
  /** The accessible description; replaces the generated one. */
  summary?: string;
  /** A hint for the next poll in seconds, clamped to 2..60. */
  poll_s?: number;
}

export interface Lifetime {
  readonly gone: boolean;
  onEnd(fn: () => void): unknown;
  end(): void;
}

export interface Poller {
  start(): void;
  poke(opts?: { failFast?: boolean }): void;
  stop(): void;
}

export interface JobFollow {
  stop(): void;
  running(): boolean;
}

/** The frozen, versioned host. `init(host)` of every extension module gets one. */
export interface Host {
  readonly api: 1;
  /** The extension's package name, "mdma-usb". */
  readonly pkg: string;
  /** Send a source request (a `SourceRequest` as JSON); resolves with the success payload, rejects with a `HostRequestError`. `waitMs`: how long the console may wait for the source. */
  request(sourceRequest: unknown, opts?: { waitMs?: number }): Promise<any>;
  /** DOM helpers of core.js: `h(tag, attrs, kids)`, `fill(el, ...kids)`, `icon(name, cls)`. Plugin text goes in as text, never HTML. */
  h(tag: string, attrs?: Record<string, any> | null, kids?: any): HTMLElement; // an `html` attribute is dropped
  fill<E extends Element>(el: E, ...kids: any[]): E;
  icon(id: string, cls?: string): SVGElement;
  toast(text: string): void;
  /** Ask before something; resolves true on the confirm button, false on Cancel or Esc. `destructive` defaults to false (the button then has no warning colour). */
  confirm(opts: { title: string; body: string; confirmLabel: string; destructive?: boolean }): Promise<boolean>;
  /** "Couldn't <what>: <why>", in the console's wording; a HostRequestError says what the node said. */
  failure(what: string, error: unknown): string;
  /** poll.js; whatever these make is stopped when the extension is dropped. */
  lifetime(): Lifetime;
  createPoller(opts: {
    fetch: () => Promise<any>;
    onResult: (value: any) => unknown;
    onError?: (e: any) => void;
    onGiveUp?: (e: any) => void;
    intervalMs: number;
    maxFails?: number;
    pauseWhenHidden?: boolean;
  }): Poller;
  followJob(opts: Record<string, any>): JobFollow;
  formatBytes(n: number): string;
  formatDuration(seconds: number): string;
  /** Go to a hash route, "#/ext/mdma-usb/drives". */
  navigate(hash: string): void;
  /**
   * Ask the console to poll this extension's nav entries now, instead of at their interval. Call it
   * after an action that changes what the entry shows. Coalesced by the entries' pollers; does nothing
   * once the extension is over. (Added within host_api 1.)
   */
  refreshNav(): void;
}

/** What a view of a `page` contribution is given. */
export interface PageContext {
  /** The query of the address, `{ key: value | true }`. */
  params: Record<string, string | true>;
  /** What follows `#/ext/<pkg>/<id>/` as it was typed in the address, NOT decoded (the plugin decodes it, so "a%2Fb" stays one part); "" when nothing. */
  rest: string;
  life: Lifetime;
}

/**
 * The class names a panel may use (app.css); an extension ships no CSS in host v1, so the console
 * knows these names and no plugin's:
 * - `ext-panel`: the panel's slot itself (the console sets it): a column; it is hidden while it is empty;
 * - `panel-fields`: a wrapping row of `label.field` selects or inputs;
 * - `panel-big`: with `btn`, a large touch button (record, stop);
 * - `panel-clock`: a large mono readout; a `.live` span inside it is the red "recording" mark;
 * - `level-meter`: a row of a short label and a `.meter` bar (`<i style="width:N%">`); `.meter.hot` turns it red;
 * - `pre-line`: text whose line breaks are kept (and leading blanks dropped);
 * - `warn` on a text element: the warning colour.
 */
export type PanelClasses = "ext-panel" | "panel-fields" | "panel-big" | "panel-clock" | "level-meter" | "pre-line" | "warn";

/** What a `panel` at `recordings.top` is given as `ctx`: the page's documented events, and the panel's own life. */
export interface RecordingsPanelContext {
  /**
   * Tell the page a recording session has ended, so it shows the recording as "Saving…" until it is
   * in its list. `session` is the id of the session that ended, when the source's answer names it:
   * the page then reloads its list once that session is no longer pending, even if it was never seen.
   */
  recordingEnded(session?: string): void;
  /** Ended when the panel is taken off the page (the page was left, or the extension changed). */
  life: Lifetime;
}

/** What `init(host)` returns: parts keyed by contribution id. */
export interface ExtensionParts {
  pages?: Record<string, (root: HTMLElement, ctx: PageContext) => void | (() => void)>;
  nav?: Record<string, { status: () => Promise<NavStatus>; action?: (actionId: string, lineKey: string, host: Host) => Promise<void> }>;
  /** Keyed by the panel contribution's id. `el` is the panel's own empty slot. */
  panels?: Record<string, (el: HTMLElement, ctx: RecordingsPanelContext) => void | (() => void) | Promise<void | (() => void)>>;
}

/** One entry of GET /api/extensions. */
export interface ExtensionInfo {
  pkg: string;
  tag: string;
  module: string;
  state: "live" | "not_running" | "broken";
  contributes: Contribution[];
  missing: string[];
  problem?: string;
}

export type Contribution =
  | { slot: "nav"; id: string; after: string; icon: string; title: string; poll_s?: number }
  | { slot: "page"; id: string; title: string }
  | { slot: "settings"; section: "playback" | "library" | "system"; id: string; icon: string; title: string; sub?: string }
  | { slot: "panel"; mount: string; id: string };
