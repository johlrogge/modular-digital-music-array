// The Marked view, and the routes of Home (home.ts) and the library (library.ts). Marked's list is a pane of
// rowPane.ts under its own bar (narrowedRows), with chips that count each mark.
import { h, route, routeFallback, store, catalogue, onView, enc } from "./core.js";
import { LIKED, markLabel } from "./logic.js";
import { topbar } from "./lists.js";
import { narrowedRows } from "./rowPane.js";
import { pageKind } from "./trackListView.js";
import { backLink, NONE } from "./collections.js";
import { viewHome } from "./home.js";
import { viewLibrary } from "./library.js";

/* ============================================================ marked */

/** Marked as a list in its page (rowPane.ts): in the store's sort. */
const MARKED_KIND = pageKind("marked", "artist", "none", { kind: "sorted" });
const NOTHING_MARKED = ["Nothing marked yet", "Press M on any track, or use the heart, to like it."];

/**
 * The tracks carrying marks: `#/marked/:mark?`, chips All · Liked · one per macro mark (and the
 * mark in the address if it is another). The marks are the catalogue's (ApiTrack.marks), so a
 * heart pressed here leaves the list at once; "All" means any live mark. Narrowed under the view
 * key "marked" (ADR 029), with the global sort.
 */
function viewMarked(root, params) {
  const mark = params.mark || "";
  const marks = () => {
    const all = [LIKED, ...store.macros];
    return !mark || all.includes(mark) ? all : [...all, mark];
  };
  /** Whether `t` carries the mark `m`, or any live mark for "All". */
  const marked = (m) => (t) => (m ? t.marks.includes(m) : t.marks.length > 0);
  const pool = (m) => catalogue().filter(marked(m));

  root.appendChild(backLink("#/library/tracks", "Library"));
  root.appendChild(topbar("Marked"));
  const chips = h("div", { class: "chips mk-chips", role: "group", "aria-label": "Mark" });
  function drawChips() {
    chips.replaceChildren(
      ...["", ...marks()].map((m) =>
        h("a", { class: "chip", href: "#/marked" + (m ? "/" + enc(m) : ""), "aria-current": m === mark ? "page" : null }, [m ? markLabel(m) : "All", h("span", { class: "num", text: String(pool(m).length) })]),
      ),
    );
  }
  drawChips();
  root.appendChild(chips);

  const pane = narrowedRows({
    key: "marked",
    kind: MARKED_KIND,
    placeholder: "Filter marked tracks",
    rows: { order: "sorted", keep: marked(mark) },
    empty: { missing: () => NOTHING_MARKED, none: NONE },
  });
  root.appendChild(pane.el);

  // A mark changed or the catalogue came: the counts change (the pane reads its tracks again itself).
  onView("marks", drawChips);
  onView("tracks", drawChips);
  return () => pane.dispose();
}

/** Register home, Library and Marked, and home as the fallback. app.js calls it. */
export function init() {
  route("home", viewHome, { nav: "home" });
  route("library/:tab?", viewLibrary, { nav: "library" });
  route("marked/:mark?", viewMarked, { nav: "library" });
  routeFallback(viewHome, { nav: "home" });
}
