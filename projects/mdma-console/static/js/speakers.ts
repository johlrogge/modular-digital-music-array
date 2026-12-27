// Settings > Speakers, on utsikt (ADR-068): a state, a pure update, a pure view. Fetching and the toast
// are effects, as data; `speakersPage` runs them.
import { type Step } from "./ui/app.js";
import { type HostElement } from "./ui/reconcile.js";
import { mountPage, mountRoot, type RootWorld } from "./pageRoots.js";
import { type View, viewsOf } from "./ui/view.js";
import { api } from "./core.js";
import { toast } from "./toast.js";
import { type Failure, failure, reason } from "./errors.js";
import { pageWorld, settingsParts } from "./pageHead.js";
import { failedNote, glyph, loadingNote, note } from "./listViews.js";
import { speakerRows } from "./logic.js";

export interface Speaker {
  readonly name: string;
  readonly label: string;
}

export type State =
  | { readonly kind: "loading" }
  | { readonly kind: "failed"; readonly why: string }
  | {
    readonly kind: "ready";
    readonly speakers: readonly Speaker[];
    readonly current: string | null;
    readonly switching: Speaker | null;
  };

export type Action =
  | { type: "loaded"; speakers: readonly Speaker[]; current: string | null }
  | { type: "loadFailed"; why: string }
  | { type: "retried" }
  | { type: "chosen"; speaker: Speaker }
  | { type: "switched" }
  | { type: "refused"; error: Failure };

export type Effect =
  | { type: "load" }
  | { type: "switch"; speaker: Speaker }
  | { type: "say"; text: string }; // a toast

const LOAD: Step<State, Effect> = { state: { kind: "loading" }, effects: [{ type: "load" }] };

export function update(state: State, action: Action): Step<State, Effect> {
  const stay = { state, effects: [] };
  switch (action.type) {
    case "loaded":
      return {
        state: { kind: "ready", speakers: action.speakers, current: action.current, switching: null },
        effects: [],
      };
    case "loadFailed":
      return { state: { kind: "failed", why: action.why }, effects: [] };
    case "retried":
      return state.kind === "failed" ? LOAD : stay;
    case "chosen":
      if (state.kind !== "ready" || state.switching !== null || action.speaker.name === state.current) return stay;
      return {
        state: { ...state, switching: action.speaker },
        effects: [{ type: "switch", speaker: action.speaker }],
      };
    case "switched":
      if (state.kind !== "ready" || state.switching === null) return stay;
      return {
        state: { ...state, current: state.switching.name, switching: null },
        effects: [{ type: "say", text: "Audio output changed to " + state.switching.label }],
      };
    case "refused":
      if (state.kind !== "ready" || state.switching === null) return stay;
      return {
        state: { ...state, switching: null },
        effects: [{ type: "say", text: failure("switch to " + state.switching.label, action.error) }],
      };
  }
}

const v = viewsOf<Action>();

export function view(state: State): View<Action>[] {
  switch (state.kind) {
    case "loading":
      return [loadingNote()];
    case "failed":
      return failedNote<Action>("Couldn't load speakers", state.why, { type: "retried" });
    case "ready": {
      const { speakers, current, switching } = state;
      if (!speakers.length) return [note<Action>("No speakers found", "The node reports no audio output devices.")];
      return [
        v(
          "div",
          { class: "list", role: "group", "aria-label": "Audio output", "aria-busy": switching !== null ? "true" : undefined },
          speakers.map((speaker) => {
            const on = speaker.name === current;
            return v(
              "button",
              {
                key: speaker.name,
                type: "button", // utsikt's types require it
                "data-name": speaker.name,
                "aria-pressed": on ? "true" : "false",
                on: { click: { type: "chosen", speaker } },
              },
              v("span", { class: "ico" }, glyph<Action>("speaker", "i")),
              v("span", { class: "ttl" }, speaker.label),
              v("span", { class: "val" }, on ? [v("span", {}, "In use"), glyph<Action>("check", "i sm")] : []),
            );
          }),
        ),
      ];
    }
  }
}

/** Both GETs, as rows: the speakers and the name of the one in use. */
async function load(): Promise<Action> {
  const rows = speakerRows(...(await Promise.all([api("/player/audio-outputs"), api("/player/audio-output")])));
  return {
    type: "loaded",
    speakers: rows.map(({ name, label }) => ({ name, label })),
    current: rows.find((r) => r.current)?.name ?? null,
  };
}

/** What the page needs from around it, so that tests can supply it. */
export interface World extends RootWorld {
  /** A toast. */
  readonly say: (text: string) => void;
}

/** Runs the page on `body`, until the returned function is called. */
export function speakersPage(body: HostElement, world: World): () => void {
  return mountRoot(body, { init: LOAD, update, view }, world, (effect, act) => {
    switch (effect.type) {
      case "load":
        load().then(act, (e) => act({ type: "loadFailed", why: reason(e) }));
        break;
      case "switch": {
        api("/player/audio-output", { body: { device_name: effect.speaker.name } }).then(
          () => act({ type: "switched" }),
          (error) => act({ type: "refused", error }),
        );
        break;
      }
      case "say":
        world.say(effect.text);
        break;
    }
  }).stop;
}

/**
 * The page at #/settings/speakers. Its root is not stopped when the page is left: a late answer only
 * changes nodes that are no longer shown, and a switch still toasts its outcome. The router stops the head.
 */
export function viewSpeakers(root: HTMLElement): () => void {
  const world = pageWorld();
  return mountPage(root as unknown as HostElement, settingsParts("Speakers", (body) => void speakersPage(body, { ...world, say: toast }), world, "settings-wrap section"), world.doc);
}
