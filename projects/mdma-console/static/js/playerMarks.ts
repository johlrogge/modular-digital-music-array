// The full player's macro mark chips (#262 S5.8): a small utsikt root on the template's #p-marks, which
// stays template-painted around it (ADR-073: the shell). player.js tells it the track shown and its marks
// at each paint (a marks event paints again), and hears the presses as before, by their `data-macro`:
// a press marks or unmarks the shown track from the marks painted, one rule with the heart.
import type { HostElement } from "./ui/reconcile.js";
import { type View, viewsOf } from "./ui/view.js";
import { mountRoot, type RootWorld } from "./pageRoots.js";
import { markLabel } from "./logic.js";
import { glyph } from "./listViews.js";

/** What the chips show: none without a track; else a chip per macro mark, pressed when the track has it. */
export interface Shown {
  readonly track: boolean;
  readonly macros: readonly string[];
  readonly marks: readonly string[];
}

export type Action = { readonly type: "shown"; readonly shown: Shown };

export const NONE: Shown = { track: false, macros: [], marks: [] };

const v = viewsOf<Action>();

/** A chip per macro mark, in key order: Shift+1, Shift+2, ... */
export const view = (s: Shown): View<Action>[] =>
  s.track
    ? s.macros.map((m, i) =>
      v(
        "button",
        {
          key: m,
          type: "button",
          class: "chip",
          "data-macro": m,
          "aria-pressed": s.marks.includes(m) ? "true" : "false",
          "aria-keyshortcuts": "Shift+" + (i + 1),
          title: "Shift+" + (i + 1),
        },
        glyph<Action>("tag", "i sm"),
        markLabel(m),
      )
    )
    : [];

/** Runs the chips on `host`, for the page's whole life; the returned function tells them what is shown. */
export function startMarks(host: HostElement, world: RootWorld): (shown: Shown) => void {
  const { dispatch } = mountRoot(host, { init: { state: NONE, effects: [] }, update: (_s, a: Action) => ({ state: a.shown, effects: [] }), view }, world, () => {});
  return (shown) => dispatch({ type: "shown", shown });
}
