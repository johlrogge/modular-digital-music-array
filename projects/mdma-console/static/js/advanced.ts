// Settings > Advanced, on utsikt (ADR-068): a note and a link to the page of its own (/admin) where service
// mode and reboot live, which comes back here. Nothing on this page changes: no action, no effect, the
// one view; the loop is there for the draw and for `report`, like every page on utsikt.
import { start, type Step } from "./ui/app.js";
import { type HostDocument, type HostElement, renderer } from "./ui/reconcile.js";
import { type Frames } from "./ui/frame.js";
import { pageFrames } from "./pageFrames.js";
import { type View, viewsOf } from "./ui/view.js";
import { reportFault } from "./core.js";
import { settingsPage } from "./lists.js";
import { glyph } from "./listViews.js";

export type State = null;

/** Nothing happens on the page. */
export type Action = never;

/** Nothing is run. */
export type Effect = never;

export const init: Step<State, Effect> = { state: null, effects: [] };

export function update(state: State, _action: Action): Step<State, Effect> {
  return { state, effects: [] };
}

const v = viewsOf<Action>();

export function view(_state: State): View<Action>[] {
  return [
    v(
      "div",
      { class: "section" },
      v("p", { class: "sub" }, "Service mode and rebooting the node. Music stops while the node restarts."),
      v("a", { class: "btn", href: "/admin" }, "Open the admin page", glyph<Action>("right", "i sm")),
    ),
  ];
}

/** What the page runs against; tests supply their own. */
export interface World {
  readonly doc: HostDocument;
  /** The page's frame queue (pageFrames.ts): the renderer's frames, and when the app draws. */
  readonly frames: Frames;
  /** Gets what a view or draw threw. */
  readonly report: (error: unknown) => void;
}

/** Runs the page on `body`. */
export function advancedPage(body: HostElement, world: World): void {
  start({ init, update, view }, {
    mount: (dispatch) => renderer(body, world.doc, dispatch, { frames: world.frames }),
    schedule: world.frames.draw,
    report: world.report,
    run() {},
  });
}

/** The page at #/settings/advanced. */
export function viewAdvanced(root: HTMLElement): void {
  advancedPage(settingsPage(root, "Advanced", []), {
    doc: document,
    frames: pageFrames,
    report: reportFault,
  });
}
