// Copied from utsikt v0.2.1. Change it there, not here. To update, read UPDATING.md there.
// The app loop: actions go through a pure `update`, effects are data that `run` performs,
// and drawing is batched by `schedule`.

import type { Tagged } from "./view.js";

export interface Step<S, E> {
  readonly state: S;
  readonly effects: readonly E[];
}

export interface App<S, A extends Tagged, E, Screen> {
  readonly init: Step<S, E>;
  readonly update: (state: S, action: A) => Step<S, E>;
  readonly view: (state: S) => Screen;
}

export type Dispatch<A> = (action: A) => void;

export interface Host<A, E, Screen> {
  /** Gives the function that draws a screen. */
  readonly mount: (dispatch: Dispatch<A>) => (screen: Screen) => void;
  readonly run: (effect: E, dispatch: Dispatch<A>) => void;
  /** Calls `draw` later, once. */
  readonly schedule: (draw: () => void) => void;
}

export function start<S, A extends Tagged, E, Screen>(
  app: App<S, A, E, Screen>,
  host: Host<A, E, Screen>,
): Dispatch<A> {
  let state = app.init.state;
  let scheduled = false;
  const draw = host.mount(dispatch);
  enter(app.init);
  return dispatch;

  function dispatch(action: A): void {
    enter(app.update(state, action));
  }

  function enter(step: Step<S, E>): void {
    state = step.state;
    if (!scheduled) {
      scheduled = true;
      host.schedule(() => {
        scheduled = false;
        draw(app.view(state));
      });
    }
    for (const effect of step.effects) host.run(effect, dispatch);
  }
}
