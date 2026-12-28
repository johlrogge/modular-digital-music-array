// The pages' building blocks as utsikt views: the same markup as lists.js's builders, which make DOM
// nodes: notes, heads, buttons, sleeves, and the collection cards and tiles. One place for each, for every
// page on utsikt (ADR-068, ADR-073).
import type { Step } from "./ui/app.js";
import { type Tagged, type View, viewsOf } from "./ui/view.js";
import { paddedCount, plural, songCounts } from "./format.js";
import { artBg } from "./art.js";
import { albumCovers, cardTracks, coverOf, initials, MOSAIC, playlistTracksIn } from "./logic.js";
import { actions, albumHref, artistHref, catalogue, playlistHref, setOf, store } from "./core.js";
import type { ApiPlaylist, ApiTrack } from "../../types/api.d.ts";

/** `disabled` as utsikt takes it, a word: "disabled" when `off`, else "enabled". */
export function disabledWhen(off: boolean): "disabled" | "enabled" {
  return off ? "disabled" : "enabled";
}

/**
 * What a list shows in place of rows when the search failed, `reason` saying why (errors.js reason): its
 * title and text. The reason is the whole text: errors.js alone says when to try again (a node that can't
 * now, or hit a problem), as every failure note in the console does.
 */
export const searchFailedWords = (reason: string): readonly [string, string] => ["Search unavailable", reason];
/** What a list shows in place of rows when the filters leave nothing: its title and text. */
export const FILTERS_EMPTY_NOTE: readonly [string, string] = ["Nothing matches these filters", "Try a wider tempo range or turn on keys that mix well."];

/** A link after a note's text (lists.js emptyNote's): where to go instead. */
export interface NoteLink {
  readonly href: string;
  readonly text: string;
}

/** A note in place of rows, with a `link` after its text when there is one. */
export function note<A extends Tagged>(title: string, text: string, link?: NoteLink): View<A> {
  const v = viewsOf<A>();
  return v("div", { class: "empty" }, v("b", {}, title), text, link ? v("a", { class: "link", href: link.href }, link.text) : null);
}

/** A note in place of rows while they load, or while something else is under way. */
export function loadingNote<A extends Tagged>(text = "Loading…"): View<A> {
  return viewsOf<A>()("div", { class: "empty" }, text);
}

/** What a failed load shows: the note, and a "Try again" that gives `retry`; `held` while an action runs. */
export function failedNote<A extends Tagged>(title: string, why: string, retry: A, held = false): View<A>[] {
  const v = viewsOf<A>();
  return [
    note(title, why),
    v("button", { type: "button", class: "link", disabled: disabledWhen(held), on: { click: retry } }, "Try again"),
  ];
}

/**
 * A section's head, with its `count` as a kicker ("07") when there is one, and a `link` at the far end
 * ("Show all") when there is one; `spaced` sets space above it (a section below others).
 */
export function sectionHead<A extends Tagged>(
  title: string,
  count: number | null = null,
  { spaced = false, link }: { spaced?: boolean; link?: NoteLink } = {},
): View<A> {
  const v = viewsOf<A>();
  const kicker = count === null ? [] : [" ", v("span", { class: "kicker" }, paddedCount(count))];
  return v(
    "div",
    { class: "section-head" + (spaced ? " spaced" : "") },
    v("h2", {}, title, ...kicker),
    link ? v("a", { class: "link", href: link.href }, link.text) : null,
  );
}

/**
 * A button that gives `pressed`, to copy `text` (copying.ts runs the copy). Its label is the button's
 * words; the screen reader hears the text it copies too.
 */
export function copyButton<A extends Tagged>(text: string, pressed: A, label = "Copy"): View<A> {
  const v = viewsOf<A>();
  return v("button", { class: "btn", type: "button", "aria-label": label + ": " + text, on: { click: pressed } }, label);
}

/** An svg symbol from the page's sprite (`#i-<id>`): core.js's `icon`, which builds a DOM node, as a view. */
export function glyph<A extends Tagged>(id: string, cls: string): View<A> {
  const v = viewsOf<A>();
  return v("svg", { class: cls }, v("use", { href: "#i-" + id }));
}

/** A list that a screen reader names `label`, of rows from `listRow`. */
export function labelledList<A extends Tagged>(label: string, rows: View<A>[]): View<A> {
  return viewsOf<A>()("div", { class: "list", role: "list", "aria-label": label }, rows);
}

/** A row of a `labelledList`, of `cells`; a unique `key` keeps it, and the focus in it, when rows change. */
export function listRow<A extends Tagged>(cells: (View<A> | null)[], key?: string): View<A> {
  return viewsOf<A>()("div", { key, role: "listitem" }, ...cells);
}

/**
 * A button with an icon before its label: lists.js's `btn`. `cls` is added to "btn"; `aria` labels it for a screen reader;
 * `expanded` says whether the field it opens is open; `focus` gives it the focus when a draw creates it (a new `key` does);
 * `describedby` is the id of what says more about it.
 */
export function iconButton<A extends Tagged>(
  icon: string,
  label: string,
  cls: string,
  click: A,
  { held = false, aria, expanded, key, focus = false, describedby }: {
    held?: boolean;
    aria?: string;
    expanded?: boolean;
    key?: string;
    focus?: boolean;
    describedby?: string;
  } = {},
): View<A> {
  const v = viewsOf<A>();
  return v(
    "button",
    {
      key,
      type: "button",
      class: cls ? "btn " + cls : "btn",
      ...(aria ? { "aria-label": aria } : {}),
      ...(describedby ? { "aria-describedby": describedby } : {}),
      ...(expanded === undefined ? {} : { "aria-expanded": expanded ? "true" as const : "false" as const }),
      ...(focus ? { focus: "on-create" as const } : {}),
      disabled: disabledWhen(held),
      on: { click },
    },
    glyph<A>(icon, "i sm"),
    label,
  );
}

/** A row's title, and a smaller line below it when there is one; `keepSmall` keeps that line on a phone. */
export function titleCell<A extends Tagged>(title: string, sub: View<A> | null, { keepSmall = false } = {}): View<A> {
  const v = viewsOf<A>();
  return v("span", { class: "ttl" + (keepSmall ? " keep-small" : "") }, title, sub ? v("small", {}, sub) : null);
}

/**
 * art.js's sleeve as a view, with one cover or none: `sleeveOf`. A cover that fails to load gives
 * `failed`, and the placeholder shows once the state drops it. `data` are its data-* attributes (a row's `data-col`).
 */
export function sleeve<A extends Tagged>(
  name: string,
  cover: { readonly src: string; readonly failed: A } | null,
  data: { readonly [name: `data-${string}`]: string } = {},
): View<A> {
  return sleeveOf(name, cover ? { srcs: [cover.src], broken: [], failed: () => cover.failed } : null, { data });
}

/** A sleeve's covers: their URLs, those that failed to load (drawn as none), and what a failure gives. */
export interface Covers<A> {
  readonly srcs: readonly string[];
  readonly broken: readonly string[];
  readonly failed: (src: string) => A;
}

/**
 * The sleeve as a view (art.js's DOM `art` was its twin until #262 S5.6): the placeholder for `name` (its colours as `--art-bg`, which the CSS paints),
 * with the real covers on top. MOSAIC covers or more make a 2x2 mosaic, else the first shows alone. A
 * broken cover is left out; a mosaic cell keeps its place (q1..q4) when another is. `round` for an artist.
 */
export function sleeveOf<A extends Tagged>(
  name: string,
  covers: Covers<A> | null,
  { round = false, data = {} }: { round?: boolean; data?: { readonly [name: `data-${string}`]: string } } = {},
): View<A> {
  const v = viewsOf<A>();
  const srcs = covers?.srcs ?? [];
  const mosaic = srcs.length >= MOSAIC;
  const shown = mosaic ? srcs.slice(0, MOSAIC) : srcs.slice(0, 1);
  return v(
    "div",
    { ...data, class: "art" + (round ? " round" : "") + (mosaic ? " mosaic" : ""), "aria-hidden": "true", style: { "--art-bg": artBg(name) } },
    initials(name),
    ...shown.map((src, i) =>
      !covers || covers.broken.includes(src) ? null : v("img", {
        key: src,
        ...(mosaic ? { class: "q" + (i + 1) } : {}),
        src,
        alt: "",
        loading: "lazy",
        on: { error: covers.failed(src) },
      })
    ),
  );
}

/** The Settings gear a page's head shows on a phone. */
function settingsGear<A extends Tagged>(): View<A> {
  return viewsOf<A>()("a", { class: "icon-btn status-dot mobile-only", href: "#/settings", "aria-label": "Settings" }, glyph<A>("gear", "i"));
}

/**
 * A page's heading row, lists.js's `topbar`: the title, a line under it when there is one, the `links` at
 * its far end when there are some (the library's), and the Settings gear on phones. Its h1 is out of the
 * focus order (utsikt's h1 takes no tabindex); with `focusable`, the box around the title can be focused by
 * script (`data-heading`), for a page that gives the focus to its heading when what had it went (the Bin).
 */
export function topbar<A extends Tagged>(title: string, sub: string, links: readonly View<A>[] = [], { focusable = false } = {}): View<A> {
  const v = viewsOf<A>();
  const head = v("div", focusable ? { tabindex: "-1", "data-heading": "" } : {}, v("h1", {}, title), sub ? v("div", { class: "sub" }, sub) : null);
  return v("div", { class: "topbar" }, head, links.length ? v("div", { class: "top-end" }, ...links, settingsGear<A>()) : settingsGear<A>());
}

/**
 * A link that looks like a button, with an icon before its label: lists.js's `linkBtn` was its DOM twin.
 * `cls` is added to "btn"; `short` puts the label in a `.tl`, which a narrow phone's topbar hides, and
 * names the link by it.
 */
export function linkButton<A extends Tagged>(href: string, icon: string, label: string, { cls = "ghost", short = false } = {}): View<A> {
  const v = viewsOf<A>();
  return v(
    "a",
    { class: cls ? "btn " + cls : "btn", href, ...(short ? { "aria-label": label } : {}) },
    glyph<A>(icon, "i sm"),
    short ? v("span", { class: "tl" }, label) : label,
  );
}

/** The way back from a page, an arrow before its words: lists.js's DOM `backLink` (the workbench's, until S5.9). */
export function backLink<A extends Tagged>(link: NoteLink): View<A> {
  return viewsOf<A>()("a", { class: "back", href: link.href }, glyph<A>("left", "i sm"), link.text);
}

/* ------------------------------------------------------------ buttons on a set of tracks */

/** What a set of tracks can be given to: Play now, Queue next, Queue last, Replace queue (core.js actions). */
export type QueueWhich = "now" | "next" | "last" | "replace";

/** The queue buttons, in order: what each does, its class, its icon and its label. lists.js's DOM buttons read it too. */
export const QUEUE_BUTTONS: readonly (readonly [QueueWhich, string, string, string])[] = [
  ["now", "btn primary", "play", "Play now"],
  ["next", "btn", "next-up", "Queue next"],
  ["last", "btn", "plus", "Queue last"],
  ["replace", "btn", "queue", "Replace queue"],
];

/** Gives the set `set` (core.js setOf, ofPlaylist) to `which`, named `subject` in the toast: core.js's queue actions. */
export function queueRun(which: QueueWhich, set: unknown, subject: string): Promise<unknown> {
  switch (which) {
    case "now":
      return actions.playNow(set, subject);
    case "next":
      return actions.queueNext(set, subject);
    case "last":
      return actions.queueLast(set, subject);
    case "replace":
      return actions.replaceQueue(set, subject);
  }
}

/**
 * The one set of buttons that act on a set of tracks: Play now (primary, always offered: a deliberate click
 * plays), Queue next, Queue last and Replace queue, `suffix` after each label (" · 5" for a narrowed set).
 * A press gives `press(which)`. One whose request is out (`busy`) is aria-busy and aria-disabled, never
 * `disabled`: that would drop the keyboard focus. As buttons, for a row that holds others too (a collection's header).
 */
export function queueButtonViews<A extends Tagged>(busy: readonly QueueWhich[], press: (which: QueueWhich) => A, suffix = ""): View<A>[] {
  const v = viewsOf<A>();
  return QUEUE_BUTTONS.map(([which, cls, icon, label]) =>
    v("button", {
      key: which,
      type: "button",
      class: cls,
      ...(busy.includes(which) ? { "aria-busy": "true" as const, "aria-disabled": "true" as const } : {}),
      on: { click: press(which) },
    }, glyph<A>(icon, icon === "play" ? "i fill sm" : "i sm"), label + suffix)
  );
}

/** queueButtonViews in a row of their own. */
export function queueButtons<A extends Tagged>(busy: readonly QueueWhich[], press: (which: QueueWhich) => A): View<A> {
  return viewsOf<A>()("div", { class: "btn-row" }, queueButtonViews(busy, press));
}

/** The bulk bar's two menus: Set energy and Add to playlist. */
export type BulkMenu = "energy" | "playlist";

/** What the bulk bar's buttons give: a queue button's press, and a menu to open. */
export interface BulkActs<A> {
  readonly queue: (which: QueueWhich) => A;
  readonly menu: (menu: BulkMenu) => A;
}

/**
 * The bar over a narrowed list: how many tracks match, the queue buttons, Set energy and Add to playlist,
 * all acting on exactly the `n` tracks shown. A menu opens at its button, found by its `data-menu`.
 */
export function bulkBar<A extends Tagged>(n: number, busy: readonly QueueWhich[], acts: BulkActs<A>): View<A> {
  const v = viewsOf<A>();
  const menu = (id: BulkMenu, icon: string, label: string) =>
    v("button", { key: id, type: "button", class: "btn", "aria-haspopup": "menu", "data-menu": id, on: { click: acts.menu(id) } }, glyph<A>(icon, "i sm"), label);
  return v(
    "div",
    { class: "bulk" },
    v("span", { class: "kicker" }, plural(n, "track") + " match"),
    queueButtons(busy, acts.queue),
    menu("energy", "sliders", "Set energy ›"),
    menu("playlist", "plus", "Add to playlist ›"),
  );
}

/* ------------------------------------------------------------ cards and tiles */

/** What a card stands for: its play button's action carries it, and the effect reads the tracks when it plays (logic.js cardTracks). */
export interface CardRef {
  readonly kind: "album" | "artist" | "playlist";
  readonly name: string;
}

/** What the cards read the library from (core.js's store): the catalogue, by hash too, and the playlists. */
export interface Library {
  readonly tracks: readonly ApiTrack[];
  readonly byHash: ReadonlyMap<string, ApiTrack>;
  readonly playlists: readonly ApiPlaylist[];
}

/** The library as core.js's store has it now: what a card's play reads when it runs. */
export const libraryNow = (): Library => ({ tracks: catalogue(), byHash: store.tracks, playlists: store.playlists });

/** Plays what the card `of` stands for, read from the store as it is when this runs (logic.js cardTracks), named after it. */
export const playCard = (of: CardRef): void => void actions.playNow(setOf(cardTracks(of, libraryNow())), of.name);

/** What a tile of a root gives and knows: a cover that failed to load, and the covers that did. */
export interface CoverActs<A> {
  readonly coverFailed: (src: string) => A;
  readonly broken: readonly string[];
}

/** What the cards of a root give and know: a play pressed, and what a tile does (CoverActs). */
export interface CardActs<A> extends CoverActs<A> {
  readonly play: (of: CardRef) => A;
}

/** What a root's cards and tiles give: a play pressed (by reference), and a cover that failed to load. */
export type CardAction = { readonly type: "card-play"; readonly of: CardRef } | { readonly type: "cover-failed"; readonly src: string };

/** What a card's play asks: the root's runner plays it with `playCard`, reading the store then. */
export type CardEffect = { readonly type: "card-play"; readonly of: CardRef };

/** The acts of the cards of a root whose actions take CardAction, with the covers that failed (`broken`). */
export const cardActs = (broken: readonly string[]): CardActs<CardAction> => ({
  play: (of) => ({ type: "card-play", of }),
  coverFailed: (src) => ({ type: "cover-failed", src }),
  broken,
});

/**
 * The one update of CardAction for every root with cards: a play passes on as its effect, a failed cover joins
 * `broken` (read from `s` by the root, and put back with `withBroken`); a cover already known changes nothing.
 */
export function cardUpdate<S>(s: S, a: CardAction, broken: readonly string[], withBroken: (s: S, broken: readonly string[]) => S): Step<S, CardEffect> {
  if (a.type === "card-play") return { state: s, effects: [{ type: "card-play", of: a.of }] };
  return broken.includes(a.src) ? { state: s, effects: [] } : { state: withBroken(s, [...broken, a.src]), effects: [] };
}

/** An album as logic.js groupAlbums groups it; an artist as groupArtists does. */
export interface Album {
  readonly name: string;
  readonly artist: string | null;
  readonly cover: string | null;
}
export interface Artist {
  readonly name: string;
  readonly albums: readonly string[];
}

const coversOf = <A>(srcs: readonly (string | null)[], acts: CoverActs<A>): Covers<A> => ({
  srcs: srcs.filter((s): s is string => !!s),
  broken: acts.broken,
  failed: acts.coverFailed,
});

/**
 * A collection card in a `.grid` or a `.row-scroll` (the grids harness reads `a.card`, its `.t` and its `.m`;
 * measure/gridsPlan.ts PLACE). Tapping it follows `href` and never plays. The corner button is always a
 * play button (D7): it gives `acts.play(of)`, and stops the link.
 */
function card<A extends Tagged>(of: CardRef, meta: string, art: View<A>, href: string, acts: CardActs<A>): View<A> {
  const v = viewsOf<A>();
  const play = acts.play(of);
  return v(
    "a",
    { key: of.kind + ":" + of.name, class: "card", href },
    v(
      "div",
      { class: "art-wrap" },
      art,
      v("button", {
        type: "button",
        class: "play-fab",
        "aria-label": "Play " + of.name,
        // The card is a link: the press plays, and is no click on the link (owning the click stops its default).
        owns: ["click"],
        on: { click: play },
      }, glyph<A>("play", "i fill sm")),
    ),
    v("div", { class: "t" }, of.name),
    v("div", { class: "m" }, meta),
  );
}

/** An album's card: its cover, its artist under its name. */
export function albumCard<A extends Tagged>(a: Album, acts: CardActs<A>): View<A> {
  return card({ kind: "album", name: a.name }, a.artist ?? "", sleeveOf(a.name, coversOf([a.cover], acts)), albumHref(a.name), acts);
}

/** An artist's card: a round sleeve, how many albums under the name. */
export function artistCard<A extends Tagged>(a: Artist, acts: CardActs<A>): View<A> {
  return card({ kind: "artist", name: a.name }, plural(a.albums.length, "album"), sleeveOf(a.name, null, { round: true }), artistHref(a.name), acts);
}

/** A playlist's card: its albums' covers (a mosaic of four), how many songs and unavailable lines under its name. */
export function playlistCard<A extends Tagged>(pl: ApiPlaylist, library: Library, acts: CardActs<A>): View<A> {
  const covers = albumCovers(playlistTracksIn(pl, library.byHash));
  return card({ kind: "playlist", name: pl.name }, songCounts(pl.hashes.length, pl.unavailable ?? 0), sleeveOf(pl.name, coversOf(covers, acts)), playlistHref(pl.name), acts);
}

/**
 * A link to a playlist's page: its art and its name (the Home quick tiles, the rail). `mosaic: false` is for
 * tiles too small for four covers (the rail): one cover. `current`: the address shows this playlist, and the
 * tile is its `aria-current` page.
 */
export function playlistTile<A extends Tagged>(pl: ApiPlaylist, library: Library, acts: CoverActs<A>, { mosaic = true, current = false } = {}): View<A> {
  const v = viewsOf<A>();
  const tracks = playlistTracksIn(pl, library.byHash);
  const covers = mosaic ? albumCovers(tracks) : [coverOf(tracks)];
  return v(
    "a",
    { key: "playlist:" + pl.name, href: playlistHref(pl.name), ...(current ? { "aria-current": "page" as const } : {}) },
    sleeveOf(pl.name, coversOf(covers, acts)),
    v("span", { class: "pl-name" }, pl.name),
  );
}

/** A link to an album's page: its cover and its name (the Home quick tiles). */
export function albumTile<A extends Tagged>(a: Album, acts: CoverActs<A>): View<A> {
  const v = viewsOf<A>();
  return v("a", { key: "album:" + a.name, href: albumHref(a.name) }, sleeveOf(a.name, coversOf([a.cover], acts)), v("span", {}, a.name));
}

/** What a segmented control may have beside its items. */
export interface SegmentedOptions {
  /** The group's id (the filters sheet's groups). */
  readonly id?: string;
  /** Every button disabled (the sheet's shapes below 2 steps). */
  readonly disabled?: boolean;
}

/**
 * A segmented control: a group of buttons labelled `label`, one per item
 * ([id, text]), with the one whose id is `current` pressed. A press gives `pick(id)`.
 */
export function segmentedView<A extends Tagged, Id extends string>(
  label: string,
  items: readonly (readonly [Id, string])[],
  current: Id,
  pick: (id: Id) => A,
  { id: groupId, disabled = false }: SegmentedOptions = {},
): View<A> {
  const v = viewsOf<A>();
  return v(
    "div",
    { class: "seg", role: "group", "aria-label": label, ...(groupId ? { id: groupId } : {}) },
    items.map(([id, text]) =>
      v("button", {
        key: id,
        type: "button", // utsikt's types require it
        "aria-pressed": id === current ? "true" : "false",
        ...(disabled ? { disabled: "disabled" as const } : {}),
        on: { click: pick(id) },
      }, text)
    ),
  );
}

/**
 * A segmented control whose items go to a page: a group of links labelled `label`, one per item ([id, text])
 * to `href(id)`, the one whose id is `current` the `aria-current` page, each with its count after its text
 * (`.n`: the library's tabs while narrowed) while there are `counts`. The browser follows them, so a link
 * opens in a new tab as any other.
 */
export function segmentedLinks<A extends Tagged, Id extends string>(
  label: string,
  items: readonly (readonly [Id, string])[],
  current: Id,
  href: (id: Id) => string,
  counts: Readonly<Record<Id, number>> | null = null,
): View<A> {
  const v = viewsOf<A>();
  return v(
    "div",
    { class: "seg", role: "group", "aria-label": label },
    items.map(([id, text]) =>
      v("a", { key: id, href: href(id), ...(id === current ? { "aria-current": "page" as const } : {}) }, text, counts ? v("span", { class: "n" }, String(counts[id])) : null)
    ),
  );
}
