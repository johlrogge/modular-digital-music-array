// The overlay layer: one small utsikt App on #overlays, outside the page the beat grid editor makes
// inert. It draws the confirm dialogs, a stack: a confirm asked over another opens on top of it,
// and each is answered on its own (#271); the action menu, one at a time: a menu opened over a
// menu replaces it (#272); and under them both a sheet, a modal with a state of its own (the filters
// sheet, narrow.js and filtersSheet.ts), one at a time. Its confirmDlg, openMenu and openSheet (below)
// ask it. Esc is the layer's one capture-phase listener: it closes the menu first, else the top
// confirm, else the sheet, and stops there, so nothing behind sees it (utsikt hears Esc last, at the
// document): one stack, so one Esc, one Tab trap and one focus return for every overlay. utsikt keeps Tab inside the top
// confirm, closes the menu on a click outside it and ignores the page behind a confirm; the focus
// goes back to the opener here, since utsikt only returns it inside its root. Every close carries
// the overlay's id, so a stale one does nothing. The menu's opener has the class `opening` while it
// is open, and the CSS places the menu next to it (anchor positioning): nothing is measured here.
// When a redraw of the page replaces the opener, the class moves to its replacement, or the menu
// closes when there is none. A confirm asked while a menu is open takes its place.

import { type Step } from "./ui/app.js";
import { type HostElement } from "./ui/reconcile.js";
import { mountRoot, type RootWorld } from "./pageRoots.js";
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
  !active || active === body || !!active.closest?.("#menu,#confirm,[data-layer-sheet]");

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

/** A menu item: a disabled one is dimmed and does nothing, a busy one waits for its request. */
export interface Item {
  readonly icon: string | null;
  readonly label: string;
  readonly fn: () => unknown;
  readonly cls: string | null;
  readonly disabled: boolean;
  readonly busy: boolean;
}

/** An item, or "-" for a separator. */
export type Entry = Item | "-";

/** The element a menu is placed next to: it has the class `opening` while its menu is open. */
export interface Anchor extends Focusable {
  readonly classList: { toggle(token: string, force?: boolean): unknown };
}

/** A menu as asked: `onClose` runs once when it closes, however it closes. */
export interface MenuAsk {
  /** The title, and a line under it. */
  readonly head: readonly string[] | null;
  readonly entries: readonly Entry[];
  readonly onClose: (() => unknown) | null;
  readonly back: Back | null;
  /** None: the menu stays where the CSS puts it. */
  readonly anchor: Anchor | null;
  /** Gives the anchor, or what a redraw of the page put in its place, or null when it is gone. */
  readonly follow: (() => Anchor | null) | null;
  /**
   * The anchor draws its own `opening` mark while its menu is open, as an utsikt view does from its
   * state: the layer leaves the anchor's class alone, since it is not the page's to write.
   */
  readonly drawsMark?: boolean;
}

export interface Menu extends MenuAsk {
  readonly id: number;
}

/**
 * A sheet as asked: a modal whose state, update and view are its own (filtersSheet.ts). The layer
 * keeps its state and draws it under every confirm and menu; `view` lifts the sheet's messages into
 * the layer's actions. An update that gives the state null closes it: the focus goes back first, then
 * its effects run. Esc closes it with no effect (a cancel), as its own close message should. The layer
 * holds sheets of any state, message and effect: each is only ever given its own.
 */
export interface SheetAsk<S = any, M = any, E = any> {
  readonly init: Step<S, E>;
  readonly update: (state: S, msg: M) => Step<S | null, E>;
  readonly view: (state: S, lift: (msg: M) => Action) => View<Action>[];
  /** Performs an effect; `tell` gives the open sheet a message, and does nothing once it closed. */
  readonly run: (effect: E, tell: (msg: M) => void) => void;
  readonly back: Back | null;
}

export interface Sheet extends SheetAsk {
  readonly id: number;
  readonly state: unknown;
}

/** The open confirms, the top one last, the open menu, the open sheet, and the id the next overlay gets. */
export interface State {
  readonly confirms: readonly Confirm[];
  readonly menu: Menu | null;
  readonly sheet: Sheet | null;
  readonly next: number;
}

export type Action =
  | { type: "asked"; ask: Ask }
  | { type: "answered"; id: number; yes: boolean }
  | { type: "menuOpened"; menu: MenuAsk }
  | { type: "menuClosed"; id: number }
  | { type: "chosen"; id: number; at: number }
  /** A redraw took the menu's anchor off the page; `anchor` is what is in its place, or null. */
  | { type: "moved"; id: number; anchor: Anchor | null }
  | { type: "sheetOpened"; sheet: SheetAsk }
  /** A message for the sheet `id`: from its view, its effects, or the page around it. */
  | { type: "sheetTold"; id: number; msg: unknown }
  /** Esc: the sheet closes with no effect. */
  | { type: "sheetClosed"; id: number };

/** The caller's callbacks, the focus going back and the anchor class are effects: `update` never calls them. */
export type Effect =
  | { type: "call"; fn: () => unknown }
  | { type: "focus"; back: Back }
  | { type: "anchor"; anchor: Anchor; on: boolean }
  | { type: "sheet"; sheet: Sheet; effect: unknown };

export const INIT: State = { confirms: [], menu: null, sheet: null, next: 0 };

const calls = (fn: (() => unknown) | null): Effect[] => (fn ? [{ type: "call", fn }] : []);
const anchors = (menu: MenuAsk, on: boolean): Effect[] =>
  menu.anchor && !menu.drawsMark ? [{ type: "anchor", anchor: menu.anchor, on }] : [];

/** What closing `menu` does: its opener loses the anchor class, the focus goes back (unless the next menu takes it), and then `onClose` runs. */
const menuCloses = (menu: Menu, back: boolean): Effect[] => [
  ...anchors(menu, false),
  ...(back && menu.back ? [{ type: "focus" as const, back: menu.back }] : []),
  ...calls(menu.onClose),
];

/** The open menu when it is `id`'s, else null: a stale close finds nothing. */
const menuOf = (state: State, id: number): Menu | null => (state.menu?.id === id ? state.menu : null);

/** The open sheet when it is `id`'s, else null. */
const sheetOf = (state: State, id: number): Sheet | null => (state.sheet?.id === id ? state.sheet : null);

/** The sheet's own effects, as the layer's: each runs with the sheet it came from. */
const sheetRuns = (sheet: Sheet, effects: readonly unknown[]): Effect[] => effects.map((effect) => ({ type: "sheet", sheet, effect }));

/** The focus back to where the sheet was opened from. */
const sheetBack = (sheet: Sheet): Effect[] => (sheet.back ? [{ type: "focus", back: sheet.back }] : []);

export function update(state: State, action: Action): Step<State, Effect> {
  switch (action.type) {
    case "asked": {
      // A confirm asked while a menu is open (z-index above it) takes its place, and the focus goes
      // back where the menu's would have: the menu had it.
      const menu = state.menu;
      const confirm = { ...action.ask, ...(menu ? { back: menu.back } : {}), id: state.next };
      const effects = menu ? menuCloses(menu, false) : [];
      return { state: { ...state, menu: null, confirms: [...state.confirms, confirm], next: state.next + 1 }, effects };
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
        ...calls(fn),
      ];
      return { state: { ...state, confirms }, effects };
    }
    case "menuOpened": {
      const menu = { ...action.menu, id: state.next };
      const effects = [...(state.menu ? menuCloses(state.menu, false) : []), ...anchors(menu, true)];
      return { state: { ...state, menu, next: state.next + 1 }, effects };
    }
    case "menuClosed": {
      const menu = menuOf(state, action.id);
      if (!menu) return { state, effects: [] };
      return { state: { ...state, menu: null }, effects: menuCloses(menu, true) };
    }
    case "chosen": {
      // The focus goes back before the item runs, so an item that moves it itself wins.
      const menu = menuOf(state, action.id);
      const item = menu?.entries[action.at];
      if (!menu || !item || item === "-" || item.disabled) return { state, effects: [] };
      return { state: { ...state, menu: null }, effects: [...menuCloses(menu, true), ...calls(item.fn)] };
    }
    case "moved": {
      const menu = menuOf(state, action.id);
      if (!menu) return { state, effects: [] };
      if (!action.anchor) return { state: { ...state, menu: null }, effects: menuCloses(menu, true) };
      const back = menu.back && { ...menu.back, opener: action.anchor };
      const moved = { ...menu, anchor: action.anchor, back };
      return { state: { ...state, menu: moved }, effects: [...anchors(menu, false), ...anchors(moved, true)] };
    }
    case "sheetOpened": {
      // In place of an open sheet, which closes as if by Esc; an open menu closes, as for a confirm.
      const sheet: Sheet = { ...action.sheet, id: state.next, state: action.sheet.init.state };
      const effects = [...(state.menu ? menuCloses(state.menu, false) : []), ...sheetRuns(sheet, action.sheet.init.effects)];
      return { state: { ...state, menu: null, sheet, next: state.next + 1 }, effects };
    }
    case "sheetTold": {
      const sheet = sheetOf(state, action.id);
      if (!sheet) return { state, effects: [] };
      const step = sheet.update(sheet.state, action.msg);
      if (step.state === null) return { state: { ...state, sheet: null }, effects: [...sheetBack(sheet), ...sheetRuns(sheet, step.effects)] };
      const next = step.state === sheet.state ? sheet : { ...sheet, state: step.state };
      return { state: next === sheet ? state : { ...state, sheet: next }, effects: sheetRuns(next, step.effects) };
    }
    case "sheetClosed": {
      const sheet = sheetOf(state, action.id);
      if (!sheet) return { state, effects: [] };
      return { state: { ...state, sheet: null }, effects: sheetBack(sheet) };
    }
  }
}

/** What Esc does: closes the menu, else answers the top confirm "no", else closes the sheet, or nothing when none is open. */
export function escape(state: State): Action | null {
  if (state.menu) return { type: "menuClosed", id: state.menu.id };
  const top = state.confirms.at(-1);
  if (top) return { type: "answered", id: top.id, yes: false };
  return state.sheet ? { type: "sheetClosed", id: state.sheet.id } : null;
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

function entry(menu: Menu, e: Entry, at: number): View<Action> {
  if (e === "-") return v("div", { class: "sep" });
  return v(
    "button",
    {
      type: "button",
      role: "menuitem",
      ...(e.cls ? { class: e.cls } : {}),
      disabled: e.disabled ? "disabled" : "enabled",
      ...(e.busy ? { "aria-busy": "true" as const } : {}),
      on: { click: { type: "chosen", id: menu.id, at } },
    },
    e.icon ? v("svg", { class: "i sm" }, v("use", { href: "#i-" + e.icon })) : null,
    e.label,
  );
}

// A bottom sheet on phones, over the scrim; from 600px up the CSS places it next to its anchor and
// hides the scrim. A click on the scrim is outside the menu: utsikt closes it. With nothing enabled
// in it, the menu itself has the focus.
function menuView(menu: Menu): View<Action>[] {
  const [title, line] = menu.head ?? [];
  return [
    v("div", { id: "menu-scrim", class: "menu-scrim" }),
    v(
      "div",
      {
        key: menu.id,
        id: "menu",
        class: "menu",
        role: "menu",
        tabindex: "-1",
        overlay: { kind: "menu", close: { type: "menuClosed", id: menu.id } },
      },
      title === undefined ? null : v("div", { class: "mh" }, v("div", { class: "t" }, title), line ? v("div", { class: "m" }, line) : null),
      menu.entries.map((e, at) => entry(menu, e, at)),
    ),
  ];
}

// The sheet under the confirms and the menu: a modal, so with a confirm over it, Tab stays in the
// confirm and the sheet gives no actions. Its scrim and its panel are the sheet's own view.
function sheetView(sheet: Sheet): View<Action> {
  const lift = (msg: unknown): Action => ({ type: "sheetTold", id: sheet.id, msg });
  return v(
    "div",
    { key: "sheet-" + sheet.id, "data-layer-sheet": "", overlay: { kind: "modal", close: { type: "sheetClosed", id: sheet.id } } },
    sheet.view(sheet.state, lift),
  );
}

export function view(state: State): View<Action>[] {
  return [
    ...(state.sheet ? [sheetView(state.sheet)] : []),
    ...state.confirms.map((c, i) => dialog(c, i === state.confirms.length - 1)),
    ...(state.menu ? menuView(state.menu) : []),
  ];
}

/** What the layer needs from around it, so that tests can supply it. */
export interface World extends RootWorld {
  /** The page's body: the focus on it is lost. */
  readonly body: unknown;
  /** Calls `changed` after each change of the page's elements, until the function it returns is called. */
  readonly watch: (changed: () => void) => () => void;
}

/** The layer, as core.js uses it. */
export interface Overlays {
  /** Opens a confirm on top. */
  readonly ask: (ask: Ask) => void;
  /** Opens a menu, in place of the open one. */
  readonly menu: (menu: MenuAsk) => void;
  /** Closes the open menu, if any. */
  readonly closeMenu: () => void;
  /** Opens a sheet, in place of the open one; what it gives tells that sheet, while it is open. */
  readonly sheet: <S, M, E>(sheet: SheetAsk<S, M, E>) => OpenSheet<M>;
}

/** An open sheet, as its opener holds it. */
export interface OpenSheet<M> {
  /** Gives the sheet a message; nothing once it closed. */
  readonly tell: (msg: M) => void;
  readonly isOpen: () => boolean;
}

/* ------------------------------------------------------------ the page's layer */

// The confirms, the menu and the sheet as the pages ask for them (out of core.js in #262 S5.8): one layer
// on #overlays, started by init().

let layer: Overlays | null = null;

const started = (): Overlays => {
  if (!layer) throw new Error("overlays.ts: an overlay asked for before init()");
  return layer;
};

/** An opener: what had the focus when an overlay opened, and gets it back. */
type Opener = Focusable & { closest?: (selector: string) => unknown };

// lists.js says what an opener's home is (the row it is in, the keyboard focus unit) and what follows an
// anchor a redraw replaced (setFocusHome).
let homeOf: (opener: Opener) => () => Focusable | null = () => () => null;
let anchorOf: (anchor: Anchor) => () => Anchor | null = (anchor) => () => (anchor.isConnected ? anchor : null);

/**
 * lists.js says what an opener's home is: `home(opener)` returns a function giving the row the opener is in (or
 * the one that replaced it), or null; and `follow(anchor)` one giving the anchor, or what replaced it, or null.
 */
export function setFocusHome(home: typeof homeOf, follow: typeof anchorOf): void {
  homeOf = home;
  anchorOf = follow;
}

const backOf = (opener: Opener | null): Back | null => (opener ? { opener, home: homeOf(opener) } : null);

const activeOpener = (): Opener | null => (document.activeElement as unknown as Opener | null) ?? null;

/**
 * Modal confirm, on top of any open one (each is answered on its own). Runs `fn` only on the OK
 * button. opts.onCancel runs when it closes any other way; opts.destructive: false drops the OK
 * button's warning colour (default: it keeps it). The focus goes back to the opener on close.
 */
export function confirmDlg(title: string, text: string, ok: string, fn: () => unknown, opts: { onCancel?: (() => unknown) | null; destructive?: boolean } = {}): void {
  started().ask({ title, text, ok, destructive: opts.destructive !== false, yes: fn, no: opts.onCancel || null, back: backOf(activeOpener()) });
}

/** A menu item as the pages give it: [icon, label, fn, cls?, disabled?, busy?] (icon may be null), or "-" for a separator. */
export type MenuItem = readonly [string | null, string, () => unknown, (string | null)?, boolean?, boolean?] | "-";

/**
 * Open the action menu (#menu) in place of any open one: a bottom sheet on phones, from 600px up placed by
 * the CSS next to `anchor`, which has the class `opening` while it is open (anchor may be null: then it
 * stays where the CSS puts it). A disabled item is shown dimmed and does nothing; a busy one is waiting for
 * its request, aria-busy. head: [title, subtitle?]. The first enabled item gets the focus (the menu itself
 * when none is enabled). opts.onClose runs once when the menu closes, however it closes; on a choice the
 * focus goes back to the opener's home first, then onClose runs, then the item's fn. When a redraw replaces
 * `anchor`, the menu moves to what is in its place, and closes when nothing is. opts.drawsMark: the anchor
 * draws `opening` itself (an utsikt view, from its state), and the layer leaves its class alone.
 */
export function openMenu(anchor: (Anchor & Opener) | null, items: readonly MenuItem[], head?: readonly string[] | null, opts: { onClose?: (() => unknown) | null; drawsMark?: boolean } = {}): void {
  const opener = anchor || activeOpener();
  started().menu({
    head: head || null,
    entries: items.map((it) => it === "-" ? it : { icon: it[0] || null, label: it[1], fn: it[2], cls: it[3] || null, disabled: !!it[4], busy: !!it[5] }),
    onClose: opts.onClose || null,
    back: backOf(opener),
    anchor: anchor || null,
    follow: anchor ? anchorOf(anchor) : null,
    drawsMark: !!opts.drawsMark,
  });
}

/** Close the open menu, if any. */
export const closeMenu = (): void => started().closeMenu();

/** Open a sheet (a modal with a state of its own, as narrow.js's filters sheet) in place of any open one, under every confirm and menu. */
export const openSheet = <S, M, E>(sheet: SheetAsk<S, M, E>): OpenSheet<M> => started().sheet(sheet);

/**
 * Start the layer on #overlays. core.js init() calls it first, before every feature module's init(): its
 * capture-phase Esc handler must be the first one registered, so that Esc closes the topmost overlay
 * (the menu, then the top confirm, then the sheet) and the player behind it stays.
 */
export function init(frames: RootWorld["frames"], report: RootWorld["report"]): void {
  layer = overlaysLayer(document.querySelector("#overlays") as unknown as HostElement, {
    doc: document as unknown as RootWorld["doc"],
    body: document.body,
    frames,
    report,
    watch: (changed) => {
      const seen = new MutationObserver(changed);
      seen.observe(document.body, { childList: true, subtree: true });
      return () => seen.disconnect();
    },
  });
}

/** Runs the overlay layer on `root`, for the page's whole life: it is never stopped. */
export function overlaysLayer(root: HostElement, world: World): Overlays {
  let current = INIT;
  let unwatch: (() => void) | null = null; // see watchFor
  const { dispatch } = mountRoot(root, {
    init: { state: INIT, effects: [] },
    update: (state: State, action: Action) => {
      const step = update(state, action);
      current = step.state;
      watchFor(current.menu);
      return step;
    },
    view,
  }, world, (effect) => {
    switch (effect.type) {
      case "call":
        effect.fn();
        break;
      case "focus": {
        const active = world.doc.activeElement as Parameters<typeof focusIsLost>[0];
        closeFocus(effect.back, active, world.body)?.focus({ preventScroll: true });
        break;
      }
      case "anchor":
        effect.anchor.classList.toggle("opening", effect.on);
        break;
      case "sheet": {
        const { id } = effect.sheet;
        effect.sheet.run(effect.effect, (msg) => dispatch({ type: "sheetTold", id, msg }));
        break;
      }
    }
  });
  // Capture phase, registered at core.js's init before every feature module's: it runs before every
  // other Esc handler. An Esc nothing here took goes on to the page.
  world.doc.addEventListener("keydown", (event) => {
    if ((event as KeyboardEvent).key !== "Escape") return;
    const action = escape(current);
    if (!action) return;
    dispatch(action);
    event.stopPropagation();
  }, { capture: true });
  // The page is watched only while a menu with an anchor is open. A change of it is seen before the
  // browser paints, so the menu is never drawn away from its anchor.
  function watchFor(menu: Menu | null): void {
    if (menu?.anchor && !unwatch) unwatch = world.watch(follow);
    if (!menu?.anchor && unwatch) {
      unwatch();
      unwatch = null;
    }
  }
  function follow(): void {
    const menu = current.menu;
    if (!menu?.anchor || menu.anchor.isConnected) return;
    const next = menu.follow?.() ?? null;
    dispatch({ type: "moved", id: menu.id, anchor: next?.isConnected ? next : null });
  }
  return {
    ask: (ask) => dispatch({ type: "asked", ask }),
    menu: (menu) => dispatch({ type: "menuOpened", menu }),
    closeMenu: () => {
      if (current.menu) dispatch({ type: "menuClosed", id: current.menu.id });
    },
    sheet: (sheet) => {
      dispatch({ type: "sheetOpened", sheet });
      // `update` ran: the id is the open sheet's, unless an update threw (reported).
      const id = current.sheet?.id ?? -1;
      return {
        tell: (msg) => dispatch({ type: "sheetTold", id, msg }),
        isOpen: () => current.sheet?.id === id,
      };
    },
  };
}
