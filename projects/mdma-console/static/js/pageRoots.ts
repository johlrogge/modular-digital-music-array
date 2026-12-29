// A root's one lifecycle, and a page as a stack of roots (ADR-073, #262 S5.0). `mountRoot` runs an utsikt
// App on an empty host until its `stop`: it draws through the page's frame queue (pageFrames.ts) and
// reports what an update, view or draw threw. utsikt's own `stop` draws the host empty at once, which
// releases what the renderer watched (observers, the window's listeners, an open gesture), and drops every
// later action and draw. What mountRoot adds is what the root's effects started outside utsikt (a poll, a
// job followed): `onStop` hands it over, and the root's stop releases it, even when utsikt's stop
// throws. `mountPage` makes one empty host per part of a page, in order, and stops them all when the route
// leaves. `emptyHost` is the one place the console makes an element to host a root or a part made elsewhere.
import { type App, type Dispatch, start } from "./ui/app.js";
import { type HostDocument, type HostElement, renderer } from "./ui/reconcile.js";
import { type Frames } from "./ui/frame.js";
import type { Tagged, View } from "./ui/view.js";

/** What a root needs from around it, so that tests can supply it. */
export interface RootWorld {
  readonly doc: MakingDocument;
  /** The page's frame queue (pageFrames.ts): the renderer's frames, and when the app draws. */
  readonly frames: Frames;
  /** Gets what an update, view or draw threw. */
  readonly report: (error: unknown) => void;
}

/** A running root: how to give it an action, and how to end it. */
export interface Root<A> {
  /** Gives the root an action; after `stop`, nothing. */
  readonly dispatch: Dispatch<A>;
  /**
   * Draws nothing in the host at once, drops every action and draw after it, and releases what the
   * effects handed to `onStop`, also when the empty draw throws. Twice is once. Throws the first error
   * after it all.
   */
  readonly stop: () => void;
  /** Calls `release` when the root stops; at once when it already has. */
  readonly onStop: (release: () => void) => void;
}

/** What an effect runs beside: the state last drawn, whether the root stopped, and what to release then. */
export interface RootAt<S> {
  /** The state last drawn: null before the first draw, and after the stop. */
  readonly drawn: () => S | null;
  readonly gone: () => boolean;
  /** Calls `release` when the root stops; at once when it already has. */
  readonly onStop: (release: () => void) => void;
}

/**
 * Runs `app` on `host` until the returned `stop`. `run` performs an effect; the `act` it gets gives an
 * action back, and does nothing once the root stopped (utsikt drops it).
 */
export function mountRoot<S, A extends Tagged, E>(
  host: HostElement,
  app: App<S, A, E, View<A>[]>,
  world: RootWorld,
  run: (effect: E, act: Dispatch<A>, at: RootAt<S>) => void,
): Root<A> {
  let gone = false;
  let drawn: S | null = null;
  const releases: (() => void)[] = [];
  const at: RootAt<S> = {
    drawn: () => drawn,
    gone: () => gone,
    onStop: (release) => (gone ? release() : void releases.push(release)),
  };
  // The state rides with its views, so the draw knows which state it drew; the stopped root's is none.
  // `start` views a state once: an action that keeps the state, by reference, draws the same screen,
  // which utsikt draws as nothing.
  type Screen = { readonly state: S | null; readonly views: View<A>[] };
  const view = (state: S): Screen => ({ state, views: app.view(state) });
  const root = start<S, A, E, Screen>({ init: app.init, update: app.update, view }, {
    mount: (dispatch) => {
      const draw = renderer(host, world.doc, dispatch, { frames: world.frames });
      return (screen) => {
        draw(screen.views);
        // Drawn only once the draw ended: one that threw is drawn again by the next action (ui/app.ts).
        drawn = screen.state;
      };
    },
    schedule: world.frames.draw,
    empty: { state: null, views: [] },
    report: world.report,
    run: (effect, dispatch) => run(effect, dispatch, at),
  });
  return {
    dispatch: root.dispatch,
    onStop: at.onStop,
    stop: () => {
      if (gone) return;
      // Gone first: an effect that asks, or hands over a release, during or after a stop that threw
      // finds the root stopped.
      gone = true;
      drawn = null;
      runAll([root.stop, ...releases.splice(0)]);
    },
  };
}

/** Calls each of `calls`, also after one that throws, and throws the first error after them all. */
function runAll(calls: readonly (() => void)[]): void {
  const errors: unknown[] = [];
  for (const call of calls) {
    try {
      call();
    } catch (error) {
      errors.push(error);
    }
  }
  if (errors.length) throw errors[0];
}

/** A document a host can be made in: utsikt's, which makes elements in a namespace, and an HTML one. */
export type MakingDocument = HostDocument & { createElement(tag: string): HostElement };

/** What emptyHost makes: its tag, attributes and namespace. */
type Made = { readonly tag?: string | undefined; readonly attrs?: Readonly<Record<string, string>>; readonly ns?: string | null };

/**
 * An empty element, not yet on the page: the host of a root, or the box of a part made elsewhere (a bar's
 * root host, a plugin's panel slot, a dialog). The one place the console makes one (#262 S5.10): a `div`
 * unless `tag` says, with `attrs`; an HTML element, or one in the namespace `ns` when given (the parent's,
 * for a host put inside it).
 */
export function emptyHost(doc: Document, made?: Made): HTMLElement;
export function emptyHost(doc: MakingDocument, made?: Made): HostElement;
export function emptyHost(doc: MakingDocument, { tag = "div", attrs = {}, ns }: Made = {}): HostElement {
  const host = ns === undefined ? doc.createElement(tag) : doc.createElementNS(ns, tag);
  for (const [name, value] of Object.entries(attrs)) host.setAttribute(name, value);
  return host;
}

/** A part of a page: it runs on the empty host it is given, and returns how to stop it, if it stops. Its host is a `div` unless it names a `tag` (`classed`). */
export type Part = ((host: HostElement) => (() => void) | void) & { readonly tag?: string };

/**
 * Makes one empty host per part at the end of `view`, in order, runs each part on its own, and returns
 * how to stop them all: the router calls it when the route leaves. A stop that throws stops none of
 * the others; the first error is thrown after them all.
 */
export function mountPage(view: HostElement, parts: readonly Part[], doc: MakingDocument): () => void {
  const stops: (() => void)[] = [];
  for (const part of parts) {
    const host = emptyHost(doc, { tag: part.tag, ns: view.namespaceURI });
    view.insertBefore(host, null);
    const stop = part(host);
    if (stop) stops.push(stop);
  }
  return () => runAll(stops.splice(0));
}

/**
 * `part` on a host of the class `cls`: a box the page's CSS lays out (a settings page's width, a bar's row).
 * `tag` and `attrs`: the host's tag, when not a `div`, and its other attributes (the workbench's panes).
 */
export const classed = (cls: string, part: Part, { tag, attrs = {} }: { tag?: string; attrs?: Readonly<Record<string, string>> } = {}): Part =>
  Object.assign((host: HostElement) => {
    host.setAttribute("class", cls);
    for (const [name, value] of Object.entries(attrs)) host.setAttribute(name, value);
    return part(host);
  }, tag ? { tag } : {});

/** A part of an element made elsewhere, `el` (a bar's root host, a DOM ask's slot, a pane), in its host, stopped by `stop`. */
export const domPart = (el: HostElement | HTMLElement, stop?: () => void): Part => (host) => {
  host.insertBefore(el as HostElement, null);
  return stop;
};
