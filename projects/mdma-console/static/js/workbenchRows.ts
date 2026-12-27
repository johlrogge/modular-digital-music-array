// The playlist workbench's panes on utsikt (#274 S4, ADR-072): what is the workbench's own in each pane's
// root, as upNext.ts is Up next's. Each pane is a root of the track list model (trackListView.ts) under
// rowPane.ts `narrowedRows`; the page (workbench.js) keeps its edits, the insertion cursor (ADR-062) and
// Undo/Redo, and the roots reach them through their effects, as data, never callbacks (WorkbenchWorld).
//
// The library pane (S4.2): the whole catalogue in the store's sort, with the sorting header. Its rows are
// preview rows (ListKind.previews: a click previews, and pauses or resumes the previewing row; P; and
// Shift+Up/Down previews the next track row). Three ways add the row's track at the cursor's gap: the Add
// tool button, a swipe to the right, and the menu's first item, "Add to playlist" (primary), which names
// the track the menu was opened on. The playlist pane follows in S4.3.
import { type Step } from "./ui/app.js";
import { type ListEffect, type ListKind, type ListWorld, type MenuEntry, trackAt } from "./trackListView.js";
import { type Action, mountOwned, type PaneMount, type State, update } from "./rowPane.js";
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
  tool: { icon: "plus", label: "Add" },
});

/**
 * What the library pane's root takes: the pane's actions, and its menu's Add of `track`, the one the menu
 * was opened on: the sorted rows may move under an open menu (a catalogue reload, an import, Set energy),
 * so it names the track, never a row's index.
 */
export type LibAction = Action | { readonly type: "add-track"; readonly track: ApiTrack };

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
    return [e as LibEffect];
  });
  return { state: step.state, effects };
}

/** What the workbench's roots reach on the page: its edits of the playlist (workbench.js). */
export interface WorkbenchWorld extends ListWorld {
  readonly playlist: {
    /** Adds `track` at the insertion cursor's gap (ADR-062). */
    readonly add: (track: ApiTrack) => unknown;
  };
}

/** The library pane's mount, for rowPane.ts: its root on the page's `playlist`, which takes its adds. */
export function libraryMount(playlist: WorkbenchWorld["playlist"]): PaneMount {
  return (box, source, none, kind, world) => {
    const wb: WorkbenchWorld = { ...world, playlist };
    return mountOwned<LibAction, LibEffect>(box, source, none, kind, wb, libUpdate, (effect) => {
      if (effect.type !== "add") return effect;
      wb.playlist.add(effect.track);
      return null;
    });
  };
}
