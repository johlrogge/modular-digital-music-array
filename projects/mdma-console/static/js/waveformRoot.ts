// What every waveform root on a canvas shares (#262 S2a): the overview strip (overviewStrip.ts) and the editor's
// zoomed view (zoomedView.ts) render their pictures off screen at the canvas's size in device pixels, once a resize
// has settled for RESIZE_MS (the first size at once), and paint them stretched over the canvas meanwhile. While on
// screen the root holds its spectrum, so other tracks' spectra do not evict it.
import type { App, Dispatch } from "./ui/app.js";
import type { Size, Tagged, View } from "./ui/view.js";
import { mountRoot, type Root, type RootAt, type RootWorld } from "./pageRoots.js";
import { debounce } from "./flow.js";
import type { Env } from "./poll.js";
import { holdSpectrum, RESIZE_MS } from "./overview.js";
import { devicePx } from "./waveformDraw.js";

/** What a waveform root needs from around it; tests give their own timers. */
export interface WaveformWorld extends RootWorld {
  readonly env?: Env;
}

/** Whether a newly observed size waits to settle: every one after a first that had room. */
export const settles = (was: Size | null): boolean => was !== null && was.width > 0;

/**
 * Scale a picture of `w` by `h` device pixels to a canvas of `css` size at the ratio `r`, as the renderer backs it:
 * one to one once rendered at this size, stretched while a new size settles.
 */
export function stretch(g: CanvasRenderingContext2D, css: Size, r: number, w: number, h: number): void {
  g.setTransform(devicePx(css.width, r) / w, 0, 0, devicePx(css.height, r) / h, 0, 0);
}

/**
 * A waveform root on `el`, holding the spectrum `url` (none: null) from start() to stop(). `ratio()` is the device
 * pixel ratio as the renderer reads it; `settle(wait, go)` runs `go` now, or once a resize has settled for RESIZE_MS
 * when `wait` (a newer one replaces it). A stopped root runs nothing that waited.
 */
export function waveformRoot<S, A extends Tagged, E>(el: HTMLElement, world: WaveformWorld, url: string | null) {
  let root: Root<A> | null = null;
  let stopped = false;
  let release = () => {};
  const later = debounce((go: () => void) => go(), RESIZE_MS, world.env);
  return {
    ratio: () => (world.doc.viewport ?? window).devicePixelRatio || 1,
    settle: (wait: boolean, go: () => void) => (wait ? later(go) : go()),
    start(app: App<S, A, E, View<A>[]>, run: (effect: E, act: Dispatch<A>, at: RootAt<S>) => void) {
      release = holdSpectrum(url);
      root = mountRoot(el, app, world, run);
    },
    dispatch: (a: A) => root?.dispatch(a),
    stopped: () => stopped,
    stop() {
      if (stopped) return;
      stopped = true;
      later.cancel();
      release();
      root?.stop();
    },
  };
}
