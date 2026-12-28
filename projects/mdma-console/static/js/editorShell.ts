// The beat grid editor's shell (ADR-067, #262 S2c, ADR-073): a mode on one track, a dialog over the page (the list
// stays mounted underneath, so Esc lands on the row it came from). The shell owns the host `div.editor` (a modal
// dialog, focused once), makes the page behind it inert, takes the window's keys in the capture phase (editorKeys.js
// keyRoute: none reaches the page, but a menu or confirm on top keeps its own), leaves on a change of page, swallows
// the repeats of the Esc that closed it, turns a pinch (Ctrl+wheel) anywhere in it into the editor's zoom, and gives
// the focus back when it closes. In the host is a stack of roots (pageRoots.ts): the App (editorApp.ts: the head, the
// help, the load's note), the overview strip and the zoomed view (overviewStrip.ts, zoomedView.ts) in `.ed-overview`,
// and the foot (the waveform's row and the keymap). The App drives the others through its effects, which this shell
// performs; what the page says (the node's answers, the player, the progress, a frame) goes back in as actions.
//
// Opening it and moving the cursor never touch playback; only Space does (and c, which restarts a preview that plays).
// Leaving ends only a preview the editor started. Opened by the E key on a focused row and the track menu (lists.js).
import type { Dispatch } from "./ui/app.js";
import type { HostElement } from "./ui/reconcile.js";
import { actions, api, call, enc, on, store } from "./core.js";
import { $$ } from "./dom.js";
import { toast } from "./toast.js";
import { DEFAULT_ZOOM, gridRefusal, playheadMs, WHEEL_IDLE_MS, ZOOMS } from "./editorLogic.js";
import { initialKeys, keyOf, keyRoute } from "./editorKeys.js";
import { debounce } from "./flow.js";
import { isPreviewOf, trackTitle } from "./logic.js";
import { phrasesOf } from "./overview.js";
import { overview } from "./overviewStrip.js";
import { zoomedView } from "./zoomedView.js";
import { onProgress, position, seekTo } from "./player.js";
import { browserStorage, pref } from "./storage.js";
import { loadTimeline, releaseTimeline, storeTimeline } from "./timeline.js";
import { chosenProfile, rememberProfile } from "./waveformDraw.js";
import { classed, mountPage, mountRoot, type Root, type RootWorld } from "./pageRoots.js";
import { pageWorld } from "./pageFrames.js";
import { browserEnv, type Env } from "./poll.js";
import { type EdAction, type EdEffect, edInitial, edUpdate, edView, type FootAction, type FootEffect, footUpdate, footView, type PlayerNow, type Ready, type Sent, spanOf } from "./editorApp.js";
import type { ApiTrack } from "../../types/api.d.ts";

/** What the editor needs from around it: the page's roots, timers and frames, the window, the node and the player. */
export interface EditorWorld extends RootWorld {
  readonly env: Env;
  /** The window: its keys in the capture phase, a change of page. */
  readonly win: Pick<Window, "addEventListener" | "removeEventListener">;
  /** What the editor covers: inert while it is open (the overlay layer, with the filters sheet, and the toast stay live). */
  readonly behind: () => HTMLElement[];
  /** Whether a menu or confirm is on top of the editor: the keys are theirs. */
  readonly yielded: () => boolean;
  readonly animate: (frame: (t: number) => void) => number;
  readonly cancel: (frame: number) => void;
  /** The player now, for this track. */
  readonly player: (hash: string) => PlayerNow;
  /** The player's answer to a pause, as afterPause reads it. */
  readonly paused: () => typeof store.player;
  readonly onPlayer: (fn: () => void) => () => void;
  readonly onProgress: (fn: () => void) => () => void;
  /** The predicted playhead of `hash` now (editorLogic playheadMs): null when it is not the preview. */
  readonly playhead: (hash: string) => number | null;
  /** Resolves false when the node refused it. */
  readonly preview: (hash: string, title: string, fromMs: number, click: boolean) => Promise<unknown>;
  readonly pause: () => Promise<unknown>;
  readonly resume: () => Promise<unknown>;
  readonly back: () => Promise<unknown>;
  readonly seekTo: (ms: number, hash: string) => unknown;
  /** POST an edit's `body` to the track's `path`; toasts a failure in the words of `reasons`. */
  readonly edit: (what: string, hash: string, path: string, body: unknown, reasons: (e: { body?: { reason?: string } } | null) => string | null) => Promise<Sent>;
  readonly toast: (text: string) => void;
  readonly zoom: { readonly read: () => string; readonly write: (sec: string) => void };
  readonly load: typeof loadTimeline;
  readonly store: typeof storeTimeline;
  readonly release: typeof releaseTimeline;
}

const zoomPref = pref(browserStorage, "mdma-editor-zoom", ZOOMS.map(String), String(DEFAULT_ZOOM)); // seconds visible, per device

const browserEditor = (): EditorWorld => ({
  ...pageWorld(),
  env: browserEnv(),
  win: window,
  behind: () => $$("#app, #player"),
  yielded: () => !!(document.activeElement as HTMLElement | null)?.closest("#menu,#confirm"),
  animate: (frame) => requestAnimationFrame(frame),
  cancel: (frame) => cancelAnimationFrame(frame),
  player: (hash) => ({ previewing: isPreviewOf(hash, store.player), paused: store.player.state === "paused" }),
  paused: () => store.player,
  onPlayer: (fn) => on("player", fn),
  onProgress,
  playhead: (hash) => playheadMs(store.player, hash, position().pos),
  preview: (hash, title, fromMs, click) => actions.preview(hash, title, fromMs, click),
  pause: () => actions.pause(),
  resume: () => actions.resume(),
  back: () => actions.back(),
  seekTo: (ms, hash) => seekTo(ms, { placement: "free", hash }),
  edit: (what, hash, path, body, reasons) => call(what, () => api("/api/tracks/" + enc(hash) + "/" + path, { body }), { reasons }),
  toast: (text) => toast(text),
  zoom: zoomPref,
  load: loadTimeline,
  store: storeTimeline,
  release: releaseTimeline,
});

let opened = false;

/** Swallow the auto-repeat of a held Esc until it is released: the editor is gone, and the page must not take it as its own Esc. */
function holdEscape(win: EditorWorld["win"]): void {
  const off = () => {
    win.removeEventListener("keydown", swallow as EventListener, true);
    win.removeEventListener("keyup", release as EventListener, true);
  };
  const swallow = (e: KeyboardEvent) => {
    if (e.key !== "Escape") return;
    if (e.repeat) {
      e.preventDefault();
      e.stopPropagation();
    } else off(); // a new press: the old one was let go without our seeing it
  };
  const release = (e: KeyboardEvent) => e.key === "Escape" && off();
  win.addEventListener("keydown", swallow as EventListener, true);
  win.addEventListener("keyup", release as EventListener, true);
}

type View = { readonly el: HTMLElement; readonly start: () => void; readonly stop: () => void };

/**
 * Open the editor on `track`. `returnFocus(follow)` is called when it closes and puts the focus back where the
 * editor was opened from; `follow` says the row may have been replaced by a redraw (Esc, Close) and not
 * (the page changed under it). Does nothing when an editor is open.
 */
export function openEditor(track: ApiTrack, returnFocus: (follow: boolean) => void, world: EditorWorld = browserEditor()): void {
  if (opened) return;
  opened = true;
  const { hash } = track;
  const title = trackTitle(track);
  const host = document.createElement("div");
  for (const [k, v] of Object.entries({ class: "editor", role: "dialog", "aria-modal": "true", "aria-label": "Beat grid editor: " + title, tabindex: "-1" })) host.setAttribute(k, v);

  let app: Root<EdAction> | null = null;
  let foot: Root<FootAction> | null = null;
  let overviewBox: HTMLElement | null = null;
  let strip: ReturnType<typeof overview> | null = null;
  let zoom: ReturnType<typeof zoomedView> | null = null;
  let frame = 0;
  let closed = false;
  let taken = false; // the key just dispatched was the editor's
  const tell: Dispatch<EdAction> = (a) => app?.dispatch(a);
  const pinchIdle = debounce(() => tell({ type: "pinchIdle" }), WHEEL_IDLE_MS, world.env);

  /** Mount the strip and the zoomed view on `ready`, in place of the ones shown. */
  const mountViews = (ready: Ready, view: Parameters<typeof zoomedView>[0]["view"]) => {
    for (const shown of [strip, zoom] as (View | null)[]) {
      if (!shown) continue;
      shown.stop();
      shown.el.remove();
    }
    const span = () => spanOf(ready);
    const onFail = (error: unknown) => tell({ type: "tileFailed", error });
    strip = overview({
      phrases_ms: phrasesOf(ready.timeline),
      cues: ready.timeline.cues,
      span,
      spec: ready.spec,
      profile: ready.profile,
      title: "Click or scroll to move the cursor",
      onPick: (frac) => tell({ type: "pick", frac }),
      onScroll: (ms) => tell({ type: "scroll", ms }),
      onFail,
    });
    zoom = zoomedView({ data: ready.timeline, spec: ready.spec, span, profile: ready.profile, view, onPick: (ms) => tell({ type: "jump", ms }), onScrub: (ms) => tell({ type: "scroll", ms }), onFail });
    overviewBox!.append(strip.el, zoom.el);
    strip.start();
    zoom.start();
  };

  const close = (follow: boolean, hold: boolean) => {
    closed = true;
    opened = false;
    if (frame) world.cancel(frame);
    stopProgress();
    stopPlayer();
    world.win.removeEventListener("keydown", onKey as EventListener, true);
    world.win.removeEventListener("hashchange", onPage);
    host.removeEventListener("wheel", onPinch);
    pinchIdle.cancel();
    strip?.stop();
    zoom?.stop();
    stopParts();
    for (const [n, inert] of prior) n.inert = inert;
    host.remove();
    world.release(hash);
    if (hold) holdEscape(world.win);
    returnFocus(follow);
  };

  const run = (e: EdEffect, act: Dispatch<EdAction>) => {
    if (closed) return;
    switch (e.type) {
      case "load":
        return void world.load(track).then(
          ({ data, spec }) => act({ type: "loaded", data, spec, profile: spec.meta && spec.profiles ? chosenProfile(spec.profiles) : null }),
          () => act({ type: "failed" }),
        );
      case "taken":
        return void (taken = true);
      case "views":
        return mountViews(e.ready, e.view);
      case "paint":
        strip?.paint({ head: e.strip.head, played: 0 }, e.strip.window, e.strip.selection);
        return zoom?.paint(e.zoom);
      case "timeline":
        // Kept by timeline.ts: the edit shows in the deck once the editor closes, and when it opens again. Both views
        // keep their nodes: neither flashes.
        world.store(hash, { grid: e.grid, cues: [...e.cues] });
        zoom?.setTimeline({ grid: e.grid, cues: e.cues });
        return strip?.setMarks(phrasesOf(e), e.cues);
      case "profile":
        rememberProfile(e.profile.id);
        strip?.setProfile(e.profile);
        return zoom?.setProfile(e.profile);
      case "foot":
        return foot?.dispatch({ type: "show", foot: e.foot });
      case "send":
        return void world.edit(e.what, hash, e.path, e.body, (err) => gridRefusal(err, e.effect)).then(
          (sent) => act({ type: "sent", sent }),
          () => act({ type: "sent", sent: { ok: false } }), // a failure inside one edit must not stop the chain
        );
      case "seek":
        return void world.seekTo(e.ms, hash);
      case "start":
        return void world.preview(hash, title, e.fromMs, e.click).then((ok) => act({ type: "started", ok: ok !== false, space: e.space }));
      case "pause":
        return void world.pause().then(() => act({ type: "paused", player: world.paused() }), () => act({ type: "paused", player: world.paused() }));
      case "resume":
        return void world.resume().finally(() => act({ type: "resumed" }));
      case "back":
        return void world.back();
      case "toast":
        return world.toast(e.text);
      case "zoom":
        return world.zoom.write(String(e.sec));
      case "pinchIdle":
        return pinchIdle();
      case "wake":
        frame = world.animate((t) => {
          frame = 0;
          act({ type: "frame", t, target: world.playhead(hash), paused: world.player(hash).paused });
        });
        return;
      case "close":
        return close(e.follow, e.hold);
    }
  };

  const onKey = (e: KeyboardEvent) => {
    const route = keyRoute(e, world.yielded());
    if (route === "pass") return;
    e.stopPropagation();
    if (route === "browser") return;
    taken = false;
    tell({ type: "key", press: keyOf(e) });
    if (taken) e.preventDefault(); // not taken: not ours, its default stays
  };
  const onPage = () => tell({ type: "close", follow: false });
  // A trackpad pinch (Ctrl+wheel) anywhere in the editor zooms its view, not the page; outside it the browser zooms.
  const onPinch = (e: WheelEvent) => {
    if (!e.ctrlKey) return;
    e.preventDefault();
    tell({ type: "pinch", deltaY: e.deltaY, deltaMode: e.deltaMode, widthPx: host.clientWidth });
  };

  const stopProgress = world.onProgress(() => tell({ type: "progress", target: world.playhead(hash) }));
  const stopPlayer = world.onPlayer(() => tell({ type: "player", player: world.player(hash) }));
  const prior = world.behind().map((n) => [n, n.inert] as const); // put back exactly: something may have been inert already
  for (const [n] of prior) n.inert = true;
  document.body.appendChild(host);
  const stopParts = mountPage(host as unknown as HostElement, [
    classed("ed-top", (box) => {
      app = mountRoot(box, { init: edInitial(hash, title, Number(world.zoom.read()), world.player(hash)), update: edUpdate, view: edView }, world, run);
      return app.stop;
    }),
    classed("ed-overview", (box) => void (overviewBox = box as unknown as HTMLElement)),
    classed("ed-foot", (box) => {
      const run = (e: FootEffect) => tell({ type: "profile", id: e.id });
      foot = mountRoot(box, { init: { state: { spec: null, profile: null, keys: initialKeys() }, effects: [] }, update: footUpdate, view: footView }, world, run);
      return foot.stop;
    }),
  ], world.doc);
  // On the window, in the capture phase: before every document handler, the overlay layer's Esc included.
  world.win.addEventListener("keydown", onKey as EventListener, true);
  world.win.addEventListener("hashchange", onPage);
  host.addEventListener("wheel", onPinch, { passive: false });
  host.focus();
}
