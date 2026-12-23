// The overlay layer: one small utsikt App on #overlays, outside the page the beat grid editor makes
// inert. It draws the confirm dialogs, a stack: a confirm asked over another opens on top of it,
// and each is answered on its own (#271). core.js's confirmDlg asks it. Esc is the layer's one
// capture-phase listener: it closes core.js's menu first, else the top confirm, and stops there, so
// nothing behind sees it (utsikt hears Esc last, at the document). utsikt keeps Tab inside the top
// one and ignores the page behind it; the focus goes back to the opener here, since utsikt only returns it inside
// its root. Every close carries the overlay's id, so a stale one does nothing; menus join the same
// state later (#272).

import { start, type Step } from "./ui/app.js";
import { type HostDocument, type HostElement, renderer } from "./ui/reconcile.js";
import { type View, viewsOf } from "./ui/view.js";

/** What a closing overlay can give the focus to. */
interface Focusable {
  readonly isConnected: boolean;
  focus(options?: FocusOptions): void;
}

/** Where the focus goes back to when an overlay closes: its opener, or the opener's home. */
export interface Back {
  readonly opener: Focusable | null;
  readonly home: (() => Focusable | null) | null;
}

/** Where a closing overlay puts the focus: the opener's home (its row, the keyboard focus unit), else the opener if it is still on the page, else nowhere. */
export const restoreTarget = (opener: Focusable | null, home: Back["home"]): Focusable | null =>
  (home && home()) || (opener && opener.isConnected ? opener : null);

/** Whether the focus is lost to an overlay: nowhere, on the page itself, or inside a menu or confirm. Anything else took it and keeps it. */
export const focusIsLost = (active: { closest?: (selector: string) => unknown } | null, body: unknown): boolean =>
  !active || active === body || !!active.closest?.("#menu,#confirm");

/** What a closing overlay focuses: `back` when the overlay still had the focus, else null (an action moved it itself). */
export const closeFocus = (back: Back | null, active: Parameters<typeof focusIsLost>[0], body: unknown): Focusable | null =>
  back && focusIsLost(active, body) ? restoreTarget(back.opener, back.home) : null;

/** A confirm as asked: OK calls `yes`, and any other close (Cancel, Esc) calls `no`. */
export interface Ask {
  readonly title: string;
  readonly text: string;
  /** The OK button's label. */
  readonly ok: string;
  /** OK in the warning colour. */
  readonly destructive: boolean;
  readonly yes: () => unknown;
  readonly no: (() => unknown) | null;
  readonly back: Back | null;
}

export interface Confirm extends Ask {
  readonly id: number;
}

/** The open confirms, the top one last, and the id the next overlay gets. */
export interface State {
  readonly confirms: readonly Confirm[];
  readonly next: number;
}

export type Action =
  | { type: "asked"; ask: Ask }
  | { type: "answered"; id: number; yes: boolean };

/** The caller's callbacks, and the focus going back, are effects: `update` never calls them. */
export type Effect =
  | { type: "call"; fn: () => unknown }
  | { type: "focus"; back: Back };

export const INIT: State = { confirms: [], next: 0 };

export function update(state: State, action: Action): Step<State, Effect> {
  switch (action.type) {
    case "asked": {
      // Over a confirm, the focus goes back where the first one came from when the last one closes.
      const back = state.confirms[0]?.back ?? action.ask.back;
      const confirm = { ...action.ask, back, id: state.next };
      return { state: { confirms: [...state.confirms, confirm], next: state.next + 1 }, effects: [] };
    }
    case "answered": {
      const confirm = state.confirms.find((c) => c.id === action.id);
      if (!confirm) return { state, effects: [] };
      const confirms = state.confirms.filter((c) => c !== confirm);
      const fn = action.yes ? confirm.yes : confirm.no;
      // With one left under it, utsikt gives that one the focus. The focus goes back before the
      // callback runs, so a callback that moves it itself wins.
      const effects: Effect[] = [
        ...(confirms.length === 0 && confirm.back ? [{ type: "focus" as const, back: confirm.back }] : []),
        ...(fn ? [{ type: "call" as const, fn }] : []),
      ];
      return { state: { ...state, confirms }, effects };
    }
  }
}

/** What Esc does: answers the top confirm "no", or nothing when none is open. */
export function escape(state: State): Action | null {
  const top = state.confirms.at(-1);
  return top ? { type: "answered", id: top.id, yes: false } : null;
}

const v = viewsOf<Action>();

// Only the top one is #confirm, where the focus is: typing() and the editor look for it there.
function dialog(c: Confirm, top: boolean): View<Action> {
  const no: Action = { type: "answered", id: c.id, yes: false };
  return v(
    "div",
    {
      key: c.id,
      ...(top ? { id: "confirm" } : {}),
      class: "confirm",
      role: "alertdialog",
      "aria-modal": "true",
      "aria-labelledby": "cf-t-" + c.id,
      "aria-describedby": "cf-p-" + c.id,
      overlay: { kind: "modal", close: no },
    },
    v(
      "div",
      { class: "box" },
      v("h3", { id: "cf-t-" + c.id }, c.title),
      v("p", { id: "cf-p-" + c.id }, c.text),
      v(
        "div",
        { class: "btn-row" },
        v("button", { type: "button", class: "btn ghost", on: { click: no } }, "Cancel"),
        v("button", {
          type: "button",
          class: c.destructive ? "btn danger" : "btn",
          on: { click: { type: "answered", id: c.id, yes: true } },
        }, c.ok),
      ),
    ),
  );
}

export function view(state: State): View<Action>[] {
  return state.confirms.map((c, i) => dialog(c, i === state.confirms.length - 1));
}

/** What the layer needs from around it, so that tests can supply it. */
export interface World {
  readonly doc: HostDocument;
  /** The page's body: the focus on it is lost. */
  readonly body: unknown;
  /** Calls a draw later. */
  readonly schedule: (draw: () => void) => void;
  /** Gets what an update, view or draw threw. */
  readonly report: (error: unknown) => void;
  /** What Esc closes before the top confirm: core.js's menu, until it joins the state (#272). True when it closed one. */
  readonly first: () => boolean;
}

/** The layer, as core.js uses it. */
export interface Overlays {
  /** Opens a confirm on top. */
  readonly ask: (ask: Ask) => void;
}

/** Runs the overlay layer on `root`. */
export function overlaysLayer(root: HostElement, world: World): Overlays {
  let current = INIT;
  const dispatch = start({
    init: { state: INIT, effects: [] },
    update: (state: State, action: Action) => {
      const step = update(state, action);
      current = step.state;
      return step;
    },
    view,
  }, {
    mount: (dispatch) => renderer(root, world.doc, dispatch),
    schedule: world.schedule,
    report: world.report,
    run(effect) {
      switch (effect.type) {
        case "call":
          effect.fn();
          break;
        case "focus": {
          const active = world.doc.activeElement as Parameters<typeof focusIsLost>[0];
          closeFocus(effect.back, active, world.body)?.focus({ preventScroll: true });
          break;
        }
      }
    },
  });
  // Capture phase, registered at core.js's init before every feature module's: it runs before every
  // other Esc handler. An Esc nothing here took goes on to the page.
  world.doc.addEventListener("keydown", (event) => {
    if ((event as KeyboardEvent).key !== "Escape") return;
    if (world.first() || answerTop()) event.stopPropagation();
  }, { capture: true });
  function answerTop(): boolean {
    const action = escape(current);
    if (action) dispatch(action);
    return action !== null;
  }
  return { ask: (ask) => dispatch({ type: "asked", ask }) };
}
