// What every utsikt track list's root (trackListView.ts, ADR-072) is given by the page: the node its rows'
// effects ask (core.js's actions, lists.js's menu and editor), the world around it (the root font size
// its rows' height is made from among it), the store's snapshot
// its rows are drawn from, the widths the user left its columns at, and the registry of the lists mounted on
// the page, which the bare page's keys enter (#274 S4.4). One place for them, for every list's page (#274 S3).
import { trackTitle } from "./logic.js";
import { actions, getKeyNotation, reportFault, setOf, store } from "./core.js";
import { $$ } from "./dom.js";
import { confirmDlg } from "./overlays.js";
import { editFrom, previewAction, rowStepAction, trackMenu } from "./lists.js";
import { setSort } from "./narrow.js";
import { parseWidths, widthsKey } from "./trackListLogic.js";
import { browserStorage } from "./storage.js";
import { pageFrames } from "./pageFrames.js";
import { queueRun } from "./listViews.js";

/** What a root's effects ask of the node, the menu and the editor. */
export const rootNode = {
  edit: (expect, next, label) => actions.editQueue(expect.slice(), next.slice(), label),
  queue: (quick, t) => queueRun(quick, setOf([t]), trackTitle(t)),
  mark: (t, mark, on) => (on ? actions.mark : actions.unmark)(t.hash, trackTitle(t), mark),
  preview: (t) => previewAction(t).run(),
  editor: (row, t) => editFrom(row, t),
  // The row draws its own `opening` mark (trackRow.ts), for its menu and the submenus its items open at
  // the same anchor: the overlay layer leaves its class alone, and the root's state is told of each.
  menu: (anchor, t, extra, onOpen, onClose) => {
    const marked = { onClose, drawsMark: true };
    trackMenu(anchor, t, extra.map((e) => [...e]), { ...marked, submenu: { ...marked, onOpen } });
  },
};

/**
 * The root font size in px, which a list's rows are as high as (trackListLogic.js rowPx): larger with a
 * larger text size. One that can't be read is a fault, said, never a guess.
 */
export function remPx() {
  const px = parseFloat(getComputedStyle(document.documentElement).fontSize);
  if (!(px > 0)) throw new Error("track lists: the root font size reads as '" + getComputedStyle(document.documentElement).fontSize + "'");
  return px;
}

/**
 * Where a key on the bare page (nothing has the focus) enters a list, or null when it is not one of its keys: of
 * a row's steps (lists.js rowStepAction, its guard too), only j and k, which enter at the Tab stop, and g and G,
 * at the first row and the last, as vim. The arrows, Home, End and the page keys stay the browser's, to scroll.
 * A keymap registry can take this over (#262 D9).
 * @param {KeyboardEvent} e
 * @returns {import("./trackListView.js").ListEnter | null}
 */
function bareKey(e) {
  if (!["j", "k", "g"].includes(e.key.toLowerCase())) return null;
  const by = rowStepAction(e);
  return by === null ? null : typeof by === "number" ? "stop" : by === "first" || by === "last" ? by : null;
}

/** A row that takes the focus. */
const ROW = ".trow[tabindex]";

/**
 * The lists mounted on `doc` (ListWorld.lists), and the bare page's keys (bareKey), which enter the list whose
 * row last took the focus while it has a row shown to enter, else the first such one in the page's order. A row
 * is shown by checkVisibility: not under display:none or [hidden], nor visibility:hidden (the closed player's
 * panel); a list's box may be display:contents (the player's panel), as its rows are what is drawn. A key a
 * handler already took, and any key while something has the focus (a field typed in, a button, a row), are
 * left alone. Listens from the first list added.
 * @param {Document} doc
 * @returns {import("./trackListView.js").ListRegistry}
 */
export function listRegistry(doc) {
  /** @type {Map<HTMLElement, (by: import("./trackListView.js").ListEnter) => void>} */
  const lists = new Map();
  /** @type {HTMLElement | null} */
  let last = null;
  /** @param {HTMLElement} box */
  const enterable = (box) => {
    const row = lists.has(box) ? box.querySelector(ROW) : null;
    return !!row && row.checkVisibility({ visibilityProperty: true });
  };
  /** @param {KeyboardEvent} e */
  const key = (e) => {
    const by = bareKey(e);
    if (!by || e.defaultPrevented) return;
    if (doc.activeElement && doc.activeElement !== doc.body) return;
    const shown = $$("ul.trows", doc).flatMap((ul) => [...lists.keys()].filter((box) => box.contains(ul)));
    const box = last && enterable(last) ? last : shown.find(enterable);
    if (!box) return;
    e.preventDefault();
    lists.get(box)?.(by);
  };
  /** A row taking the focus makes its list the last used; any other control in a list's box (its header) doesn't. @param {FocusEvent} e */
  const focused = (e) => {
    const target = /** @type {Element} */ (e.target);
    const row = target && target.closest ? target.closest(ROW) : null;
    const box = row ? [...lists.keys()].find((b) => b.contains(row)) : undefined;
    if (box) last = box;
  };
  let listening = false;
  return {
    add(box, enter) {
      if (!listening) {
        doc.addEventListener("keydown", key);
        doc.addEventListener("focusin", focused);
        listening = true;
      }
      lists.set(box, enter);
      return () => {
        if (lists.get(box) === enter) lists.delete(box);
        if (last === box && !lists.has(box)) last = null;
      };
    },
  };
}

/** The page's lists (listRegistry), made with the first world asked for: nothing runs at import time. */
let pageLists = null;

/** What every root needs from the page. */
export const world = () => ({
  doc: document,
  frames: pageFrames,
  report: reportFault,
  confirm: confirmDlg,
  node: rootNode,
  storage: browserStorage,
  remPx,
  sort: (by) => setSort(by),
  lists: (pageLists ??= listRegistry(document)),
});

/**
 * What every root's rows read from the store, beside their items: the player, the catalogue, the macros,
 * the key notation, the sort (replaced on a change, never edited: narrow.js setSort), and when it was read
 * (the played-at cells are told from it). Nothing in it is a pass over a list: a root reads the catalogue
 * for the rows it draws alone.
 */
export function rowSource() {
  return { player: { ...store.player }, tracks: store.tracks, macros: store.macros.slice(), notation: getKeyNotation(), sort: store.sort, now: Date.now() };
}

/** The widths the user left the columns of the list `listId` at. */
export const keptWidths = (listId) => parseWidths(browserStorage.get(widthsKey(listId)));
