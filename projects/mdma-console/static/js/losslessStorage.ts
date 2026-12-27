// Settings > Add music: how the node stores lossless uploads (ADR-074), on utsikt (ADR-068): a state, a
// pure update, a pure view. Reading and keeping the choice, through the library's settings, and the toast
// are effects, as data; `losslessStoragePart` runs them. A root of its own above the uploads (ADR-073).
import { type Step } from "./ui/app.js";
import { type HostElement } from "./ui/reconcile.js";
import { mountRoot, type RootWorld } from "./pageRoots.js";
import { type View, viewsOf } from "./ui/view.js";
import { api } from "./core.js";
import { type Failure, failure, reason } from "./errors.js";
import { failedNote, loadingNote, sectionHead, segmentedView } from "./listViews.js";
import type { IngestSettings, LosslessStorage } from "../../types/api.d.ts";

/** Where the library's ingest settings are read and kept (api/settings.rs). */
export const INGEST_SETTINGS = "/api/settings/ingest";

const TITLE = "Store lossless files";

/** Each choice and its words. */
const CHOICES: readonly (readonly [LosslessStorage, string])[] = [
  ["as_uploaded", "As uploaded"],
  ["flac", "Compressed to FLAC"],
];

const wordsOf = (choice: LosslessStorage) => CHOICES.find(([id]) => id === choice)![1].toLowerCase();

export type State =
  | { readonly kind: "loading" }
  | { readonly kind: "failed"; readonly why: string }
  | {
    readonly kind: "ready";
    /** What the node keeps, as it last said. */
    readonly current: LosslessStorage;
    /** The choice being kept, until the node answers. */
    readonly saving: LosslessStorage | null;
  };

export type Action =
  | { type: "loaded"; current: LosslessStorage }
  | { type: "loadFailed"; why: string }
  | { type: "retried" }
  | { type: "chosen"; choice: LosslessStorage }
  | { type: "saved"; current: LosslessStorage }
  | { type: "refused"; error: Failure };

export type Effect =
  | { type: "load" }
  | { type: "save"; choice: LosslessStorage }
  | { type: "say"; text: string }; // a toast

export const LOAD: Step<State, Effect> = { state: { kind: "loading" }, effects: [{ type: "load" }] };

export function update(state: State, action: Action): Step<State, Effect> {
  const stay = { state, effects: [] };
  switch (action.type) {
    case "loaded":
      return { state: { kind: "ready", current: action.current, saving: null }, effects: [] };
    case "loadFailed":
      return { state: { kind: "failed", why: action.why }, effects: [] };
    case "retried":
      return state.kind === "failed" ? LOAD : stay;
    case "chosen":
      if (state.kind !== "ready" || state.saving !== null || action.choice === state.current) return stay;
      return { state: { ...state, saving: action.choice }, effects: [{ type: "save", choice: action.choice }] };
    case "saved":
      if (state.kind !== "ready" || state.saving === null) return stay;
      return { state: { ...state, current: action.current, saving: null }, effects: [] };
    case "refused":
      if (state.kind !== "ready" || state.saving === null) return stay;
      return {
        state: { ...state, saving: null },
        effects: [{ type: "say", text: failure("store lossless files " + wordsOf(state.saving), action.error) }],
      };
  }
}

const v = viewsOf<Action>();

function choiceView(state: State): View<Action>[] {
  switch (state.kind) {
    case "loading":
      return [loadingNote()];
    case "failed":
      return failedNote<Action>("Couldn't load how lossless files are stored", state.why, { type: "retried" });
    case "ready":
      return [
        v(
          "div",
          { "aria-busy": state.saving !== null ? "true" : "false" },
          segmentedView<Action, LosslessStorage>(TITLE, CHOICES, state.current, (choice) => ({ type: "chosen", choice }), {
            disabled: state.saving !== null,
          }),
        ),
        v(
          "div",
          { class: "sub" },
          state.current === "flac"
            ? "AIFF and WAV uploads are compressed to FLAC first: each takes a few seconds before it is listed."
            : "AIFF and WAV uploads are kept as they are, so each is listed right away.",
        ),
      ];
  }
}

export function view(state: State): View<Action>[] {
  return [v("div", { class: "section" }, v("div", {}, sectionHead<Action>(TITLE)), ...choiceView(state))];
}

/** What the part needs from around it, so that tests can supply it. */
export interface World extends RootWorld {
  /** A toast. */
  readonly say: (text: string) => void;
}

/** Runs the part on `host`, until the returned function is called; an answer after it does nothing. */
export function losslessStoragePart(host: HostElement, world: World): () => void {
  return mountRoot(host, { init: LOAD, update, view }, world, (effect, act) => {
    switch (effect.type) {
      case "load":
        api(INGEST_SETTINGS).then(
          (settings: IngestSettings) => act({ type: "loaded", current: settings.lossless_storage }),
          (error) => act({ type: "loadFailed", why: reason(error) }),
        );
        break;
      case "save": {
        const body: IngestSettings = { lossless_storage: effect.choice };
        api(INGEST_SETTINGS, { method: "PUT", body }).then(
          (kept: IngestSettings) => act({ type: "saved", current: kept.lossless_storage }),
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
