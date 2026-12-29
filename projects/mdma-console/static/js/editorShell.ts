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
import { actions, api, call, enc, marksOf, on, store } from "./core.js";
import { $$ } from "./dom.js";
import { toast } from "./toast.js";
import { confirmDlg } from "./overlays.js";
import { DEFAULT_ZOOM, gridRefusal, playheadMs, WHEEL_IDLE_MS, ZOOMS } from "./editorLogic.js";
import { keyOf, keyRoute } from "./editorKeys.js";
import { debounce } from "./flow.js";
import { isPreviewOf, trackTitle } from "./logic.js";
import { phrasesOf } from "./overview.js";
import { overview } from "./overviewStrip.js";
import { zoomedView } from "./zoomedView.js";
import { onProgress, position, seekTo } from "./player.js";
import { browserStorage, pref } from "./storage.js";
import { loadTimeline, releaseTimeline, setStep, stepNow, storeTimeline } from "./timeline.js";
import { profileOf, showProfile, spanOf } from "./waveformParts.js";
import { classed, emptyHost, mountPage, mountRoot, type Root } from "./pageRoots.js";
import { pageWorld } from "./pageFrames.js";
import { type EdAction, type EdEffect, edInitial, edUpdate, edView, type FootAction, type FootEffect, footUpdate, footView, type PlayerNow, type Ready, type Sent } from "./editorApp.js";
import type { ApiTrack } from "../../types/api.d.ts";

const zoomPref = pref(browserStorage, "mdma-editor-zoom", ZOOMS.map(String), String(DEFAULT_ZOOM)); // seconds visible, per device

/** What the editor covers: inert while it is open (the overlay layer, with the filters sheet, and the toast stay live). */
const BEHIND = "#app, #player";

/** Whether a menu or confirm is on top of the editor: the keys are theirs. */
const yielded = () => !!(document.activeElement as HTMLElement | null)?.closest("#menu,#confirm");

/** The player now, for the track `hash`. */
const playerOf = (hash: string): PlayerNow => ({ previewing: isPreviewOf(hash, store.player), paused: store.player.state === "paused" });

let opened = false;

/** Swallow the auto-repeat of a held Esc until it is released: the editor is gone, and the page must not take it as its own Esc. */
function holdEscape(): void {
  const off = () => {
    window.removeEventListener("keydown", swallow, true);
    window.removeEventListener("keyup", release, true);
  };
  const swallow = (e: KeyboardEvent) => {
    if (e.key !== "Escape") return;
    if (e.repeat) {
      e.preventDefault();
      e.stopPropagation();
    } else off(); // a new press: the old one was let go without our seeing it
  };
  const release = (e: KeyboardEvent) => e.key === "Escape" && off();
  window.addEventListener("keydown", swallow, true);
  window.addEventListener("keyup", release, true);
}

type View = { readonly el: HTMLElement; readonly start: () => void; readonly stop: () => void };

/**
 * Open the editor on `track`. `returnFocus(follow)` is called when it closes and puts the focus back where the
 * editor was opened from; `follow` says the row may have been replaced by a redraw (Esc, Close) and not
 * (the page changed under it). Does nothing when an editor is open.
 */
export function openEditor(track: ApiTrack, returnFocus: (follow: boolean) => void): void {
  if (opened) return;
  opened = true;
  const { hash } = track;
  const title = trackTitle(track);
  const world = pageWorld();
  const attrs = { class: "editor", role: "dialog", "aria-modal": "true", "aria-label": "Beat grid editor: " + title, tabindex: "-1" };
  const host = emptyHost(world.doc, { attrs }) as unknown as HTMLElement;

  let app: Root<EdAction> | null = null;
  let foot: Root<FootAction> | null = null;
  let overviewBox: HTMLElement | null = null;
  let strip: ReturnType<typeof overview> | null = null;
  let zoom: ReturnType<typeof zoomedView> | null = null;
  let frame = 0;
  let closed = false;
  let taken = false; // the key just dispatched was the editor's
  const tell: Dispatch<EdAction> = (a) => app?.dispatch(a);
  const pinchIdle = debounce(() => tell({ type: "pinchIdle" }), WHEEL_IDLE_MS);
  /** The preview's playhead in this track: null when it is not this track's, or while the node has not said where it is. */
  const headNow = () => playheadMs(store.player, hash, position().at);

  /** Mount the strip and the zoomed view on `ready`, in place of the ones shown. */
  const mountViews = (ready: Ready, view: Parameters<typeof zoomedView>[0]["view"]) => {
    for (const shown of [strip, zoom] as (View | null)[]) {
      if (!shown) continue;
      shown.stop();
      shown.el.remove();
    }
    const span = () => spanOf(ready.spec, ready.timeline);
    const onFail = (error: unknown) => tell({ type: "tileFailed", error });
    strip = overview({
      phrases_ms: phrasesOf(ready.timeline),
      cues: ready.timeline.cues,
      sections: ready.timeline.sections,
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
    if (frame) cancelAnimationFrame(frame);
    stopProgress();
    stopPlayer();
    window.removeEventListener("keydown", onKey, true);
    window.removeEventListener("hashchange", onPage);
    host.removeEventListener("wheel", onPinch);
    pinchIdle.cancel();
    strip?.stop();
    zoom?.stop();
    stopParts();
    for (const [n, inert] of prior) n.inert = inert;
    host.remove();
    releaseTimeline(hash);
    if (hold) holdEscape();
    returnFocus(follow);
  };

  const run = (e: EdEffect, act: Dispatch<EdAction>) => {
    if (closed) return;
    switch (e.type) {
      case "load":
        return void loadTimeline(track).then(
          ({ data, spec }) => act({ type: "loaded", data, spec, profile: profileOf(spec) }),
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
        storeTimeline(hash, { grid: e.grid, cues: [...e.cues], cue_owner: e.cue_owner, sections: [...e.sections] });
        zoom?.setTimeline({ grid: e.grid, cues: e.cues, sections: e.sections });
        return strip?.setMarks(phrasesOf(e), e.cues, e.sections);
      case "profile":
        return showProfile(e.profile, strip, zoom);
      case "foot":
        return foot?.dispatch({ type: "show", foot: e.foot });
      case "send":
        return void call(e.what, () => api("/api/tracks/" + enc(hash) + "/" + e.path, { body: e.body }), { reasons: (err: { body?: { reason?: string } } | null) => gridRefusal(err, e.effect, e.theirs) }).then(
          (sent: Sent) => act({ type: "sent", sent }),
          () => act({ type: "sent", sent: { ok: false } }), // a failure inside one edit must not stop the chain
        );
      case "confirm":
        return confirmDlg("Back to rekordbox's cues?", "Your cue edits since you made them yours are dropped, and rekordbox's cues show again. u brings them back.", "Back to rekordbox's", () => act(e.yes));
      case "seek":
        return void seekTo(e.ms, { placement: "free", hash });
      case "start":
        // Refused (false) or failed, the start is not the editor's, and a Space request out is answered.
        return void actions.preview(hash, title, e.fromMs, e.click).then(
          (ok: unknown) => act({ type: "started", ok: ok !== false, space: e.space }),
          () => act({ type: "started", ok: false, space: e.space }),
        );
      case "pause":
        return void actions.pause().finally(() => act({ type: "paused", player: store.player }));
      case "resume":
        return void actions.resume().finally(() => act({ type: "resumed" }));
      case "back":
        return void actions.back();
      case "toast":
        return toast(e.text);
      case "like":
        // The page's like (core.js actions.flip, as player.js's m), on the editor's track, from the marks the catalogue holds.
        return void actions.flip(hash, title, marksOf(hash));
      case "step":
        return setStep(e.n);
      case "zoom":
        return zoomPref.write(String(e.sec));
      case "pinchIdle":
        return pinchIdle();
      case "wake":
        frame = requestAnimationFrame((t) => {
          frame = 0;
          act({ type: "frame", t, target: headNow(), paused: playerOf(hash).paused });
        });
        return;
      case "close":
        return close(e.follow, e.hold);
    }
  };

  const onKey = (e: KeyboardEvent) => {
    const route = keyRoute(e, yielded());
    if (route === "pass") return;
    e.stopPropagation();
    if (route === "browser") return;
    taken = false;
    tell({ type: "key", press: { ...keyOf(e), step: stepNow() } });
    if (taken) e.preventDefault(); // not taken: not ours, its default stays
  };
  const onPage = () => tell({ type: "close", follow: false });
  // A trackpad pinch (Ctrl+wheel) anywhere in the editor zooms its view, not the page; outside it the browser zooms.
  const onPinch = (e: WheelEvent) => {
    if (!e.ctrlKey) return;
    e.preventDefault();
    tell({ type: "pinch", deltaY: e.deltaY, deltaMode: e.deltaMode, widthPx: host.clientWidth });
  };

  const stopProgress = onProgress(() => tell({ type: "progress", target: headNow() }));
  const stopPlayer = on("player", () => tell({ type: "player", player: playerOf(hash) }));
  const prior = $$(BEHIND).map((n: HTMLElement) => [n, n.inert] as const); // put back exactly: something may have been inert already
  for (const [n] of prior) n.inert = true;
  document.body.appendChild(host);
  const stopParts = mountPage(host as unknown as HostElement, [
    classed("ed-top", (box) => {
      app = mountRoot(box, { init: edInitial(hash, title, Number(zoomPref.read()), playerOf(hash)), update: edUpdate, view: edView }, world, run);
      return app.stop;
    }),
    classed("ed-overview", (box) => void (overviewBox = box as unknown as HTMLElement)),
    classed("ed-foot", (box) => {
      const run = (e: FootEffect) => tell({ type: "profile", id: e.id });
      foot = mountRoot(box, { init: { state: { spec: null, profile: null, mode: "normal" }, effects: [] }, update: footUpdate, view: footView }, world, run);
      return foot.stop;
    }),
  ], world.doc);
  // On the window, in the capture phase: before every document handler, the overlay layer's Esc included.
  window.addEventListener("keydown", onKey, true);
  window.addEventListener("hashchange", onPage);
  host.addEventListener("wheel", onPinch, { passive: false });
  host.focus();
}
