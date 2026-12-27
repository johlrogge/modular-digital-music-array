// The DOM builders of the two pages not yet on utsikt (#262): Recordings (S5.6, after #237) and the
// workbench's frame (S5.9). Moved here from lists.js in S5.8, when every other page's head and notes became
// utsikt views (listViews.ts, pageHead.ts); this file goes with those two pages' DOM. Nothing new uses it.
import { h } from "./core.js";
import { fill, icon } from "./dom.js";
import { paddedCount } from "./format.js";
import { reason } from "./errors.js";
import { loader } from "./flow.js";

/** A section heading's count: <span class="kicker">07</span>. */
const kicker = (n) => h("span", { class: "kicker", text: paddedCount(n) });

/** A page's heading row: title, an optional line under it, an optional `link` node, and the Settings gear on phones. */
export function topbar(title, sub, link) {
  const gear = h("a", { class: "icon-btn status-dot mobile-only", href: "#/settings", "aria-label": "Settings" }, [icon("gear")]);
  return h("div", { class: "topbar" }, [
    h("div", {}, [h("h1", { text: title, tabindex: "-1" }), sub ? h("div", { class: "sub", text: sub }) : null]),
    link ? h("div", { style: "display:flex;align-items:center;gap:4px" }, [link, gear]) : gear,
  ]);
}

/** The link back to the page this one belongs to. */
export const backLink = (href, text) => h("a", { class: "back", href }, [icon("left", "sm"), text]);

/** A note in place of rows. link: { href, text } adds a link after the text. */
export function emptyNote(title, text, link) {
  return h("div", { class: "empty" }, [h("b", { text: title }), text, link ? h("a", { class: "link", href: link.href, text: link.text }) : null]);
}

/** The nodes of a failed load: the note and a "Try again" that calls `retry`. */
export const failedNote = (title, e, retry) => [emptyNote(title, reason(e)), h("button", { class: "link", text: "Try again", onclick: retry })];

/** A note in place of rows while they load. */
const loadingNote = (text = "Loading…") => h("div", { class: "empty", text });

/** A section's head: the title, its `count` as a kicker and a `link` node at the far end, when given; `spaced` sets space above it (a section below others). */
export const sectionHead = (title, { count, link, spaced = false } = {}) => h("div", { class: "section-head" + (spaced ? " spaced" : "") }, [h("h2", {}, [title, ...(count == null ? [] : [" ", kicker(count)])]), link]);

/** A button with an icon before its label. `attrs.class` is added to "btn". */
export const btn = (iconId, label, attrs = {}) => h("button", { ...attrs, class: ["btn", attrs.class].filter(Boolean).join(" ") }, [icon(iconId, "sm"), label]);

/** Set aria-pressed on each of `buttons` to what `isOn(button, index)` says. */
export const pressOnly = (buttons, isOn) => buttons.forEach((b, i) => b.setAttribute("aria-pressed", String(isOn(b, i))));

/** A row's title cell: the title and, under it, a small `sub` (text or a node). `keepSmall` keeps the sub line small on narrow screens too. */
export const titleCell = (title, sub, { keepSmall = false } = {}) => h("span", { class: "ttl" + (keepSmall ? " keep-small" : "") }, [title, sub ? h("small", {}, [sub]) : null]);

/**
 * What a region shows for a loader state ({ kind, busy }, flow.js): "keep" what is there while a value
 * is fetched again, "loading" while there is none yet (first load, or Try again after a failure),
 * else the settled "failed" or "ready".
 */
export const regionShows = ({ kind, busy }) => (busy ? (kind === "ready" ? "keep" : "loading") : kind);

/**
 * Draw what `load(arg)` resolves into `region`: loadingNote until the first answer, then
 * `render(value, arg)` (an array of nodes), or `failed(error, retry)` (default: failedNote(failTitle))
 * with a Try again that loads again with the same `arg`. An answer that comes after `life.gone` is
 * dropped, and so is one a newer `reload()` has overtaken (flow.js loader). Returns { reload(arg) }.
 */
export function loadInto(region, { life, load, render, failTitle, failed = (e, retry) => failedNote(failTitle, e, retry) }) {
  const view = loader(load, () => {
    if (life.gone) return;
    const state = view.state();
    const { value, error, arg } = state;
    const draw = {
      keep: () => {},
      loading: () => region.replaceChildren(loadingNote()),
      failed: () => region.replaceChildren(...failed(error, () => view.retry())),
      ready: () => fill(region, ...render(value, arg)),
    };
    draw[regionShows(state)]();
  });
  return { reload: (arg) => view.reload(arg) };
}

/** The onChange for flow.js exclusive that only says so: while a run is out `el` is aria-busy. */
export const markBusy = (el) => (on) => el.setAttribute("aria-busy", String(on));

/** The onChange for flow.js exclusive: while a run is out `el` is aria-busy and its buttons are disabled. */
export const holding = (el) => {
  const mark = markBusy(el);
  return (on) => {
    mark(on);
    for (const b of el.querySelectorAll("button")) b.disabled = on;
  };
};
