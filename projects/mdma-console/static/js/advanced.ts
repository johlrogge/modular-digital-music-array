// Settings > Advanced, on utsikt (ADR-068): a note and a link to the page of its own (/admin) where service
// mode and reboot live, which comes back here. Nothing on this page changes: no action, no effect, the
// one view; the loop is there for the draw and for `report`, like every page on utsikt.
import { type Step } from "./ui/app.js";
import { type HostElement } from "./ui/reconcile.js";
import { pageFrames } from "./pageFrames.js";
import { mountRoot, type RootWorld } from "./pageRoots.js";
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
export type World = RootWorld;

/** Runs the page on `body`, until the returned function is called. */
export function advancedPage(body: HostElement, world: World): () => void {
  return mountRoot(body, { init, update, view }, world, () => {}).stop;
}

/** The page at #/settings/advanced; the router calls what it returns when the page is left. */
export function viewAdvanced(root: HTMLElement): () => void {
  return advancedPage(settingsPage(root, "Advanced", []), {
    doc: document,
    frames: pageFrames,
    report: reportFault,
  });
}
