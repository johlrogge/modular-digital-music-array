// What every utsikt track list's root (trackListView.ts, ADR-072) is given by the page: the node its rows'
// effects ask (core.js's actions, lists.js's menu and editor), the world around it (the root font size
// its rows' height is made from among it), the store's snapshot
// its rows are drawn from, and the widths the user left its columns at. One place for them, for queue.js
// and views.js now and the other lists' pages next (#274 S3).
import { trackTitle } from "./logic.js";
import { actions, confirmDlg, getKeyNotation, reportFault, setOf, store } from "./core.js";
import { editFrom, previewAction, trackMenu } from "./lists.js";
import { setSort } from "./narrow.js";
import { parseWidths, widthsKey } from "./trackListLogic.js";
import { browserStorage } from "./storage.js";
import { pageFrames } from "./pageFrames.js";

const QUICK_RUN = { now: actions.playNow, next: actions.queueNext, last: actions.queueLast };

/** What a root's effects ask of the node, the menu and the editor. */
export const rootNode = {
  edit: (expect, next, label) => actions.editQueue(expect.slice(), next.slice(), label),
  queue: (quick, t) => QUICK_RUN[quick](setOf([t]), trackTitle(t)),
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
