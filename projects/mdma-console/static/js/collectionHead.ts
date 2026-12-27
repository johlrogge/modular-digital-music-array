// A collection page's head on utsikt (#262 S5.4, ADR-073): the back link, and the header of an album, an
// artist or a playlist (its art, title, "N songs from X", the queue buttons, the bin move, and a playlist's
// Edit, Bandcamp badge, Sync, options and Delete). It is a root of its own, a sibling above the page's
// narrowing bar, not drawn in the list's root: it sits above the bar, not right above the windowed list,
// and utsikt re-measures the list's window after a sibling root draws (v0.27, #57). What it shows of the
// rows comes from the pane (rowPane.ts), dispatched as `shown` with each answer of the bar and each change
// of the items; never read from a closure. A press acts on the rows shown when it is pressed.
//
// The page's own side (a playlist's load state, its Bandcamp link and the sync's progress) is dispatched as
// `side`; the playlist's effects that open a menu, ask a text or call the node are the page's (`run`, playlist.js).
import type { Step } from "./ui/app.js";
import { type View, viewsOf } from "./ui/view.js";
import type { HostElement } from "./ui/reconcile.js";
import { mountRoot, type Part, type Root, type RootWorld } from "./pageRoots.js";
import { artistHref, playlistHref, plural } from "./core.js";
import { moveSetToBin } from "./lists.js";
import { backLink, glyph, iconButton, linkButton, type NoteLink, queueButtonViews, queueRun, type QueueWhich, sleeveOf } from "./listViews.js";
import type { ApiTrack } from "../../types/api.d.ts";

/** A row of a collection: a catalogue track, or a playlist's line, which may be unresolved (no hash). */
export type Line = Partial<ApiTrack> & { readonly kind?: string };

/** What the pane shows (rowPane.ts Told): every row, those shown in the order drawn, and whether they are a subset. */
export interface Shown {
  readonly all: readonly Line[];
  readonly rows: readonly Line[];
  readonly narrowed: boolean;
  /** The console's catalogue is loaded (a playlist's rows need it), as the page read it with this answer. */
  readonly catalogue: boolean;
}

/** A Bandcamp playlist's link as the source has it: its address, and the items not in the library yet. */
export interface BandcampLink {
  readonly source: string;
  readonly pending: readonly { readonly artist: string; readonly title: string }[];
}

/**
 * A playlist page's side: its load state (and the version a Delete names), its Bandcamp link (null: not
 * linked; undefined: not known, so neither Sync nor Link), and the sync's progress text while one runs.
 */
export interface PlaylistSide {
  readonly status: "loading" | "ready" | "notfound" | "failed";
  readonly version?: number;
  readonly link: BandcampLink | null | undefined;
  readonly busy: string | null;
}

export interface HeadState {
  /** What the pane last showed; null before its first answer. */
  readonly shown: Shown | null;
  /** A playlist's side; null for an album or an artist. */
  readonly side: PlaylistSide | null;
  /** The queue buttons whose request is out. */
  readonly busy: readonly QueueWhich[];
  /** The bin move runs: one at a time, a second press does nothing. */
  readonly moving: boolean;
  /** A Delete asked the node, and the page has not moved on. */
  readonly deleting: boolean;
  /** The Bandcamp badge discloses the pending items. */
  readonly pendingOpen: boolean;
  /** The field "Link to Bandcamp…" asks in is open (core.js askText says so). */
  readonly asking: boolean;
  /** The covers that failed to load. */
  readonly broken: readonly string[];
}

/** What a playlist's buttons ask of the page: a sync, the Bandcamp options menu, the link menu, a Delete. */
export type PageEffect =
  | { readonly type: "sync" }
  | { readonly type: "link-options" }
  | { readonly type: "link-to" }
  | { readonly type: "delete"; readonly version: number | undefined };

export type HeadAction =
  | ({ readonly type: "shown" } & Shown)
  | { readonly type: "side"; readonly side: PlaylistSide }
  | { readonly type: "queue"; readonly which: QueueWhich }
  | { readonly type: "queue-done"; readonly which: QueueWhich }
  | { readonly type: "bin-move" }
  | { readonly type: "bin-done" }
  | { readonly type: "cover-failed"; readonly src: string }
  | { readonly type: "pending" }
  | { readonly type: "asking"; readonly open: boolean }
  | { readonly type: "sync" }
  | { readonly type: "link-options" }
  | { readonly type: "link-to" }
  | { readonly type: "delete" }
  | { readonly type: "delete-done"; readonly binned: boolean };

export type HeadEffect =
  | PageEffect
  | { readonly type: "queue"; readonly which: QueueWhich; readonly rows: readonly Line[]; readonly narrowed: boolean }
  | { readonly type: "bin-move"; readonly tracks: readonly Line[] };

/** What a page says of its head: the words, the art, the facts, what its buttons act on, and its own buttons. */
export interface HeadSpec {
  readonly back: NoteLink;
  /** The kicker: "Album", "Artist", "Playlist". */
  readonly label: string;
  readonly name: string;
  /** An artist's sleeve is round. */
  readonly round?: boolean;
  /** The covers of the sleeve, from every row (one: alone; MOSAIC or more: a mosaic; none, or null: the placeholder). */
  readonly covers: (all: readonly Line[]) => readonly (string | null)[];
  /** What goes before the facts: an album's artist, a playlist's Bandcamp badge; null for none. */
  readonly byline?: (all: readonly Line[], s: HeadState) => View<HeadAction> | string | null;
  readonly stats: (all: readonly Line[]) => string;
  /** The set the queue buttons give (core.js setOf, ofPlaylist), from the rows shown at the press. */
  readonly queueSet: (rows: readonly Line[], narrowed: boolean) => unknown;
  /** Adds "Move N songs to bin" for the rows shown: a playlist's lines are not the tracks' to bin. */
  readonly binnable: boolean;
  /** The header shows for a collection with no rows (a playlist's buttons are still needed). */
  readonly whenEmpty?: (s: HeadState) => boolean;
  /** The page's buttons, ending the row. */
  readonly actions?: (s: HeadState) => View<HeadAction>[];
  /** Runs the page's effects; `act` gives an action back, `host` is the head's, to find a button a menu opens at. */
  readonly run?: (effect: PageEffect, act: (a: HeadAction) => void, host: HostElement) => void;
}

const stay = (s: HeadState): Step<HeadState, HeadEffect> => ({ state: s, effects: [] });
const to = (state: HeadState, ...effects: HeadEffect[]): Step<HeadState, HeadEffect> => ({ state, effects });

export const headInitial = (shown: Shown | null, side: PlaylistSide | null): HeadState => ({
  shown,
  side,
  busy: [],
  moving: false,
  deleting: false,
  pendingOpen: false,
  asking: false,
  broken: [],
});

export function headUpdate(s: HeadState, a: HeadAction): Step<HeadState, HeadEffect> {
  switch (a.type) {
    case "shown":
      return stay({ ...s, shown: { all: a.all, rows: a.rows, narrowed: a.narrowed, catalogue: a.catalogue } });
    case "side":
      return stay({ ...s, side: a.side });
    case "queue": {
      // A press while its request is out does nothing: a queue request is not idempotent.
      if (!s.shown || !s.shown.rows.length || s.busy.includes(a.which)) return stay(s);
      return to({ ...s, busy: [...s.busy, a.which] }, { type: "queue", which: a.which, rows: s.shown.rows, narrowed: s.shown.narrowed });
    }
    case "queue-done":
      return stay({ ...s, busy: s.busy.filter((w) => w !== a.which) });
    case "bin-move":
      // The moves go one track at a time: a second press would start them again.
      if (s.moving || !s.shown || !s.shown.rows.length) return stay(s);
      return to({ ...s, moving: true }, { type: "bin-move", tracks: s.shown.rows });
    case "bin-done":
      return stay({ ...s, moving: false });
    case "cover-failed":
      return s.broken.includes(a.src) ? stay(s) : stay({ ...s, broken: [...s.broken, a.src] });
    case "pending":
      return stay({ ...s, pendingOpen: !s.pendingOpen });
    case "asking":
      return a.open === s.asking ? stay(s) : stay({ ...s, asking: a.open });
    case "sync":
      // While a sync runs the button says so, keeps the focus, and does nothing.
      return s.side && s.side.link && !s.side.busy ? to(s, { type: "sync" }) : stay(s);
    case "link-options":
    case "link-to":
      return to(s, { type: a.type });
    case "delete":
      if (s.deleting || !s.side || s.side.status !== "ready") return stay(s);
      return to({ ...s, deleting: true }, { type: "delete", version: s.side.version });
    case "delete-done":
      // Binned, the page moves on to the playlists: the button stays held until then.
      return a.binned ? stay(s) : stay({ ...s, deleting: false });
  }
}

const v = viewsOf<HeadAction>();

/** The subject of the toasts: the collection, or "N songs from" it while narrowed. */
const subjectOf = (spec: HeadSpec, rows: readonly Line[], narrowed: boolean): string =>
  narrowed ? plural(rows.length, "song") + " from " + spec.name : spec.name;

/** The header for `s`, or null before the pane's first answer and for a collection with no rows that shows none. */
function header(spec: HeadSpec, s: HeadState): View<HeadAction> | null {
  const shown = s.shown;
  if (!shown || !(shown.all.length || (spec.whenEmpty && spec.whenEmpty(s)))) return null;
  const { all, rows, narrowed } = shown;
  const byline = spec.byline ? spec.byline(all, s) : null;
  const srcs = spec.covers(all).filter((src): src is string => !!src);
  const buttons = [
    ...(rows.length ? queueButtonViews<HeadAction>(s.busy, (which) => ({ type: "queue", which }), narrowed ? " · " + rows.length : "") : []),
    ...(spec.actions ? spec.actions(s) : []),
    spec.binnable && rows.length
      ? iconButton<HeadAction>("bin", "Move " + plural(rows.length, "song") + " to bin", "", { type: "bin-move" }, { held: s.moving, key: "bin-move" })
      : null,
  ];
  return v(
    "div",
    { key: "coll", class: "coll" },
    sleeveOf<HeadAction>(spec.name, { srcs, broken: s.broken, failed: (src) => ({ type: "cover-failed", src }) }, { round: !!spec.round }),
    v(
      "div",
      {},
      v("span", { class: "kicker" }, spec.label),
      v("h1", {}, spec.name),
      v("div", { class: "sub" }, byline, byline ? " · " : null, spec.stats(all)),
      v("div", { class: "btn-row" }, ...buttons),
    ),
  );
}

/** The head: the back link, then the header. */
export const headView = (spec: HeadSpec) => (s: HeadState): View<HeadAction>[] => [
  v("div", { class: "coll-bar" }, backLink<HeadAction>(spec.back)),
  header(spec, s),
].filter((x): x is View<HeadAction> => x !== null);

/** Runs the head's effects: the queue and the bin move here, the page's by its `run`. */
function runHead(spec: HeadSpec, host: HostElement) {
  return (effect: HeadEffect, act: (a: HeadAction) => void): void => {
    switch (effect.type) {
      case "queue": {
        const which = effect.which;
        void queueRun(which, spec.queueSet(effect.rows, effect.narrowed), subjectOf(spec, effect.rows, effect.narrowed))
          .finally(() => act({ type: "queue-done", which }));
        return;
      }
      case "bin-move":
        void moveSetToBin(effect.tracks).finally(() => act({ type: "bin-done" }));
        return;
      default:
        if (!spec.run) throw new Error("the head of " + spec.name + " has no page to run " + effect.type);
        spec.run(effect, act, host);
    }
  };
}

/** The head of `spec` as a page part, starting from what the pane showed so far and the page's side; `mounted` gets its root. */
export function headPart(spec: HeadSpec, world: RootWorld, start: () => { shown: Shown | null; side: PlaylistSide | null }, mounted: (root: Root<HeadAction>) => void): Part {
  return (host) => {
    const at = start();
    const root = mountRoot<HeadState, HeadAction, HeadEffect>(
      host,
      { init: { state: headInitial(at.shown, at.side), effects: [] }, update: headUpdate, view: headView(spec) },
      world,
      runHead(spec, host),
    );
    mounted(root);
    return root.stop;
  };
}

/* ------------------------------------------------------------ the pages' parts of it */

/** An album's byline: its artist, a link; "Various artists" for more than one; null for none. */
export function albumByline(all: readonly Line[]): View<HeadAction> | string | null {
  const artists = [...new Set(all.map((t) => t.artist).filter((a): a is string => !!a))];
  if (artists.length > 1) return "Various artists";
  return artists.length ? v("a", { href: artistHref(artists[0]!) }, artists[0]!) : null;
}

// Attributes utsikt's views don't type, written as any other, each cast in one place (possible utsikt asks).
/** The sync's words are a live region: a screen reader hears the progress. */
const LIVE = { "aria-live": "polite" } as Record<never, never>;
/** The badge's button names the list it discloses. */
const CONTROLS = { "aria-controls": "bc-pending" } as Record<never, never>;

/**
 * A linked playlist's "Bandcamp" badge. With items not in the library yet it is a button that discloses
 * them under it: a tooltip would not reach keyboard or touch. null when not linked.
 */
export function bandcampBadge(s: HeadState): View<HeadAction> | null {
  const link = s.side?.link;
  if (!link) return null;
  const n = link.pending.length;
  const label = ["Bandcamp", n ? " · " + n + " pending" : null];
  const title = "Linked to " + link.source;
  if (!n) return v("span", { class: "bc-badge", title }, glyph<HeadAction>("cloud", "i sm"), ...label);
  return v(
    "span",
    { class: "bc-wrap" },
    v(
      "button",
      { type: "button", class: "bc-badge", "aria-expanded": s.pendingOpen ? "true" : "false", ...CONTROLS, title, on: { click: { type: "pending" } } },
      glyph<HeadAction>("cloud", "i sm"),
      ...label,
    ),
    s.pendingOpen
      ? v("ul", { class: "bc-pending", id: "bc-pending", "aria-label": "Not in your library yet" }, link.pending.map((p) => v("li", {}, p.artist + " – " + p.title)))
      : null,
  );
}

/**
 * A playlist's buttons once it is loaded: Edit (the workbench), the Bandcamp ones (a linked playlist's Sync,
 * which shows the sync's progress, and its options menu; an unlinked one's "Link to Bandcamp…"; none
 * while that is not known), and Delete. A button a menu opens at says so with `data-act`.
 */
export const playlistActions = (name: string) => (s: HeadState): View<HeadAction>[] => {
  const side = s.side;
  if (!side || side.status !== "ready") return [];
  const busy = side.busy;
  const bandcamp = side.link
    ? [
      v(
        "button",
        { key: "sync", type: "button", class: "btn sync-btn", ...(busy ? { "aria-disabled": "true" as const } : {}), on: { click: { type: "sync" } } },
        glyph<HeadAction>("refresh", "i sm"),
        v("span", { class: "sync-label", ...LIVE }, busy || "Sync"),
      ),
      // Unlinking asks for no confirmation: linking again is a first sync, which only adds what is missing.
      v(
        "button",
        { key: "link-options", type: "button", class: "btn", "aria-label": "Bandcamp options", "aria-haspopup": "menu", "data-act": "link-options", on: { click: { type: "link-options" } } },
        glyph<HeadAction>("more", "i sm"),
      ),
    ]
    : side.link === null
    ? [
      // Whether its field is open is told by core.js askText (`asking`), so a redraw draws what is true.
      v(
        "button",
        {
          key: "link-to",
          type: "button",
          class: "btn",
          "aria-haspopup": "menu",
          "aria-expanded": s.asking ? "true" : "false",
          "data-act": "link-to",
          on: { click: { type: "link-to" } },
        },
        glyph<HeadAction>("cloud", "i sm"),
        "Link to Bandcamp…",
      ),
    ]
    : [];
  return [
    linkButton<HeadAction>(playlistHref(name, "edit"), "wrench", "Edit", { cls: "" }),
    ...bandcamp,
    iconButton<HeadAction>("trash", "Delete", "danger", { type: "delete" }, { held: s.deleting, key: "delete" }),
  ];
};
