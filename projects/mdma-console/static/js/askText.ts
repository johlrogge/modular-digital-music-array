// Asking for a text in the page, with no browser prompt (#262 S5.8, out of core.js): `askText` mounts a
// small utsikt root, a text field, in an empty slot, until it closes. Enter sends the text, which the
// caller's `submit` resolves true to close the field, or false to keep it (it reports its own failures);
// Esc closes it and gives the focus back to the opener; leaving the field empty closes it too. A text
// the field's pattern refuses is reported by the field, as the browser does. The opener is told whether
// the field is open (`aria-expanded`), by default on its attribute; a root that draws its opener draws it
// from its state, told by `expanded`.
import type { Step } from "./ui/app.js";
import type { HostElement } from "./ui/reconcile.js";
import { type View, viewsOf } from "./ui/view.js";
import { mountRoot, type Part, type RootWorld } from "./pageRoots.js";
import { pageFrames } from "./pageFrames.js";
import { reportFault } from "./core.js";

/** The pattern a playlist name has, and the field's hint for it. */
export const NAME_PATTERN = "[A-Za-z0-9_\\-]+";
export const NAME_HINT = "Letters, digits, _ and - only";

/** What is asked for, and what happens to the answer. */
export interface Ask {
  /** The field's accessible name. */
  readonly label: string;
  readonly placeholder: string;
  /** Resolves true to close the field, false to keep it open. */
  readonly submit: (text: string) => Promise<boolean> | boolean;
  /** None: any text. */
  readonly pattern?: string;
  /** The field's title. */
  readonly hint?: string;
  /** A text to start with, selected: typing replaces it. */
  readonly value?: string;
  /** Says whether the field is open; by default on the opener's aria-expanded. */
  readonly expanded?: (open: boolean) => void;
}

export interface State {
  readonly value: string;
  /** A text was sent and not yet answered: Enter, and leaving the field, do nothing. */
  readonly sending: boolean;
}

export type Action =
  | { readonly type: "typed"; readonly value: string }
  | { readonly type: "enter" }
  | { readonly type: "escape" }
  | { readonly type: "left" }
  /** The answer to a send that keeps the field open, or a text the field refused. */
  | { readonly type: "kept" };

export type Effect =
  | { readonly type: "send"; readonly text: string }
  | { readonly type: "close"; readonly refocus: boolean };

export const initOf = (value = ""): State => ({ value, sending: false });

export function update(s: State, a: Action): Step<State, Effect> {
  switch (a.type) {
    case "typed":
      return { state: { ...s, value: a.value }, effects: [] };
    case "enter": {
      const text = s.value.trim();
      if (!text || s.sending) return { state: s, effects: [] };
      return { state: { ...s, sending: true }, effects: [{ type: "send", text }] };
    }
    case "escape":
      return { state: s, effects: [{ type: "close", refocus: true }] };
    case "left":
      return { state: s, effects: s.sending || s.value ? [] : [{ type: "close", refocus: false }] };
    case "kept":
      return { state: { ...s, sending: false }, effects: [] };
  }
}

const v = viewsOf<Action>();

/** Enter sends, Esc closes: both the field's own, so the page behind does nothing with them. */
const key = (e: KeyboardEvent): Action | null => (e.key === "Enter" ? { type: "enter" } : e.key === "Escape" ? { type: "escape" } : null);

export const view = (ask: Ask) => (s: State): View<Action>[] => [
  v("input", {
    class: "newpl",
    type: "text",
    name: "ask",
    value: s.value,
    placeholder: ask.placeholder,
    ...(ask.hint ? { title: ask.hint } : {}),
    ...(ask.pattern ? { pattern: ask.pattern } : {}),
    "aria-label": ask.label,
    autocomplete: "off",
    spellcheck: "false",
    owns: ["keydown"],
    on: {
      input: (e) => ({ type: "typed", value: e.currentTarget.value }),
      keydown: key,
      blur: { type: "left" },
    },
  }),
];

/** A field the page can focus, select, and ask to report its validity. */
interface Field {
  focus(): void;
  select(): void;
  reportValidity(): boolean;
}

/** What an ask needs from around it, so that tests can supply it. */
export interface World extends RootWorld {}

/** The open asks, by slot: asking again in one focuses its field. */
const open = new WeakMap<object, { readonly focus: () => void; readonly stop: () => void }>();

/** The open field of `slot`. */
const fieldOf = (slot: HostElement): Field | null => (slot as unknown as { querySelector(s: string): Field | null }).querySelector("input");

/**
 * Asks with a field in `slot` (empty, and only the ask's while it is open); `opener` is what asked: it gets
 * the focus back on Esc. Asking again while the field is open focuses it. Returns how to close the field
 * without an answer (when the page is left).
 */
export function askTextIn(slot: HostElement, opener: { focus(): void; setAttribute(n: string, v: string): void }, ask: Ask, world: World): () => void {
  const already = open.get(slot);
  if (already) {
    already.focus();
    return already.stop;
  }
  const expanded = ask.expanded ?? ((on: boolean) => opener.setAttribute("aria-expanded", String(on)));
  const focus = () => fieldOf(slot)?.focus();
  const close = (refocus: boolean) => {
    if (open.get(slot) !== entry) return;
    open.delete(slot);
    root.stop();
    expanded(false);
    if (refocus) opener.focus();
  };
  const root = mountRoot(slot, { init: { state: initOf(ask.value), effects: [] }, update, view: view(ask) }, world, (effect, act) => {
    switch (effect.type) {
      case "send": {
        const field = fieldOf(slot);
        if (!field || !field.reportValidity()) return act({ type: "kept" });
        Promise.resolve()
          .then(() => ask.submit(effect.text))
          .then((done) => (done ? close(false) : act({ type: "kept" })))
          .catch((error) => {
            world.report(error);
            act({ type: "kept" });
          });
        return;
      }
      case "close":
        return close(effect.refocus);
    }
  });
  const entry = { focus, stop: () => close(false) };
  open.set(slot, entry);
  expanded(true);
  // utsikt focuses nothing on a root's first draw: the field takes the focus, its text selected, after it.
  world.frames.draw(() => {
    const field = fieldOf(slot);
    if (open.get(slot) !== entry) return;
    if (!field) return world.report(new Error("askText: no field drawn in its slot"));
    field.focus();
    field.select();
  });
  return entry.stop;
}

/** A page's part that is an empty slot for asks, handed to `got`: an ask open in it closes when the page leaves. */
export const askSlot = (got: (slot: HostElement) => void): Part => (host) => {
  got(host);
  return () => open.get(host)?.stop();
};

/** The page's world for an ask. */
const PAGE: () => World = () => ({ doc: document, frames: pageFrames, report: reportFault });

/**
 * Ask for a text with a field in `slot` (no browser prompt); `opener` is the button that asked (it shows
 * aria-expanded and gets the focus back on Esc). See `Ask` for the rest. Returns how to close it unanswered.
 */
export const askText = (slot: HostElement, opener: Parameters<typeof askTextIn>[1], ask: Ask): () => void => askTextIn(slot, opener, ask, PAGE());

/** Ask for a playlist name: askText with a name's pattern. */
export const askName = (slot: HostElement, opener: Parameters<typeof askTextIn>[1], ask: Omit<Ask, "pattern" | "hint">): () => void =>
  askText(slot, opener, { pattern: NAME_PATTERN, hint: NAME_HINT, ...ask });
