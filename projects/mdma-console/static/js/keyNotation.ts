// Settings > Key notation, on utsikt (ADR-068): a state, a pure update, a pure view. Storing the choice
// is an effect, as data; `keyNotationPage` runs it.
import { start, type Step } from "./ui/app.js";
import { type HostDocument, type HostElement, renderer } from "./ui/reconcile.js";
import { type Frames } from "./ui/frame.js";
import { pageFrames } from "./pageFrames.js";
import type { View } from "./ui/view.js";
import { getKeyNotation, h, KEY_NOTATIONS, type KeyNotation, reportFault, setKeyNotation } from "./core.js";
import { SETTINGS_LINK } from "./links.js";
import { pageHead } from "./lists.js";
import { segmentedView } from "./listViews.js";

export interface State {
  readonly current: KeyNotation;
}

export type Action = { type: "chosen"; notation: KeyNotation };

export type Effect = { type: "store"; notation: KeyNotation };

export function update(state: State, action: Action): Step<State, Effect> {
  switch (action.type) {
    case "chosen":
      if (action.notation === state.current) return { state, effects: [] };
      return { state: { current: action.notation }, effects: [{ type: "store", notation: action.notation }] };
  }
}

export function view(state: State): View<Action>[] {
  return [segmentedView<Action, KeyNotation>("Key notation", KEY_NOTATIONS, state.current, (notation) => ({ type: "chosen", notation }))];
}

/** What the page runs against; tests supply their own. */
export interface World {
  readonly doc: HostDocument;
  /** The page's frame queue (pageFrames.ts): the renderer's frames, and when the app draws. */
  readonly frames: Frames;
  /** Gets what an update, view or draw threw. */
  readonly report: (error: unknown) => void;
  /** The notation chosen when the page opens. */
  readonly current: KeyNotation;
  /** Keeps a new choice. */
  readonly store: (notation: KeyNotation) => void;
}

/** Runs the page on `body`. */
export function keyNotationPage(body: HostElement, world: World): void {
  start({ init: { state: { current: world.current }, effects: [] }, update, view }, {
    mount: (dispatch) => renderer(body, world.doc, dispatch, { frames: world.frames }),
    schedule: world.frames.draw,
    report: world.report,
    run(effect) {
      switch (effect.type) {
        case "store":
          world.store(effect.notation);
          break;
      }
    },
  });
}

/** The page at #/settings/key. */
export function viewKeyNotation(root: HTMLElement): void {
  pageHead(root, SETTINGS_LINK, "Key notation");
  const body = h("div", { class: "section" });
  root.appendChild(body);
  keyNotationPage(body, {
    doc: document,
    frames: pageFrames,
    report: reportFault,
    current: getKeyNotation(),
    store: setKeyNotation,
  });
}
