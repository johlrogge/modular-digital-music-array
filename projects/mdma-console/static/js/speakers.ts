// Settings > Speakers, on utsikt (ADR-068): a state, a pure update, a pure view. Fetching and the toast
// are effects, as data; `speakersPage` runs them.
import { start, type Step } from "./ui/app.js";
import { type HostDocument, type HostElement, renderer } from "./ui/reconcile.js";
import { type View, viewsOf } from "./ui/view.js";
import { api, h, toast } from "./core.js";
import { type Failure, failure, reason } from "./errors.js";
import { settingsPage } from "./lists.js";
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

const note = (title: string, text: string) => v("div", { class: "empty" }, v("b", {}, title), text);

/** An svg symbol; not core.js's `icon`, which builds a DOM node. */
const glyph = (id: string, cls: string) => v("svg", { class: cls }, v("use", { href: "#i-" + id }));

export function view(state: State): View<Action>[] {
  switch (state.kind) {
    case "loading":
      return [v("div", { class: "empty" }, "Loading…")];
    case "failed":
      return [
        note("Couldn't load speakers", state.why),
        v("button", { type: "button", class: "link", on: { click: { type: "retried" } } }, "Try again"),
      ];
    case "ready": {
      const { speakers, current, switching } = state;
      if (!speakers.length) return [note("No speakers found", "The node reports no audio output devices.")];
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
              v("span", { class: "ico" }, glyph("speaker", "i")),
              v("span", { class: "ttl" }, speaker.label),
              v("span", { class: "val" }, on ? [v("span", {}, "In use"), glyph("check", "i sm")] : []),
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

/**
 * Runs the page on `body`. `schedule` calls a draw later, `say` shows a toast, `report` gets what an
 * update, view or draw threw. It exists so tests can supply the document, schedule, toast and report.
 */
export function speakersPage(
  body: HostElement,
  doc: HostDocument,
  schedule: (draw: () => void) => void,
  say: (text: string) => void,
  report: (error: unknown) => void,
): void {
  start({ init: LOAD, update, view }, {
    mount: (dispatch) => renderer(body, doc, dispatch),
    schedule,
    report,
    run(effect, dispatch) {
      switch (effect.type) {
        case "load":
          load().then(dispatch, (e) => dispatch({ type: "loadFailed", why: reason(e) }));
          break;
        case "switch": {
          api("/player/audio-output", { body: { device_name: effect.speaker.name } }).then(
            () => dispatch({ type: "switched" }),
            (error) => dispatch({ type: "refused", error }),
          );
          break;
        }
        case "say":
          say(effect.text);
          break;
      }
    },
  });
}

/**
 * The page at #/settings/speakers. Nothing is returned to clean up: after leaving, a late answer only
 * changes nodes that are no longer shown, and a switch still toasts its outcome.
 */
export function viewSpeakers(root: HTMLElement): void {
  const body = h("div", { class: "section" });
  settingsPage(root, "Speakers", [body]);
  speakersPage(body, document, (draw) => requestAnimationFrame(draw), toast, (error) => {
    console.error(error);
    toast("Something went wrong; the page may be out of date.");
  });
}
