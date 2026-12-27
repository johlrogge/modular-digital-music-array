// Settings > Key notation, on utsikt (ADR-068): a state, a pure update, a pure view. Storing the choice
// is an effect, as data; `keyNotationPage` runs it.
import { type Step } from "./ui/app.js";
import { type HostElement } from "./ui/reconcile.js";
import { mountPage, mountRoot, type RootWorld } from "./pageRoots.js";
import type { View } from "./ui/view.js";
import { getKeyNotation, KEY_NOTATIONS, type KeyNotation, setKeyNotation } from "./core.js";
import { pageWorld, settingsParts } from "./pageHead.js";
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
export interface World extends RootWorld {
  /** The notation chosen when the page opens. */
  readonly current: KeyNotation;
  /** Keeps a new choice. */
  readonly store: (notation: KeyNotation) => void;
}

/** Runs the page on `body`, until the returned function is called. */
export function keyNotationPage(body: HostElement, world: World): () => void {
  return mountRoot(body, { init: { state: { current: world.current }, effects: [] }, update, view }, world, (effect) => {
    switch (effect.type) {
      case "store":
        world.store(effect.notation);
        break;
    }
  }).stop;
}

/** The page at #/settings/key; the router calls what it returns when the page is left. */
export function viewKeyNotation(root: HTMLElement): () => void {
  const world = pageWorld();
  return mountPage(root as unknown as HostElement, settingsParts("Key notation", (body) => keyNotationPage(body, {
    ...world,
    current: getKeyNotation(),
    store: setKeyNotation,
  }), world, "section"), world.doc);
}
