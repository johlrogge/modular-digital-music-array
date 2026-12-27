// The toast (#262 S5.8, out of core.js): one small utsikt root on the template's #toast, for the page's
// whole life. It shows the newest message, with a button per action ("Undo" unless told otherwise), and
// hides after a while: 2.6 s, or 6 s when there is something to press. A press hides it, then runs the
// action. Each message is a new node in the live region (`role="status"`), so the same words said twice
// are heard twice. core.js init() starts it; every page says things through `toast`.
import type { Step } from "./ui/app.js";
import type { HostElement } from "./ui/reconcile.js";
import { type View, viewsOf } from "./ui/view.js";
import { mountRoot, type RootWorld } from "./pageRoots.js";
import { pageFrames } from "./pageFrames.js";

/** An action a toast offers: its button's words, and what a press runs. */
export type Act = readonly [string, () => unknown];

/** What `toast` takes as its action: one function (its button says `label`), a list of acts, or none. */
export type Acts = (() => unknown) | readonly Act[] | null | undefined;

export interface State {
  /** Counts the messages: a press or a timer of an older one does nothing. */
  readonly seq: number;
  readonly msg: string;
  readonly acts: readonly Act[];
  /** Something was left undone: shown as a warning. */
  readonly warn: boolean;
  readonly on: boolean;
}

export type Action =
  | { readonly type: "said"; readonly msg: string; readonly acts: readonly Act[]; readonly warn: boolean }
  | { readonly type: "pressed"; readonly seq: number; readonly at: number }
  | { readonly type: "expired"; readonly seq: number };

export type Effect =
  | { readonly type: "later"; readonly seq: number; readonly ms: number }
  | { readonly type: "call"; readonly fn: () => unknown };

/** How long a toast shows, in ms: longer when it offers something to press. */
export const SHOWN_MS = 2600;
export const SHOWN_WITH_ACTS_MS = 6000;

export const INIT: State = { seq: 0, msg: "", acts: [], warn: false, on: false };

/** The acts `toast(msg, act, label)` offers. */
export const actsOf = (act: Acts, label: string): readonly Act[] => (Array.isArray(act) ? act : act ? [[label, act as () => unknown]] : []);

export function update(s: State, a: Action): Step<State, Effect> {
  switch (a.type) {
    case "said": {
      const seq = s.seq + 1;
      const ms = a.acts.length ? SHOWN_WITH_ACTS_MS : SHOWN_MS;
      return { state: { seq, msg: a.msg, acts: a.acts, warn: a.warn, on: true }, effects: [{ type: "later", seq, ms }] };
    }
    case "pressed": {
      const act = s.acts[a.at];
      if (a.seq !== s.seq || !s.on || !act) return { state: s, effects: [] };
      return { state: { ...s, on: false }, effects: [{ type: "call", fn: act[1] }] };
    }
    case "expired":
      return a.seq === s.seq && s.on ? { state: { ...s, on: false }, effects: [] } : { state: s, effects: [] };
  }
}

const v = viewsOf<Action>();

// The first button keeps the template's old id (`toast-act`), the others are `extra`.
export function view(s: State): View<Action>[] {
  return [
    v(
      "div",
      // A status is a polite live region.
      { class: "toast" + (s.on ? " on" : "") + (s.warn ? " warn" : ""), role: "status" },
      v("span", { key: s.seq, id: "toast-msg" }, s.msg),
      s.acts.map(([label], at) =>
        v("button", {
          key: s.seq + ":" + at,
          type: "button",
          ...(at === 0 ? { id: "toast-act" } : { class: "extra" }),
          on: { click: { type: "pressed", seq: s.seq, at } },
        }, label)
      ),
    ),
  ];
}

/** What the toast needs from around it, so that tests can supply it. */
export interface World extends RootWorld {
  /** Runs `fn` after `ms`. */
  readonly later: (fn: () => void, ms: number) => void;
}

/** What core.js and the pages call: `say(msg, act, label, opts)`, as `toast`. */
export type Say = (msg: string, act?: Acts, label?: string, opts?: { warn?: boolean }) => void;

/** Runs the toast on the empty `host`; the returned `say` shows a message. */
export function startToast(host: HostElement, world: World): Say {
  const { dispatch } = mountRoot(host, { init: { state: INIT, effects: [] }, update, view }, world, (effect, act) => {
    switch (effect.type) {
      case "later":
        world.later(() => act({ type: "expired", seq: effect.seq }), effect.ms);
        break;
      case "call":
        effect.fn();
        break;
    }
  });
  return (msg, act, label = "Undo", opts = {}) => dispatch({ type: "said", msg, acts: actsOf(act, label), warn: !!opts.warn });
}

/** The page's toast, from init(). */
let say: Say | null = null;

/**
 * Show `msg`; with `act` a button runs it and hides the toast. The button says `label` ("Undo" unless told
 * otherwise). `act` may also be a list of [label, fn] for several buttons. `opts.warn`: shown as a
 * warning (something was left undone).
 */
export const toast: Say = (msg, act, label, opts) => {
  if (!say) throw new Error("toast before toast.ts init(): " + msg);
  say(msg, act, label, opts);
};

/**
 * Start the toast on the template's empty #toast. core.js init() calls it. What its loop throws is only
 * logged: reportFault toasts, so it can't report the toast's own faults.
 */
export function init(): void {
  say = startToast(document.querySelector("#toast") as unknown as HostElement, {
    doc: document,
    frames: pageFrames,
    report: (error) => console.error(error),
    later: (fn, ms) => void setTimeout(fn, ms),
  });
}
