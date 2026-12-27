// The narrowing bar as an utsikt root (ADR-073, #262 S5.3a): the text field, the Sort button, the Filters
// button with its count, the chips of the active filters and the hint. narrow.js's narrowedView mounts it
// in its `el` and runs its effects; the page sees no change.
//
// The bar does the asking. Each ask is counted (`asked`), and an answer to an older ask is dropped here, in
// `update`: a slower earlier answer never draws (the stale guard). Typing keeps the text (narrow.js
// persists it) and asks again after a quiet spell (the debounce, run by the effects). A failed search
// toasts once per query. What the bar shows (`shown`) is replaced only when it changes, and drawn through
// utsikt's memo: an answer, which changes only the count, draws nothing in the bar. The text field and the
// chips are kept by the renderer across a draw, so the focus stays on them; a chip removed hands the
// focus to its neighbour (the renderer's refocus). The match cache and the persistence stay narrow.js's;
// the filters sheet is filtersSheet.ts, which narrow.js opens from the Filters button.
import type { Step } from "./ui/app.js";
import { type Element, memo, type View, viewsOf } from "./ui/view.js";
import { BPM_DEFAULT_TOLERANCE, bpmChip, filterGroups, isNarrowedBy, keyFromCursor, markLabel, RANGES, rangeOn, reachLabel } from "./logic.js";
import { clearRelative, relativeChips } from "./relativeLogic.js";
import { glyph } from "./listViews.js";
import type { ApiResolved } from "../../types/api.d.ts";

/** A view's filters (narrow.js filtersOf): every field there, all off when unset. */
export type Filters = { readonly [field: string]: any };

/** The neighbours of the playlist cursor a relative filter reads (relativeLogic.js). */
export interface Sides {
  readonly before: string | null;
  readonly after: string | null;
}

export const NO_SIDES: Sides = Object.freeze({ before: null, after: null });

/** The Added filter's choices: its value, and what the sheet and the chip say. */
export const ADDED: readonly (readonly [string, string])[] = [
  ["any", "Any time"],
  ["7", "Last 7 days"],
  ["30", "Last 30 days"],
  ["365", "Last 12 months"],
];

/** A chip of an active filter: which (`id`, what its removal clears), its words, and for a relative one whether it was dropped. */
export interface Chip {
  readonly id: string;
  readonly text: string;
  /** Null for a filter with a fixed centre; for one from the cursor, whether the server dropped it. */
  readonly dropped: boolean | null;
}

/**
 * The chips of `f`, in the bar's order: tempo, energy, key, added, mark, analysis. A relative filter's
 * chip says what the server resolved it to (`resolved`, null before the answer: what was asked for);
 * `keyName` is the fixed key as the notation shows it.
 */
export function chipsOf(f: Filters, resolved: ApiResolved | null, sides: Sides, keyName: string): Chip[] {
  const chips: Chip[] = [];
  const fixed = (id: string, text: string) => chips.push({ id, text, dropped: null });
  const relative = relativeChips(f, resolved, sides);
  const fromCursor = (dimension: "bpm" | "key") => {
    const c = relative.find((r) => r.dimension === dimension);
    if (c) chips.push({ id: "cursor-" + dimension, text: c.text, dropped: c.dropped });
  };
  const tempo = bpmChip(f);
  if (tempo) fixed("tempo", tempo);
  fromCursor("bpm");
  for (const r of RANGES) {
    if (rangeOn(f, r)) fixed(rangeId(r), r.pre + (f[r.lo] || "…") + "–" + (f[r.hi] || "…") + r.post);
  }
  fromCursor("key");
  if (f.key && !keyFromCursor(f)) {
    const reach = reachLabel(f.steps, f.shape, f.jump);
    fixed("key", keyName + (reach ? " " + reach : ""));
  }
  if (f.added !== "any") fixed("added", ADDED.find((a) => a[0] === f.added)?.[1] ?? f.added);
  if (f.mark) fixed("mark", markLabel(f.mark));
  if (f.unanalysed) fixed("unanalysed", "Unanalysed");
  return chips;
}

const rangeId = (r: { readonly param: string }) => "range-" + r.param;

/**
 * `f` with the filter of the chip `id` off. Removing a relative chip removes the filter: the fixed value
 * kept behind it (the sheet's Fixed) goes too.
 */
export function clearChip(f: Filters, id: string): Filters {
  const x: Record<string, unknown> = { ...f };
  switch (id) {
    case "tempo":
      return { ...x, bc: "", bt: BPM_DEFAULT_TOLERANCE, bu: "bpm", braw: "" };
    case "cursor-bpm":
      return clearRelative(x, "bpm");
    case "cursor-key":
      return clearRelative(x, "key");
    case "key":
      return { ...x, key: "", steps: 0, shape: "straight", jump: false, stepsBumped: false };
    case "added":
      return { ...x, added: "any" };
    case "mark":
      return { ...x, mark: "" };
    case "unanalysed":
      return { ...x, unanalysed: false };
  }
  const r = RANGES.find((range) => rangeId(range) === id);
  if (!r) throw new Error("no filter has the chip " + id);
  return { ...x, [r.lo]: "", [r.hi]: "" };
}

/**
 * What a bar is told beside its text and filters, read when it is drawn anew: narrow.js reads it, on the
 * bar's first ask and on each that draws it anew. Only then: a page's placeholder may count the whole
 * catalogue (the library's albums), so a first draw reads it once (#262 S5.3, "Bar first draw").
 */
export interface Told {
  readonly placeholder: string;
  readonly hint: string | null;
  /** The Sort button's words; null for a view with no Sort button. */
  readonly sort: string | null;
  /** The fixed key filter as the notation shows it. */
  readonly keyName: string;
  readonly sides: Sides;
}

/** What the bar shows. Replaced only when it changes: the memo skips the draw while it is the same. */
export interface Shown extends Told {
  /** The view key: the field's id is made from it. */
  readonly key: string;
  readonly text: string;
  readonly f: Filters;
  /** What the server resolved the relative filters to, for their chips; null before the answer. */
  readonly resolved: ApiResolved | null;
}

export interface State {
  /** The view key. */
  readonly key: string;
  /** Null until the first ask tells the bar what to show: nothing is drawn until then. */
  readonly shown: Shown | null;
  /** The newest ask: only its answer is drawn. */
  readonly asked: number;
  /** The query (narrow.js matchQuery) whose failure was toasted, so it is toasted once. */
  readonly toasted: string | null;
}

/** What an answer was asked with, as the page's render gets it (narrow.js narrowedView). */
export interface Ctx {
  readonly keep: boolean;
  readonly text: string;
  readonly f: Filters;
  readonly narrowed: boolean;
  readonly nFilters: number;
}

/** An answer as the page's render gets it: nothing narrowed, the server's answer, or the failure. */
export type Answer =
  | { readonly kind: "all"; readonly resolved?: ApiResolved | null }
  | { readonly kind: "matched"; readonly data: unknown }
  | { readonly kind: "failed"; readonly error: unknown };

/**
 * The answer of a lookup's `data`: null when nothing was narrowed. One that says `everything` (every
 * relative filter dropped, nothing else on) narrows nothing, but carries the `resolved` its chips show.
 */
export function answerOf(data: unknown): Answer {
  if (data === null || data === undefined) return { kind: "all" };
  const d = data as { readonly everything?: boolean; readonly resolved?: ApiResolved | null };
  return d.everything ? { kind: "all", resolved: d.resolved } : { kind: "matched", data };
}

/** What the relative filters resolved to, as `answer` says; null for none. */
function resolvedOf(answer: Answer): ApiResolved | null {
  if (answer.kind === "matched") return (answer.data as { readonly resolved?: ApiResolved | null }).resolved ?? null;
  return answer.kind === "all" ? answer.resolved ?? null : null;
}

export type Action =
  /** Ask again with `text` and `f`, read now; with `bar`, what the bar shows is read anew too. */
  | {
    readonly type: "refresh";
    readonly keep: boolean;
    readonly text: string;
    readonly f: Filters;
    /** The query the failure toast is said once for. */
    readonly qs: string;
    readonly bar: Told | null;
  }
  | { readonly type: "typed"; readonly text: string }
  | { readonly type: "answered"; readonly n: number; readonly answer: Answer; readonly ctx: Ctx; readonly qs: string; readonly sides: Sides }
  | { readonly type: "escape" }
  | { readonly type: "sort-menu" }
  | { readonly type: "filters" }
  | { readonly type: "unchip"; readonly id: string };

export type Effect =
  | { readonly type: "fetch"; readonly n: number; readonly text: string; readonly f: Filters; readonly qs: string; readonly ctx: Ctx }
  | { readonly type: "keep-text"; readonly text: string }
  /** Ask again once the typing has paused. */
  | { readonly type: "soon" }
  | { readonly type: "blur" }
  | { readonly type: "sort-menu" }
  | { readonly type: "filters" }
  | { readonly type: "clear"; readonly id: string }
  | { readonly type: "toast"; readonly error: unknown }
  /** The newest answer: the sheet's preview is told what it resolved to, and the page draws it. */
  | { readonly type: "answer"; readonly answer: Answer; readonly ctx: Ctx; readonly resolved: ApiResolved | null; readonly sides: Sides };

/** The bar of the view `key` before its first ask: told nothing yet, so drawn as nothing. */
export function initial(key: string): State {
  return { key, shown: null, asked: 0, toasted: null };
}

const none = (s: State): Step<State, Effect> => ({ state: s, effects: [] });
const only = (s: State, effect: Effect): Step<State, Effect> => ({ state: s, effects: [effect] });

export function update(s: State, a: Action): Step<State, Effect> {
  switch (a.type) {
    case "refresh": {
      const asked = s.asked + 1;
      // Drawn anew: until the answer, a relative chip says what was asked for.
      const shown = a.bar ? { ...a.bar, key: s.key, text: a.text, f: a.f, resolved: null } : s.shown;
      const ctx: Ctx = { keep: a.keep, text: a.text, f: a.f, narrowed: isNarrowedBy(a.text, a.f), nFilters: filterGroups(a.f) };
      return only({ ...s, shown, asked }, { type: "fetch", n: asked, text: a.text, f: a.f, qs: a.qs, ctx });
    }
    case "typed":
      if (s.shown === null) throw new Error("words typed in the bar of " + s.key + " before it was drawn");
      if (a.text === s.shown.text) return none(s);
      return { state: { ...s, shown: { ...s.shown, text: a.text } }, effects: [{ type: "keep-text", text: a.text }, { type: "soon" }] };
    case "answered": {
      if (a.n !== s.asked) return none(s); // a newer ask is out: this answer is stale
      const resolved = resolvedOf(a.answer);
      const failed = a.answer.kind === "failed";
      const shown = s.shown;
      if (shown === null) throw new Error("an answer for the bar of " + s.key + ", which was never told what to show");
      const same = shown.resolved === resolved && shown.sides.before === a.sides.before && shown.sides.after === a.sides.after;
      const state: State = {
        ...s,
        shown: same ? shown : { ...shown, resolved, sides: a.sides },
        toasted: failed ? a.qs : null,
      };
      const answer: Effect = { type: "answer", answer: a.answer, ctx: a.ctx, resolved, sides: a.sides };
      const toast = a.answer.kind === "failed" && s.toasted !== a.qs ? [{ type: "toast", error: a.answer.error } as const] : [];
      return { state, effects: [...toast, answer] };
    }
    case "escape":
      return only(s, { type: "blur" });
    case "sort-menu":
      return only(s, { type: "sort-menu" });
    case "filters":
      return only(s, { type: "filters" });
    case "unchip":
      return only(s, { type: "clear", id: a.id });
  }
}

const v = viewsOf<Action>();

/**
 * utsikt's text field takes "text" or "password"; the bar's is a search field, as it always was (the
 * browser's search field, and the measuring harnesses find it by it). The renderer writes it as any
 * attribute. A possible utsikt ask.
 */
const SEARCH = "search" as "text";

/** The bar as `shown` says. */
function bar(s: Shown): Element<Action, "div"> {
  const n = filterGroups(s.f);
  const id = "nb-" + s.key;
  return v(
    "div",
    { class: "nb" },
    v(
      "div",
      { class: "search-row" },
      v(
        "label",
        { class: "search-field", for: id },
        glyph<Action>("search", "i sm"),
        v("input", {
          id,
          type: SEARCH,
          name: "q",
          placeholder: s.placeholder,
          autocomplete: "off",
          value: s.text,
          "aria-label": s.placeholder,
          // Esc lets go of the field so row keys like j/k work next. Its default is stopped: Chromium would
          // clear a search field's text, un-narrowing the list.
          owns: ["keydown"],
          on: {
            input: (e) => ({ type: "typed", text: e.currentTarget.value }),
            keydown: (e) => (e.key === "Escape" ? { type: "escape" } : null),
          },
        }),
      ),
      s.sort === null ? null : v(
        "button",
        { type: "button", class: "btn sort-btn", "aria-label": "Sort", "aria-haspopup": "menu", on: { click: { type: "sort-menu" } } },
        glyph<Action>("sort", "i sm"),
        v("span", { class: "lbl" }, s.sort),
      ),
      v(
        "button",
        {
          type: "button",
          class: "btn filters-btn",
          "aria-label": "Filters" + (n ? ", " + n + " on" : ""),
          "aria-haspopup": "dialog",
          on: { click: { type: "filters" } },
        },
        glyph<Action>("sliders", "i sm"),
        v("span", { class: "lbl" }, "Filters"),
        n ? v("span", { class: "badge" }, String(n)) : null,
      ),
    ),
    v(
      "div",
      { class: "chips" },
      chipsOf(s.f, s.resolved, s.sides, s.keyName).map((c) =>
        v(
          "button",
          {
            key: c.id,
            type: "button",
            class: "chip",
            "aria-pressed": "true",
            "aria-label": "Remove filter " + c.text,
            ...(c.dropped === null ? {} : { "data-dropped": String(c.dropped) }),
            on: { click: { type: "unchip", id: c.id } },
          },
          v("span", {}, c.text),
          v("span", { class: "x", "aria-hidden": "true" }, "✕"),
        )
      ),
    ),
    s.hint ? v("div", { class: "hint" }, s.hint) : null,
  );
}

export function view(s: State): View<Action>[] {
  return s.shown ? [memo("div", "nb", bar, s.shown)] : [];
}
