// Copied from utsikt v0.30.0. Change it there, not here. To update, read UPDATING.md there.
// The app loop: actions go through a pure `update`, effects are data that `run` performs,
// and drawing is batched by `schedule`. `stop` draws the host's empty screen, which
// releases all that the renderer holds, and drops every later action and draw.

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

/** A started app: what sends it actions, and what stops it. */
export interface Started<A> {
  readonly dispatch: Dispatch<A>;
  readonly stop: () => void;
}

export interface Host<A, E, Screen> {
  /** Gives the function that draws a screen. */
  readonly mount: (dispatch: Dispatch<A>) => (screen: Screen) => void;
  readonly run: (effect: E, dispatch: Dispatch<A>) => void;
  /** Calls `draw` later, once: the renderer's `frames.draw` draws in a frame's end. */
  readonly schedule: (draw: () => void) => void;
  /** What a stopped app draws, once: for utsikt's views, `[]`. */
  readonly empty: Screen;
  /** Gets what `update`, `view` or a draw threw. Without it, `console.error` does. */
  readonly report?: (error: unknown) => void;
}

export function start<S, A extends Tagged, E, Screen>(
  app: App<S, A, E, Screen>,
  host: Host<A, E, Screen>,
): Started<A> {
  let state = app.init.state;
  let scheduled = false;
  let stopped = false;
  // The state last viewed and its screen: `update` and `view` are pure, so an action
  // that keeps the state, by reference, draws the same screen again, as `memo` skips.
  let shown: { readonly state: S; readonly screen: Screen } | null = null;
  const report = host.report ?? console.error;
  const draw = host.mount(dispatch);
  enter(app.init);
  return { dispatch, stop };

  // Drawn at once, not scheduled: a hidden page may get no frame, and what the renderer
  // holds is released before the root is dropped. Stopped first, so that what the draw
  // gives, such as a blur, and the draw already scheduled, do nothing.
  function stop(): void {
    if (stopped) return;
    stopped = true;
    paint(() => host.empty);
  }

  function paint(screen: () => Screen): void {
    try {
      draw(screen());
    } catch (error) {
      report(error);
    }
  }

  // An update or view that throws changes nothing: the state, and what is drawn, stay
  // the last good ones. The next action tries again.
  function dispatch(action: A): void {
    if (stopped) return;
    let step: Step<S, E>;
    try {
      step = app.update(state, action);
    } catch (error) {
      return report(error);
    }
    enter(step);
  }

  function screen(): Screen {
    if (shown === null || shown.state !== state) {
      shown = { state, screen: app.view(state) };
    }
    return shown.screen;
  }

  function enter(step: Step<S, E>): void {
    state = step.state;
    if (!scheduled) {
      scheduled = true;
      host.schedule(() => {
        scheduled = false;
        if (!stopped) paint(screen);
      });
    }
    for (const effect of step.effects) host.run(effect, dispatch);
  }
}
