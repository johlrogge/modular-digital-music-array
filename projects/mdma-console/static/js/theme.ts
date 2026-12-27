// Settings > Theme, on utsikt (ADR-068): a state, a pure update, a pure view. Applying the choice and
// storing it are effects, as data; `themePage` runs them.
//
// Dark is the default whatever the OS prefers; light is an opt-in kept per device. app.html applies it
// before the first paint (same key), this keeps the two in step when it is changed. Only the stylesheet
// follows the theme (`:root[data-theme]`): nothing is drawn again, so the pressed button keeps the focus.
import { start, type Step } from "./ui/app.js";
import { type HostDocument, type HostElement, renderer } from "./ui/reconcile.js";
import { type Frames } from "./ui/frame.js";
import { pageFrames } from "./pageFrames.js";
import type { View } from "./ui/view.js";
import { h, reportFault } from "./core.js";
import { SETTINGS_LINK } from "./links.js";
import { pageHead } from "./lists.js";
import { segmentedView } from "./listViews.js";
import { browserStorage, pref } from "./storage.js";

export type Theme = "dark" | "light";

/** Each theme and its name. */
const THEMES: readonly (readonly [Theme, string])[] = [
  ["dark", "Dark"],
  ["light", "Light"],
];

// Storage that is off does not keep the choice: it lasts until the page reloads.
const themePref = pref(
  browserStorage,
  "mdma-theme",
  THEMES.map(([id]) => id),
  "dark",
);

/** Shows `theme` on `root` (the document's element): light marks it, dark is the unmarked default. */
export function applyTheme(root: { readonly dataset: DOMStringMap }, theme: Theme): void {
  if (theme === "light") root.dataset.theme = "light";
  else delete root.dataset.theme;
}

export interface State {
  readonly current: Theme;
}

export type Action = { type: "chosen"; theme: Theme };

export type Effect = { type: "apply"; theme: Theme } | { type: "store"; theme: Theme };

export function update(state: State, action: Action): Step<State, Effect> {
  switch (action.type) {
    case "chosen":
      if (action.theme === state.current) return { state, effects: [] };
      return {
        state: { current: action.theme },
        effects: [{ type: "apply", theme: action.theme }, { type: "store", theme: action.theme }],
      };
  }
}

export function view(state: State): View<Action>[] {
  return [segmentedView<Action, Theme>("Theme", THEMES, state.current, (theme) => ({ type: "chosen", theme }))];
}

/** What the page runs against; tests supply their own. */
export interface World {
  readonly doc: HostDocument;
  /** The page's frame queue (pageFrames.ts): the renderer's frames, and when the app draws. */
  readonly frames: Frames;
  /** Gets what an update, view or draw threw. */
  readonly report: (error: unknown) => void;
  /** The theme shown when the page opens. */
  readonly current: Theme;
  /** Shows a new choice now. */
  readonly apply: (theme: Theme) => void;
  /** Keeps a new choice. */
  readonly store: (theme: Theme) => void;
}

/** Runs the page on `body`. */
export function themePage(body: HostElement, world: World): void {
  start({ init: { state: { current: world.current }, effects: [] }, update, view }, {
    mount: (dispatch) => renderer(body, world.doc, dispatch, { frames: world.frames }),
    schedule: world.frames.draw,
    report: world.report,
    run(effect) {
      switch (effect.type) {
        case "apply":
          world.apply(effect.theme);
          break;
        case "store":
          world.store(effect.theme);
          break;
      }
    },
  });
}

/** The page at #/settings/theme. */
export function viewTheme(root: HTMLElement): void {
  pageHead(root, SETTINGS_LINK, "Theme");
  const body = h("div", { class: "section" });
  root.appendChild(body);
  themePage(body, {
    doc: document,
    frames: pageFrames,
    report: reportFault,
    current: themePref.read() as Theme, // read() gives only one of THEMES' ids
    apply: (theme) => applyTheme(document.documentElement, theme),
    store: (theme) => themePref.write(theme),
  });
}
