// The playlist workbench's panes on utsikt (#274 S4, ADR-072): what is the workbench's own in each pane's
// root, as upNext.ts is Up next's. Each pane is a root of the track list model (trackListView.ts) under
// rowPane.ts `narrowedRows`; the page (workbench.js) keeps its edits, the insertion cursor (ADR-062) and
// Undo/Redo, and the roots reach them through their effects, as data, never callbacks (WorkbenchWorld).
//
// The library pane (S4.2): the whole catalogue in the store's sort, with the sorting header. Its rows are
// preview rows (ListKind.previews: a click previews, and pauses or resumes the previewing row; P; and
// Shift+Up/Down previews the next track row). Three ways add the row's track at the cursor's gap: the Add
// tool button, a swipe to the right, and the menu's first item, "Add to playlist" (primary), which names
// the track the menu was opened on.
//
// The playlist pane (S4.3): the playlist in its own order, with line numbers and its unavailable lines in
// place, and preview rows too. It reorders (the handle, Alt+Up/Down, the menu's Move up and Move down), but
// not while narrowed. Remove is its tool: the end button on every line, an unavailable one too, which then
// takes the focus; Delete or Backspace; and the menu's "Remove from playlist (Del)". A swipe to the right
// queues the track last. The insertion cursor is the page's: the root holds the copy it is fed (`cursor`),
// draws its marker, and turns the focus landing on a row, a step up past the first row (or back down) and
// Esc into the page's cursor, by cursorLogic.js's rules.
import { type Step } from "./ui/app.js";
import { type Tagged } from "./ui/view.js";
import { atOfKey, firstStop, type Insertion, type ListEffect, type ListItem, type ListKind, type ListWorld, type MenuEntry, trackAt } from "./trackListView.js";
import { type Action, mountOwned, type PaneMount, type PaneOwner, type State, update } from "./rowPane.js";
import { type Cursor, endCursor, escapeCursor, followFocus, stepCursor } from "./cursorLogic.js";
import type { ApiTrack } from "../../types/api.d.ts";

/** The library pane: sorted, preview rows, an Add tool, and a swipe to the right that adds. */
export const LIB_KIND: ListKind = Object.freeze<ListKind>({
  listId: "wb-lib",
  sub: "artist",
  number: "none",
  end: "none",
  markCurrent: true,
  quick: { label: "Add", icon: "plus", dir: "right", does: "owner" },
  order: { kind: "sorted" },
  scrolls: "page",
  previews: true,
  tool: { icon: "plus", label: "Add", key: null, lines: false },
});

/** The library pane's own action: its menu's Add of `track`, the one the menu was opened on. */
export type LibOwn = { readonly type: "add-track"; readonly track: ApiTrack };

/**
 * What the library pane's root takes: the pane's actions, and its menu's Add of `track`, the one the menu
 * was opened on: the sorted rows may move under an open menu (a catalogue reload, an import, Set energy),
 * so it names the track, never a row's index.
 */
export type LibAction = Action | LibOwn;

/** What the library pane asks: an add of `track` at the cursor, and the list's own effects. */
export type LibEffect =
  | { readonly type: "add"; readonly track: ApiTrack }
  | Exclude<ListEffect<LibAction>, { readonly type: "tool" | "quick" }>;

/** The menu's Add of `track`: first, and its primary item. */
const addEntry = (track: ApiTrack): MenuEntry<LibAction> => ({ icon: "plus", label: "Add to playlist", act: { type: "add-track", track }, primary: true });

/** The add of the track of the row at `at`, or none for a row an earlier action took away. */
function addAt(s: State, at: number): LibEffect[] {
  const track = at >= 0 && at < s.items.length ? trackAt(s, s.items, at) : null;
  return track ? [{ type: "add", track }] : [];
}

/**
 * What `action` makes of the library pane: its tool and its swipe add their row's track (resolved as they
 * happen), its menu's Add the track it was opened on; the rest is the pane's.
 */
export function libUpdate(state: State, action: LibAction): Step<State, LibEffect> {
  if (action.type === "add-track") return { state, effects: [{ type: "add", track: action.track }] };
  const step = update(state, action);
  const effects = step.effects.flatMap((e): LibEffect[] => {
    switch (e.type) {
      case "tool":
      case "quick":
        return addAt(step.state, e.at);
      case "menu":
        return [{ ...e, extra: [addEntry(e.track), ...e.extra] }];
    }
    return [e];
  });
  return { state: step.state, effects };
}

/* ------------------------------------------------------------ the playlist pane */

/** The playlist pane: its own order, which reorders, with line numbers, preview rows, Remove (and Delete) on every line, and a swipe that queues last. */
export const PL_KIND: ListKind = Object.freeze<ListKind>({
  listId: "wb-pl",
  sub: "artist",
  number: "line",
  end: "none",
  markCurrent: true,
  quick: { label: "Queue last", icon: "plus", dir: "right", does: "queue-last" },
  order: { kind: "own", reorder: true },
  scrolls: "page",
  previews: true,
  tool: { icon: "trash", label: "Remove", key: "Delete", lines: true },
});

/**
 * The playlist pane's state: the pane's, the copy of the page's insertion cursor it was fed, and the focus ask
 * (ListState.asked) whose row takes the focus without moving the cursor (`kept`: Undo and Redo put back a cursor
 * of their own), or null.
 */
export type PlState = State & { readonly cursor: Cursor; readonly kept: number | null };

/**
 * The playlist pane's own actions: the page's cursor, fed on each change of it; the focus put back after an edit
 * on the first line shown at `at` or after it, which selects that line (`follow`) or keeps the cursor, with whether
 * the focus is on a line's row itself as it is asked (`onRow`, not on a button in it); and its menu's Remove of the
 * line at `at` of the items it was opened on (`expect`), which a new snapshot under the open menu makes stale.
 */
export type PlOwn =
  | { readonly type: "cursor"; readonly cursor: Cursor }
  | { readonly type: "refocus"; readonly at: number; readonly follow: boolean; readonly onRow: boolean }
  | { readonly type: "remove-line"; readonly expect: readonly ListItem[]; readonly at: number };

export type PlAction = Action | PlOwn;

/** What the playlist pane asks of the page: a Remove, a Move, the cursor moved (`announce`: say where adds go), and the list's own effects. */
export type PlEffect =
  | { readonly type: "remove"; readonly at: number }
  | { readonly type: "move"; readonly from: number; readonly to: number }
  | { readonly type: "cursor"; readonly cursor: Cursor; readonly announce: boolean }
  | Exclude<ListEffect<PlAction>, { readonly type: "tool" | "moved" }>;

/** The marker the cursor draws: before the item at its gap, or after the last while nothing is selected. */
const insertionOf = (cursor: Cursor): Insertion => (cursor.gap === null ? "end" : cursor.gap);

/** `state` holding `cursor`, its marker drawn there. */
function withCursor(state: PlState, cursor: Cursor): PlState {
  const step = update(state, { type: "insertion", at: insertionOf(cursor) });
  return step.state.cursor === cursor ? step.state : { ...step.state, cursor };
}

/** The menu's Remove of the line at `at`. */
const removeEntry = (items: readonly ListItem[], at: number): MenuEntry<PlAction> => ({ icon: "trash", label: "Remove from playlist (Del)", act: { type: "remove-line", expect: items, at } });

/** The list's effect `e`, from `s`, as the playlist pane has it: its tool removes, a move of the items it was made on moves, and its menu has Remove. */
function plOwned(s: PlState, e: ListEffect): PlEffect[] {
  switch (e.type) {
    case "tool":
      return [{ type: "remove", at: e.at }];
    case "moved":
      return e.expect === s.items ? [{ type: "move", from: e.from, to: e.to }] : [];
    case "menu":
      return [{ ...e, extra: [removeEntry(s.items, e.at), ...e.extra] }];
  }
  return [e];
}

/** The cursor at `next` in `state`, and the page told (ADR-062 §2's rules are cursorLogic.js's). */
const moved = (state: PlState, next: Cursor, announce: boolean, effects: PlEffect[] = []): Step<PlState, PlEffect> => ({
  state: withCursor(state, next),
  effects: [...effects, { type: "cursor", cursor: next, announce }],
});

/**
 * What `action` makes of the playlist pane. The cursor follows the focus: a row that takes it is selected.
 * A step up from the first row that takes the focus puts the cursor before it, and a step down from there
 * selects it again; the focus stays, so the step is taken here. Esc lets go of the row, and the cursor
 * returns to the end. Only a move that isn't the focus's is read out (`announce`). The focus put back after an
 * edit selects the line it lands on, as any focus does, but after Undo or Redo (`refocus` without `follow`),
 * whose cursor is the one saved with the edit.
 */
export function plUpdate(state: PlState, action: PlAction): Step<PlState, PlEffect> {
  switch (action.type) {
    case "cursor":
      return { state: withCursor(state, action.cursor), effects: [] };
    case "refocus": {
      // The line it lands on is selected now: one that has the focus already (a moved line) takes no new focus.
      const step = update(state, { type: "focus-at", at: action.at, ask: true });
      const landed = step.state.asked === state.asked || step.state.stepped === null ? -1 : atOfKey(step.state, step.state.stepped);
      if (action.follow && landed >= 0) return moved({ ...step.state, kept: null }, followFocus(state.cursor, landed), false);
      // The hold waits for the asked line's focus event; a row that has the focus already and stays the Tab stop
      // keeps its node, so its focus() gives none, and a hold would swallow the next Tab onto it instead.
      const stays = action.onRow && step.state.stepped !== null && step.state.stepped === state.tabStop;
      return { state: { ...step.state, kept: action.follow || stays ? null : step.state.asked }, effects: [] };
    }
    case "remove-line":
      return { state, effects: action.expect === state.items ? [{ type: "remove", at: action.at }] : [] };
    case "row-step": {
      const dir = action.by;
      const first = dir === 1 || dir === -1 ? firstStop(state) : null;
      const next = first === null ? null : stepCursor(state.cursor, dir as 1 | -1, [{ at: first }], atOfKey(state, action.key));
      if (next) return moved(state, next, next.selected === null);
      break;
    }
  }
  const step = update(state, action);
  const effects = step.effects.flatMap((e) => plOwned(state, e));
  if (action.type === "row-focus") {
    // The row a kept refocus asked for takes the focus and leaves the cursor as it is, once.
    const kept = state.kept !== null && state.kept === state.asked && state.stepped === action.key;
    const next = state.kept === null ? step.state : { ...step.state, kept: null };
    const at = atOfKey(state, action.key);
    if (!kept && at >= 0) return moved(next, followFocus(state.cursor, at), false, effects);
    return { state: next, effects };
  }
  if (action.type === "row-key" && action.act.type === "let-go") return moved(step.state, escapeCursor(state.cursor), true, effects);
  return { state: step.state, effects };
}

/* ------------------------------------------------------------ the page's side */

/** What the workbench's roots reach on the page: its edits of the playlist and its cursor (workbench.js). */
export interface WorkbenchWorld extends ListWorld {
  readonly playlist: {
    /** Adds `track` at the insertion cursor's gap (ADR-062). */
    readonly add: (track: ApiTrack) => unknown;
    /** Removes the line at `at`. */
    readonly remove: (at: number) => unknown;
    /** Moves the line at `from` to `to`. */
    readonly move: (from: number, to: number) => unknown;
    /** The insertion cursor is `next` now; `announce`: the status line says where adds go. */
    readonly cursor: (next: Cursor, announce: boolean) => unknown;
  };
}

/** A pane's mount, for rowPane.ts: its root, run by the owner `owner` makes on the page's world (WorkbenchWorld). */
function workbenchMount<S extends State, X extends Tagged, E>(playlist: WorkbenchWorld["playlist"], owner: (wb: WorkbenchWorld) => PaneOwner<S, X, E>): PaneMount<X> {
  return (box, source, none, kind, world) => {
    const wb: WorkbenchWorld = { ...world, playlist };
    return mountOwned<S, X, E>(box, source, none, kind, wb, owner(wb));
  };
}

/** The library pane's mount: its root on the page's `playlist`, which takes its adds. */
export const libraryMount = (playlist: WorkbenchWorld["playlist"]): PaneMount<LibOwn> =>
  workbenchMount<State, LibOwn, LibEffect>(playlist, (wb) => ({
    init: (s) => s,
    update: libUpdate,
    run: (effect) => {
      if (effect.type !== "add") return effect;
      wb.playlist.add(effect.track);
      return null;
    },
  }));

/** The playlist pane's mount: its root on the page's `playlist`, which takes its edits and cursor; `cursor()`, the cursor as it mounts. */
export const playlistMount = (playlist: WorkbenchWorld["playlist"], cursor: () => Cursor): PaneMount<PlOwn> =>
  workbenchMount<PlState, PlOwn, PlEffect>(playlist, (wb) => ({
    init: (s) => withCursor({ ...s, cursor: endCursor(), kept: null }, cursor()),
    update: plUpdate,
    run: (effect) => {
      switch (effect.type) {
        case "remove":
          wb.playlist.remove(effect.at);
          return null;
        case "move":
          wb.playlist.move(effect.from, effect.to);
          return null;
        case "cursor":
          wb.playlist.cursor(effect.cursor, effect.announce);
          return null;
      }
      return effect;
    },
  }));
