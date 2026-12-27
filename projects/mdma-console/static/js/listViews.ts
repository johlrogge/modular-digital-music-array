// The pages' building blocks as utsikt views: the same markup as lists.js's builders, which make DOM
// nodes: notes, heads, buttons, sleeves, and the collection cards and tiles. One place for each, for every
// page on utsikt (ADR-068, ADR-073).
import { type Tagged, type View, viewsOf } from "./ui/view.js";
import { paddedCount, plural, songCounts } from "./format.js";
import { artBg } from "./art.js";
import { albumCovers, coverOf, initials, MOSAIC, playlistTracksIn } from "./logic.js";
import { albumHref, artistHref, playlistHref } from "./core.js";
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
 * `expanded` says whether the field it opens is open; `focus` gives it the focus when a draw creates it (a new `key` does).
 */
export function iconButton<A extends Tagged>(
  icon: string,
  label: string,
  cls: string,
  click: A,
  { held = false, aria, expanded, key, focus = false }: {
    held?: boolean;
    aria?: string;
    expanded?: boolean;
    key?: string;
    focus?: boolean;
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
 * art.js's `art` as a view: the placeholder for `name` (its colours as `--art-bg`, which the CSS paints),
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
 * A page's heading row, lists.js's `topbar` with no link: the title, a line under it when there is one,
 * and the Settings gear on phones. Its h1 is out of the focus order (utsikt's h1 takes no tabindex).
 */
export function topbar<A extends Tagged>(title: string, sub: string): View<A> {
  const v = viewsOf<A>();
  return v("div", { class: "topbar" }, v("div", {}, v("h1", {}, title), sub ? v("div", { class: "sub" }, sub) : null), settingsGear<A>());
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

/** What the cards of a root give and know: a play pressed, a cover that failed to load, and the covers that did. */
export interface CardActs<A> {
  readonly play: (of: CardRef) => A;
  readonly coverFailed: (src: string) => A;
  readonly broken: readonly string[];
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

const coversOf = <A>(srcs: readonly (string | null)[], acts: CardActs<A>): Covers<A> => ({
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
        // The card is a link: the press plays, and is no click on the link.
        on: { click: (event) => (event.preventDefault(), play) },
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
 * tiles too small for four covers (the rail): one cover.
 */
export function playlistTile<A extends Tagged>(pl: ApiPlaylist, library: Library, acts: CardActs<A>, { mosaic = true } = {}): View<A> {
  const v = viewsOf<A>();
  const tracks = playlistTracksIn(pl, library.byHash);
  const covers = mosaic ? albumCovers(tracks) : [coverOf(tracks)];
  return v("a", { key: "playlist:" + pl.name, href: playlistHref(pl.name) }, sleeveOf(pl.name, coversOf(covers, acts)), v("span", { class: "pl-name" }, pl.name));
}

/** A link to an album's page: its cover and its name (the Home quick tiles). */
export function albumTile<A extends Tagged>(a: Album, acts: CardActs<A>): View<A> {
  const v = viewsOf<A>();
  return v("a", { key: "album:" + a.name, href: albumHref(a.name) }, sleeveOf(a.name, coversOf([a.cover], acts)), v("span", {}, a.name));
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
): View<A> {
  const v = viewsOf<A>();
  return v(
    "div",
    { class: "seg", role: "group", "aria-label": label },
    items.map(([id, text]) =>
      v("button", {
        key: id,
        type: "button", // utsikt's types require it
        "aria-pressed": id === current ? "true" : "false",
        on: { click: pick(id) },
      }, text)
    ),
  );
}
