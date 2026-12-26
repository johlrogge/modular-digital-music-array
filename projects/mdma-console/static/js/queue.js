// Up next: the roots of upNext.ts (on utsikt, ADR-071), the Up next panels in the desktop full player and
// the `queue` view, which this file mounts and feeds from one snapshot of the store, with Clear's clicks;
// the view's narrowing bar (narrow.js) and its Recently played section, which stay DOM; and the queue
// count badges.
//
// Every edit goes through actions.editQueue(expect, next, label), from upNext.ts's effects. Nothing here
// touches playback.
import { trackTitle } from "./logic.js";
import { $$, actions, api, confirmDlg, getKeyNotation, h, on, onView, reportFault, route, setOf, store } from "./core.js";
import { reason } from "./errors.js";
import { trackList } from "./trackList.js";
import { btn, editFrom, emptyNote, previewAction, trackMenu } from "./lists.js";
import { historyLoader, historyRows, playedText, startedAPlay } from "./historyLogic.js";
import { parseWidths, widthsKey } from "./trackListLogic.js";
import { narrowedView, matchSet, clearNarrowing } from "./narrow.js";
import { browserStorage } from "./storage.js";
import { LIST_ID, narrowOf, upNextPanel, upNextView } from "./upNext.js";

const KEY = "queue"; // the Up next view's key in store.nb

/* ------------------------------------------------------------ recently played */

/**
 * The Recently played section below Up next (ADR-017 §2.10): what the node's library lists as played,
 * newest first, 50 at a time. The rows are ordinary track rows (the same menu), each saying when it was
 * played. It starts over when the playing track changes (a new play is the newest entry).
 * Returns { el, reload(), draw(), dispose() }.
 */
function historySection() {
  const el = h("section", { class: "qhistory" });
  let list = null;
  let gone = false;
  const loader = historyLoader(
    (path) => api(path),
    () => draw(),
  );
  function draw() {
    if (gone) return;
    const s = loader.state();
    if (list) list.destroy();
    list = null;
    el.innerHTML = "";
    el.appendChild(h("div", { class: "q-label", text: "Recently played" }));
    if (s.loaded && !s.rows.length) el.appendChild(emptyNote("Nothing played yet", "Tracks you play show up here."));
    if (s.rows.length) {
      list = trackList(el, historyRows(s.rows, store.tracks), {
        listId: "history",
        sub: "artist",
        markCurrent: false,
        end: (t) => [h("span", { class: "sub played-at", text: playedText(t) })],
      });
    }
    if (s.error) {
      const note = emptyNote("Could not read the history", reason(s.error));
      note.setAttribute("role", "status");
      el.appendChild(note);
    }
    // Retry runs what failed (the first page, a start over, or More); else More continues the list.
    const [text, run] = s.failed ? ["Retry", loader.retry] : s.more ? ["More", loader.more] : [];
    if (run) el.appendChild(h("button", { class: "btn ghost more-history", disabled: s.busy, onclick: () => run() }, [s.busy ? "Loading…" : text]));
  }
  return {
    el,
    reload: () => loader.reload(),
    draw,
    dispose: () => {
      gone = true;
      if (list) list.destroy();
    },
  };
}

/* ------------------------------------------------------------ badges */

/** The [data-qcount] pills (the rail's and the tab bar's, static in app.html): found once, in init(). */
let pills = [];

/** Show the Up next count on every [data-qcount] pill (hidden when Up next is empty). */
function updateCounts() {
  const n = store.player.queue.length;
  for (const e of pills) {
    e.textContent = n ? String(n) : "";
    e.hidden = !n;
  }
}

/* ------------------------------------------------------------ the roots (upNext.ts) */

/**
 * What the roots read from the store: Up next, the player, the catalogue, the macros and the key notation.
 * Nothing in it is a pass over Up next: the store's queue is replaced on each change, never edited (core.js
 * applyQueue), so a root holds it as it is, and it reads the catalogue for the rows it draws alone.
 */
function synced() {
  const p = store.player;
  return { queue: p.queue, player: { ...p }, tracks: store.tracks, macros: store.macros.slice(), notation: getKeyNotation() };
}

const QUICK_RUN = { now: actions.playNow, next: actions.queueNext, last: actions.queueLast };

/** What a root's effects ask of the node, the menu and the editor. */
const rootNode = {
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

/** What every root needs from the page. */
const world = () => ({ doc: document, schedule: (draw) => requestAnimationFrame(draw), report: reportFault, confirm: confirmDlg, node: rootNode, storage: browserStorage });

/** The widths the user left Up next's columns at. */
const keptWidths = () => parseWidths(browserStorage.get(widthsKey(LIST_ID)));

/** Each mounted root of Up next, by its box: the [data-queue] panels, and the view while its route is shown. */
const roots = new Map();

function mountPanels() {
  const widths = keptWidths();
  for (const box of $$("[data-queue]")) roots.set(box, upNextPanel(box, synced(), widths, world()));
}

/** Every mounted root is told of the store, from one snapshot. */
const syncRoots = () => {
  const now = synced();
  for (const dispatch of roots.values()) dispatch({ type: "synced", ...now });
};

/** The panel a Clear button belongs to: the one in the nearest ancestor that holds one. */
function panelOf(button) {
  for (let at = button.parentElement; at; at = at.parentElement) {
    const box = at.querySelector("[data-queue]");
    if (box) return roots.get(box) || null;
  }
  return null;
}

/** Wire Clear, keep the counts and the Up next panels drawn, and register the Up next view. app.js calls it. */
export function init() {
  document.addEventListener("click", (e) => {
    const c = e.target.closest("[data-clear]");
    if (!c) return;
    e.stopPropagation();
    const panel = panelOf(c);
    if (panel) panel({ type: "clear", queue: store.player.queue.slice() }); // the live Up next, newer than the rows maybe
    else reportFault(new Error("Up next: a Clear button with no panel"));
  });

  pills = $$("[data-qcount]");
  mountPanels();
  on("queue", () => {
    updateCounts();
    syncRoots();
  });
  on("player", syncRoots);
  on("tracks", syncRoots);
  on("notation", syncRoots); // the Key column
  on("marks", syncRoots); // the heart, the chips and the energy
  updateCounts();

  /* ------------------------------------------------------------ the view */

  route(
    "queue",
    (root) => {
      const box = h("div", { class: "qview" });
      const upNext = upNextView(box, synced(), keptWidths(), { ...world(), clearNarrowing: () => clearNarrowing(KEY) });
      // The live Up next, as the panels' Clear takes it.
      const clear = btn("trash", "Clear", { class: "ghost", onclick: () => upNext.dispatch({ type: "clear", queue: store.player.queue.slice() }) });
      root.appendChild(h("div", { class: "topbar" }, [h("h1", { text: "Up next" }), clear]));
      // The controller owns the bar, the stale guard and the failure policy, and rebuilds the bar
      // (badge, chips, text) when this view's filters change or Clear is pressed. The match set is
      // the catalogue's, whatever Up next holds: only a filter change or a new catalogue asks again.
      const view = narrowedView({
        key: KEY,
        placeholder: "Filter Up next",
        fetch: matchSet,
        render: (state) => upNext.dispatch({ type: "narrowed", narrow: narrowOf(state) }),
      });
      root.appendChild(view.el);
      root.appendChild(box);
      roots.set(box, upNext.dispatch);
      const history = historySection();
      root.appendChild(history.el);
      history.reload();
      view.refresh({ bar: true });
      let before = { ...store.player };
      onView("player", () => {
        // A play that started is a new entry at the top of Recently played (a preview is none).
        const after = { ...store.player };
        if (startedAPlay(before, after)) history.reload();
        before = after;
      });
      onView("tracks", () => {
        view.refresh();
        history.draw();
      });
      return () => {
        roots.delete(box);
        upNext.stop();
        history.dispose();
        view.dispose();
      };
    },
    { nav: "queue" },
  );
}
