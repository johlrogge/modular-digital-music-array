// A page's head as a part of the page (#262 S5.8, ADR-073): a root drawing the way back and the title, in
// place of lists.js's DOM `pageHead` and `settingsPage`. A settings page is its head, then its body in the
// settings' width.
import type { View } from "./ui/view.js";
import { viewsOf } from "./ui/view.js";
import { classed, mountRoot, type Part, type RootWorld } from "./pageRoots.js";
import { pageFrames } from "./pageFrames.js";
import { reportFault } from "./core.js";
import { backLink, type NoteLink, topbar } from "./listViews.js";
import { SETTINGS_LINK } from "./links.js";

/** The page's world for its roots: the document, the page's frame queue and the fault report. */
export const pageWorld = (): RootWorld => ({ doc: document, frames: pageFrames, report: reportFault });

/** A part drawing `views`, which never change: a page's head. */
export const fixedPart = (views: View<never>[], world: RootWorld): Part => (host) =>
  mountRoot<null, never, never>(host, { init: { state: null, effects: [] }, update: (state) => ({ state, effects: [] }), view: () => views }, world, () => {}).stop;

/** A sub page's head: the way `back`, then the title. `focusable`: the title can take the focus (listViews.ts topbar). */
export function headViews(back: NoteLink, title: string, { focusable = false } = {}): View<never>[] {
  return [viewsOf<never>()("div", { class: "coll-bar" }, backLink(back)), topbar(title, "", [], { focusable })];
}

/** A sub page's head as a part: `headViews` in a root of its own. */
export const headPart = (back: NoteLink, title: string, world: RootWorld, opts: { focusable?: boolean } = {}): Part =>
  fixedPart(headViews(back, title, opts), world);

/** A settings page's parts: its head (back to Settings, `title`), then `body` in a host of the class `cls`, the settings' width by default. */
export const settingsParts = (title: string, body: Part, world: RootWorld, cls = "settings-wrap"): Part[] => [
  headPart(SETTINGS_LINK, title, world),
  classed(cls, body),
];
