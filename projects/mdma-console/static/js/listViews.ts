// The settings pages' building blocks as utsikt views: the same markup as lists.js's builders, which make
// DOM nodes. One place for each, for every page on utsikt (ADR-068).
import { type Tagged, type View, viewsOf } from "./ui/view.js";
import { paddedCount } from "./format.js";
import { artBg } from "./art.js";
import { initials } from "./logic.js";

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

/** A section's head, with its `count` as a kicker ("07") when there is one; `spaced` sets space above it (a section below others). */
export function sectionHead<A extends Tagged>(title: string, count: number | null = null, { spaced = false } = {}): View<A> {
  const v = viewsOf<A>();
  const kicker = count === null ? [] : [" ", v("span", { class: "kicker" }, paddedCount(count))];
  return v("div", { class: "section-head" + (spaced ? " spaced" : "") }, v("h2", {}, title, ...kicker));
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
 * art.js's sleeve as a view: the placeholder for `name` (its colours as `--art-bg`, which the CSS
 * paints), with the real cover on top when there is one. A cover that fails to load gives `failed`,
 * and the placeholder shows once the state drops it. `data` are its data-* attributes (a row's `data-col`).
 */
export function sleeve<A extends Tagged>(
  name: string,
  cover: { readonly src: string; readonly failed: A } | null,
  data: { readonly [name: `data-${string}`]: string } = {},
): View<A> {
  const v = viewsOf<A>();
  return v(
    "div",
    { ...data, class: "art", "aria-hidden": "true", style: { "--art-bg": artBg(name) } },
    initials(name),
    cover ? v("img", { src: cover.src, alt: "", loading: "lazy", on: { error: cover.failed } }) : null,
  );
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
