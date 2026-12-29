// Up next on utsikt (#274, ADR-068, ADR-071, ADR-072): a list of the one track list model
// (trackListView.ts) with two views. The full player's `[data-queue]` panels (S1) and the `#/queue` view
// (S2) are each a root of it, with its own UI state and its own view function (panelView, queueView).
// What is Up next's own is here: the queue edits (Remove, Move to next, a move), Clear and its confirm,
// Now playing, the count and the filter bar. The model's `moved` (a drop, an Alt-move, a menu's step)
// and `quick` (a swipe to the left) become Up next edits here, and its menu gets Up next's items.
//
// Every edit goes through actions.editQueue(expect, next, label): `expect` is the Up next the rows were
// drawn from (a menu's, the one it was opened on), and `next` is made by index (logic.js), since a track
// may be queued twice. queue.js feeds every mounted root from one snapshot of the store on the player,
// queue, tracks, notation and marks events, and Clear's clicks.
//
// The view narrows; a panel's dispatch type cannot carry a narrowing. While narrowed, reordering is off.
import { type Dispatch, type Step } from "./ui/app.js";
import { type View, viewsOf } from "./ui/view.js";
import { note, sleeve } from "./listViews.js";
import { plural } from "./format.js";
import { isIdle, moveToNext, removeAt, reorder, trackTitle } from "./logic.js";
import { reorderAllowed } from "./trackListLogic.js";
import { audibleRecording } from "./recordingsLogic.js";
import type { ColAct, SortAct } from "./columnHead.js";
import type { TrackIn } from "./trackRow.js";
import {
  type ListBaseAction,
  type ListEffect,
  listInitial,
  type ListKind,
  type ListSource,
  type ListState,
  listUpdate,
  listView,
  type ListWorld,
  type MenuEntry as ListMenuEntry,
  mountList,
  moveEntries,
  type Narrow,
  type NarrowAction,
  narrowed,
  REORDER_HINT,
  type RowNode,
  trackAt,
} from "./trackListView.js";

export { narrowOf, type Narrow } from "./trackListView.js";

/** The list's preset (trackListLogic.js) and the key its column widths are kept under. */
export const LIST_ID = "queue";
/** Over this many songs, Clear asks first. */
export const CLEAR_ASKS_OVER = 5;

/** Up next as a list: its own order, which reorders; a swipe to the left removes the row (the `quick` effect). */
const kind = (scrolls: ListKind["scrolls"]): ListKind =>
  Object.freeze<ListKind>({
    listId: LIST_ID,
    sub: "artist",
    number: "none",
    end: "none",
    markCurrent: false,
    quick: { label: "Remove", icon: "trash", dir: "left", does: "owner" },
    order: { kind: "own", reorder: true },
    scrolls,
    previews: false,
    tool: null,
  });
/** The panel's list scrolls itself, in the height the panel leaves it (panelView); the view's with the page. */
const KINDS: Readonly<Record<Place, ListKind>> = { panel: kind("self"), view: kind("page") };

/** What the panel reads from the store: queue.js reads it on each event. Its items are Up next, as the store has it. */
export type Synced = Omit<ListSource, "items"> & { readonly items: readonly string[] };

/** Where a root of Up next is drawn: a full player's panel, or the `#/queue` view. */
export type Place = "panel" | "view";

export type State = ListState & {
  /** Up next: the hashes queued, in order. */
  readonly items: readonly string[];
  /** Up next's rows are a track's each: it holds no unavailable line. */
  readonly rows: readonly TrackIn[];
  readonly place: Place;
  /** The track whose cover failed to load in Now playing: its placeholder is drawn. */
  readonly nowCoverFailed: string | null;
};

/** A move in a row's menu: an Up next edit, as data. */
export type MenuEntry = ListMenuEntry<Action>;

/** What the view's root is given and gives, beyond a panel's: the narrowing, the header, Now playing's cover. */
export type ViewAction =
  | Action
  | ColAct
  /** The header's sort, which Up next, in its own order, never draws. */
  | SortAct
  | NarrowAction
  /** The filter bar's Show all. */
  | { readonly type: "show-all" }
  | { readonly type: "now-cover-failed"; readonly hash: string };

/** What a panel's root is given: no narrowing. */
export type PanelAction = Action;

export type Action =
  | ListBaseAction
  /** Clear was pressed, with Up next as it is then. */
  | { readonly type: "clear"; readonly queue: readonly string[] }
  | { readonly type: "clear-confirmed"; readonly queue: readonly string[] }
  /** The edits of a row's menu, on the Up next (`expect`) it was opened on. */
  | { readonly type: "remove"; readonly expect: readonly string[]; readonly at: number }
  | { readonly type: "move-to-next"; readonly expect: readonly string[]; readonly at: number };

/** What the panel asks of the world: Up next edits, the confirm, Show all, and the list's own. */
export type Effect =
  | { readonly type: "edit"; readonly expect: readonly string[]; readonly next: readonly string[]; readonly label: string }
  | { readonly type: "confirm"; readonly title: string; readonly text: string; readonly ok: string; readonly yes: Action }
  /** Clear the view's search and filters. */
  | { readonly type: "show-all" }
  | Exclude<ListEffect<Action>, { readonly type: "moved" | "quick" }>;

/** A root of Up next drawn at `place`, its rows as high as the root font size `rem` (px) makes them. */
export function initial(synced: Synced, widths: Readonly<Record<string, number>>, place: Place, rem: number): Step<State, Effect> {
  const list = listInitial(synced, widths, KINDS[place], rem) as ListState & Pick<State, "items" | "rows">;
  return { state: { ...list, place, nowCoverFailed: null }, effects: [] };
}

const doing = (state: State, ...effects: Effect[]): Step<State, Effect> => ({ state, effects });

const titleAt = (s: State, queue: readonly string[], at: number) => trackTitle(trackAt(s, queue, at));

/** The edits of the row at `at` of `queue`, each with the sentence its Undo toast says. */
const removeEdit = (s: State, queue: readonly string[], at: number): Edit => ({
  type: "edit",
  expect: queue,
  next: removeAt(queue.slice(), at),
  label: 'Removed "' + titleAt(s, queue, at) + '"',
});
const moveEdit = (s: State, queue: readonly string[], from: number, to: number): Edit => ({
  type: "edit",
  expect: queue,
  next: reorder(queue.slice(), from, to),
  label: 'Moved "' + titleAt(s, queue, from) + '"',
});

/** What Clear asks before it clears `count` songs, or null when it clears at once. */
export function clearAsk(count: number): { readonly title: string; readonly text: string; readonly ok: string } | null {
  if (count <= CLEAR_ASKS_OVER) return null;
  return { title: "Clear Up next?", text: "This removes " + plural(count, "song") + " from Up next.", ok: "Clear" };
}

/** An Up next edit, and the sentence its Undo toast says. */
export type Edit = Extract<Effect, { readonly type: "edit" }>;

/** The edit that clears `queue`: the panels' Clear and the queue view's (queue.js). */
export const clearEdit = (queue: readonly string[]): Edit => ({ type: "edit", expect: queue, next: [], label: "Cleared Up next" });

/** The Up next edits a row's menu offers, after the track's own items: Move to next, Remove, and the moves a step up or down. */
export function menuEntries(queue: readonly string[], at: number, filtered: boolean): MenuEntry[] {
  const expect = queue;
  return [
    ...(at > 0 ? [{ icon: "next-up", label: "Move to next", act: { type: "move-to-next", expect, at } as const }] : []),
    { icon: "trash", label: "Remove from Up next", act: { type: "remove", expect, at } },
    ...moveEntries(queue, at, reorderAllowed({ count: queue.length, filtered })),
  ];
}

/**
 * The list's effect `e` as Up next has it: a move is an Up next edit, a swipe's quick action removes its
 * row, and a menu holds Up next's items.
 */
function owned(s: State, e: ListEffect): Effect {
  switch (e.type) {
    case "moved": // a move of Up next's rows: its items are hashes
      return moveEdit(s, e.expect as readonly string[], e.from, e.to);
    case "quick":
      return removeEdit(s, s.items, e.at);
    case "menu":
      return { ...e, extra: menuEntries(s.items, e.at, narrowed(s)) };
  }
  return e;
}

/** What `action` makes of `state`: Up next's own actions here, every other one the list model's. */
export function update(state: State, action: ViewAction): Step<State, Effect> {
  switch (action.type) {
    case "show-all":
      return doing(state, { type: "show-all" });
    case "now-cover-failed":
      return doing(state.nowCoverFailed === action.hash ? state : { ...state, nowCoverFailed: action.hash });
    case "clear": {
      const queue = action.queue;
      if (!queue.length) return doing(state);
      const ask = clearAsk(queue.length);
      return ask ? doing(state, { type: "confirm", ...ask, yes: { type: "clear-confirmed", queue } }) : doing(state, clearEdit(queue));
    }
    case "clear-confirmed":
      return doing(state, clearEdit(action.queue));
    case "remove":
      return doing(state, removeEdit(state, action.expect, action.at));
    case "move-to-next":
      return doing(state, {
        type: "edit",
        expect: action.expect,
        next: moveToNext(action.expect.slice(), action.at),
        label: 'Moved "' + titleAt(state, action.expect, action.at) + '" to next',
      });
  }
  const step = listUpdate(state, action);
  return { state: step.state, effects: step.effects.map((e) => owned(state, e)) };
}

/* ------------------------------------------------------------ the view */

const v = viewsOf<ViewAction>();

/** How many songs Up next holds: Ready while nothing plays, Next while something does. */
function countLabel(s: State): View<ViewAction> {
  const n = s.items.length;
  return v("div", { class: "q-label" }, (isIdle(s.player) && n ? "Ready · " : "Next · ") + plural(n, "song"));
}

const nothingQueued = () => note<ViewAction>("Nothing queued", "Open any track and choose Queue next or Queue last.");

/**
 * A full player's Up next: its count, then its list in the height left under it, whose rows scroll in
 * their own `ul`, with the list's foot under them (app.css `.q-body`). The box is drawn here, since the
 * panel's root, [data-queue], is display:contents.
 */
export function panelView(s: State): View<ViewAction>[] {
  return [v("div", { class: "q-body" }, countLabel(s), s.items.length ? listView<ViewAction>(s) : nothingQueued())];
}

/** What plays, above the view's Up next, while something does. */
function nowPlaying(s: State): View<ViewAction>[] {
  const hash = s.player.now;
  if (isIdle(s.player) || !hash) return [];
  // A recording is named as the bar names it (recordingsLogic's audibleRecording); a track by the catalogue.
  const rec = audibleRecording(s.player);
  const t = rec ? null : (s.tracks.get(hash) ?? null);
  const shown = rec
    ? { title: rec.title, artist: rec.says, art: rec.title, cover_url: rec.cover_url }
    : { title: trackTitle(t), artist: t?.artist ?? "", art: t ? t.album || t.title || "?" : "?", cover_url: t?.cover_url ?? null };
  const cover = shown.cover_url && s.nowCoverFailed !== hash ? { src: shown.cover_url, failed: { type: "now-cover-failed", hash } as const } : null;
  return [
    v("div", { class: "q-label" }, "Now playing"),
    v(
      "div",
      { class: "qnow" },
      sleeve<ViewAction>(shown.art, cover),
      v("div", {}, v("div", { class: "t" }, shown.title), v("div", { class: "m" }, shown.artist)),
      v("span", { class: "eq", "aria-hidden": "true" }, v("i", {}), v("i", {}), v("i", {})),
    ),
  ];
}

/** The bar that says the view is narrowed, how much it shows, why reordering is off, and clears it. */
function filterBar(s: State): View<ViewAction> {
  return v(
    "div",
    { class: "qfilter", role: "status" },
    v(
      "div",
      { class: "msg" },
      "Showing " + s.matched + " of " + s.items.length + " · filtered",
      v("span", { class: "sub" }, s.narrow.kind === "failed" ? "Search failed, nothing shown" : REORDER_HINT),
    ),
    v("button", { type: "button", class: "btn ghost", on: { click: { type: "show-all" } } }, "Show all"),
  );
}

/** The `#/queue` view's Up next: Now playing, the count, the filter bar while narrowed, and the rows it shows. */
export function queueView(s: State): View<ViewAction>[] {
  const head = [...nowPlaying(s), countLabel(s)];
  if (!s.items.length) return [...head, nothingQueued()];
  return [...head, ...(narrowed(s) ? [filterBar(s)] : []), ...(s.matched ? [listView<ViewAction>(s)] : [])];
}

/* ------------------------------------------------------------ the effects */

/** What a row's track, the menu and Up next's edits do, outside the panel: core.js's actions and lists.js's menu and editor. */
export interface Node extends RowNode {
  readonly edit: (expect: readonly string[], next: readonly string[], label: string) => Promise<unknown>;
}

/** What a root needs from around it, so that tests can supply it. */
export interface World extends ListWorld {
  /** Asks `title` with `text`, and calls `yes` on `ok`: overlays.ts confirmDlg. */
  readonly confirm: (title: string, text: string, ok: string, yes: () => unknown) => unknown;
  readonly node: Node;
}

/** What the view needs beyond a panel: Show all clears its search and filters (narrow.js clearNarrowing). */
export interface ViewWorld extends World {
  readonly clearNarrowing: () => void;
}

/** Runs a root of Up next on `box` from `synced`, drawn by `view`: Up next's effects here, the list's in the model. */
function mounted(
  box: HTMLElement,
  synced: Synced,
  widths: Readonly<Record<string, number>>,
  world: World & { readonly clearNarrowing?: () => void },
  place: Place,
  view: (s: State) => View<ViewAction>[],
): { dispatch: Dispatch<ViewAction>; stop: () => void } {
  return mountList<State, ViewAction, Effect>(box, { init: initial(synced, widths, place, world.remPx()), update, view }, world, (effect, act) => {
    switch (effect.type) {
      case "edit":
        world.node.edit(effect.expect, effect.next, effect.label).catch(world.report);
        return null;
      case "confirm": {
        const { yes } = effect;
        world.confirm(effect.title, effect.text, effect.ok, () => act(yes));
        return null;
      }
      case "show-all":
        if (world.clearNarrowing) world.clearNarrowing();
        else world.report(new Error("Up next: Show all in a root that narrows nothing"));
        return null;
    }
    return effect;
  });
}

/** Runs a full player's panel on `box` from `synced`; feed it with the dispatch it returns. */
export function upNextPanel(box: HTMLElement, synced: Synced, widths: Readonly<Record<string, number>>, world: World): Dispatch<PanelAction> {
  return mounted(box, synced, widths, world, "panel", panelView).dispatch;
}

/** Runs the `#/queue` view on `box` from `synced`; feed it with the dispatch it returns, and stop it as the route ends. */
export function upNextView(
  box: HTMLElement,
  synced: Synced,
  widths: Readonly<Record<string, number>>,
  world: ViewWorld,
): { dispatch: Dispatch<ViewAction>; stop: () => void } {
  return mounted(box, synced, widths, world, "view", queueView);
}
