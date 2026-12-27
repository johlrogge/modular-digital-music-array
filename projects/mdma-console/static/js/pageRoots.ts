// A root's one lifecycle, and a page as a stack of roots (ADR-073, #262 S5.0). `mountRoot` runs an utsikt
// App on an empty host until its `stop`: it draws through the page's frame queue (pageFrames.ts), reports
// what an update, view or draw threw, and guards every way an action comes in (the renderer's events, the
// effects' answers, the owner's dispatch), so that nothing reaches `update` after `stop`. `stop` draws
// nothing in the host at once, which releases what the renderer watched (observers, the window's
// listeners, an open gesture) before the page empties the host. utsikt's `start` has no stop of its own
// (utsikt ask 2); when it gets one, this is where it goes. `mountPage` makes one empty host per part of a
// page, in order, and stops them all when the route leaves.
import { type App, type Dispatch, start } from "./ui/app.js";
import { type HostDocument, type HostElement, renderer } from "./ui/reconcile.js";
import { type Frames } from "./ui/frame.js";
import type { Tagged, View } from "./ui/view.js";

/** What a root needs from around it, so that tests can supply it. */
export interface RootWorld {
  readonly doc: HostDocument;
  /** The page's frame queue (pageFrames.ts): the renderer's frames, and when the app draws. */
  readonly frames: Frames;
  /** Gets what an update, view or draw threw. */
  readonly report: (error: unknown) => void;
}

/** A running root: how to give it an action, and how to end it. */
export interface Root<A> {
  /** Gives the root an action; after `stop`, nothing. */
  readonly dispatch: Dispatch<A>;
  /** Draws nothing in the host at once, and drops every action and draw after it. Twice is once. */
  readonly stop: () => void;
}

/** What an effect runs beside: the state last drawn (null before the first draw), and whether the root stopped. */
export interface RootAt<S> {
  readonly drawn: () => S | null;
  readonly gone: () => boolean;
}

/**
 * Runs `app` on `host` until the returned `stop`. `run` performs an effect; the `act` it gets gives an
 * action back, and does nothing once the root stopped.
 */
export function mountRoot<S, A extends Tagged, E>(
  host: HostElement,
  app: App<S, A, E, View<A>[]>,
  world: RootWorld,
  run: (effect: E, act: Dispatch<A>, at: RootAt<S>) => void,
): Root<A> {
  let gone = false;
  let drawn: S | null = null;
  let draw: ((views: readonly View<A>[]) => void) | null = null;
  const at: RootAt<S> = { drawn: () => drawn, gone: () => gone };
  // The state rides with its views, so the draw knows which state it drew. `start` views a state once:
  // an action that keeps the state, by reference, draws the same screen, which utsikt draws as nothing.
  const view = (state: S) => ({ state, views: app.view(state) });
  const dispatch = start<S, A, E, ReturnType<typeof view>>({ init: app.init, update: app.update, view }, {
    mount: (inner) => {
      const d = renderer(host, world.doc, (action: A) => act(action, inner), { frames: world.frames });
      draw = d;
      return (screen) => {
        if (gone) return;
        d(screen.views);
        // Drawn only once the draw ended: one that threw is drawn again by the next action (ui/app.ts).
        drawn = screen.state;
      };
    },
    schedule: world.frames.draw,
    report: world.report,
    run: (effect, inner) => run(effect, (action) => act(action, inner), at),
  });
  function act(action: A, to: Dispatch<A>): void {
    if (!gone) to(action);
  }
  return {
    dispatch: (action) => act(action, dispatch),
    stop: () => {
      if (gone) return;
      draw?.([]);
      gone = true;
    },
  };
}

/** A part of a page: it runs on the empty host it is given, and returns how to stop it, if it stops. */
export type Part = (host: HostElement) => (() => void) | void;

/**
 * Makes one empty host per part at the end of `view`, in order, runs each part on its own, and returns
 * how to stop them all: the router calls it when the route leaves. A stop that throws stops none of
 * the others; the first error is thrown after them all.
 */
export function mountPage(view: HostElement, parts: readonly Part[], doc: HostDocument): () => void {
  const stops: (() => void)[] = [];
  for (const part of parts) {
    const host = doc.createElementNS(view.namespaceURI, "div");
    view.insertBefore(host, null);
    const stop = part(host);
    if (stop) stops.push(stop);
  }
  return () => {
    const errors: unknown[] = [];
    for (const stop of stops.splice(0)) {
      try {
        stop();
      } catch (error) {
        errors.push(error);
      }
    }
    if (errors.length) throw errors[0];
  };
}
