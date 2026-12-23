// The settings pages' building blocks as utsikt views: the same markup as lists.js's builders, which make
// DOM nodes. One place for each, for every page on utsikt (ADR-068).
import { type Tagged, type View, viewsOf } from "./ui/view.js";
import { paddedCount } from "./format.js";

/** `disabled` as utsikt takes it, a word: "disabled" when `off`, else "enabled". */
export function disabledWhen(off: boolean): "disabled" | "enabled" {
  return off ? "disabled" : "enabled";
}

/** A note in place of rows. */
export function note<A extends Tagged>(title: string, text: string): View<A> {
  const v = viewsOf<A>();
  return v("div", { class: "empty" }, v("b", {}, title), text);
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

/** A section's head, with its `count` as a kicker ("07") when there is one. */
export function sectionHead<A extends Tagged>(title: string, count: number | null = null): View<A> {
  const v = viewsOf<A>();
  const kicker = count === null ? [] : [" ", v("span", { class: "kicker" }, paddedCount(count))];
  return v("div", { class: "section-head" }, v("h2", {}, title, ...kicker));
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

/** A row's title, and a smaller line below it when there is one. */
export function titleCell<A extends Tagged>(title: string, sub: View<A> | null): View<A> {
  const v = viewsOf<A>();
  return v("span", { class: "ttl" }, title, sub ? v("small", {}, sub) : null);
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
