// Settings > About, on utsikt (ADR-068): which node this is, the console version, what Bandcamp says and
// the extensions whose console part is broken. Facts only. A state, a pure update, a pure view; the
// reads are effects, as data, and `aboutPage` runs them.
import { start, type Step } from "./ui/app.js";
import { type HostDocument, type HostElement, renderer } from "./ui/reconcile.js";
import { type Frames } from "./ui/frame.js";
import { pageFrames } from "./pageFrames.js";
import { type View, viewsOf } from "./ui/view.js";
import { api, appInfo, reportFault } from "./core.js";
import type { Failure } from "./errors.js";
import { brokenExtensionLines } from "./extensionsUi.js";
import { settingsPage } from "./lists.js";
import { bandcampLine, bandcampSummary } from "./logic.js";
import type { BandcampStatus } from "../../types/api.d.ts";

export interface State {
  readonly node: string;
  readonly version: string;
  /** The Bandcamp line, or why its status failed. */
  readonly bandcamp: string;
  /** One line per extension whose console part is broken (ADR-049 section 1). */
  readonly broken: readonly string[];
}

export type Action =
  | { type: "bandcampRead"; status: BandcampStatus }
  | { type: "bandcampFailed"; error: Failure }
  | { type: "brokenRead"; lines: readonly string[] };

export type Effect = { type: "readBandcamp" } | { type: "readBroken" };

export function init(node: string, version: string): Step<State, Effect> {
  return {
    state: { node, version, bandcamp: "Loading…", broken: [] },
    effects: [{ type: "readBandcamp" }, { type: "readBroken" }],
  };
}

export function update(state: State, action: Action): Step<State, Effect> {
  switch (action.type) {
    case "bandcampRead": {
      const { counts, cookies } = bandcampSummary(action.status);
      const bandcamp = [bandcampLine(action.status, null), counts, cookies].filter(Boolean).join(" · ");
      return { state: { ...state, bandcamp }, effects: [] };
    }
    case "bandcampFailed":
      return { state: { ...state, bandcamp: bandcampLine(null, action.error) }, effects: [] };
    case "brokenRead":
      return { state: { ...state, broken: action.lines }, effects: [] };
  }
}

const v = viewsOf<Action>();

export function view({ node, version, bandcamp, broken }: State): View<Action>[] {
  return [
    v(
      "div",
      { class: "section" },
      v(
        "dl",
        { class: "kv" },
        v("dt", {}, "Node"),
        v("dd", {}, node),
        v("dt", {}, "Console version"),
        v("dd", {}, version),
        v("dt", {}, "Bandcamp"),
        v("dd", {}, v("span", { role: "status" }, bandcamp)),
      ),
    ),
    v("div", { class: "section", role: "status" }, broken.map((text) => v("p", { class: "sub" }, text))),
  ];
}

/** What the page needs from around it, so that tests can supply it. */
export interface World {
  readonly doc: HostDocument;
  /** The page's frame queue (pageFrames.ts): the renderer's frames, and when the app draws. */
  readonly frames: Frames;
  /** Gets what an update, view or draw threw, and a failed read of the extensions. */
  readonly report: (error: unknown) => void;
  readonly node: string;
  /** The console version the page came from. */
  readonly version: string;
  readonly brokenLines: () => Promise<readonly string[]>;
}

/**
 * Runs the page on `body`, until the returned function is called: then a later answer changes
 * nothing, but a failed read of the extensions is still reported (a fault is a fault, late or not).
 */
export function aboutPage(body: HostElement, world: World): () => void {
  let gone = false;
  start({ init: init(world.node, world.version), update, view }, {
    mount: (dispatch) => renderer(body, world.doc, (action) => gone || dispatch(action), { frames: world.frames }),
    schedule: world.frames.draw,
    report: world.report,
    run(effect, dispatch) {
      const act = (action: Action) => gone || dispatch(action);
      switch (effect.type) {
        case "readBandcamp":
          api("/bandcamp/status").then(
            (status: BandcampStatus) => act({ type: "bandcampRead", status }),
            (error: Failure) => act({ type: "bandcampFailed", error }),
          );
          break;
        case "readBroken":
          world.brokenLines().then((lines) => act({ type: "brokenRead", lines }), world.report);
          break;
      }
    },
  });
  return () => {
    gone = true;
  };
}

/** The page at #/settings/about; the router calls what it returns when the page is left. */
export function viewAbout(root: HTMLElement): () => void {
  const { node, version } = appInfo();
  return aboutPage(settingsPage(root, "About", []), {
    doc: document,
    frames: pageFrames,
    report: reportFault,
    node,
    version,
    brokenLines: brokenExtensionLines,
  });
}
