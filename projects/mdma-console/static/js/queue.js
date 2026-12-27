// Up next: the roots of upNext.ts (on utsikt, ADR-071), the Up next panels in the desktop full player and
// the `queue` view, which this file mounts and feeds from one snapshot of the store, with Clear's clicks;
// the view's narrowing bar (narrow.js), which stays DOM; its Recently played section (recentlyPlayed.ts,
// on utsikt, ADR-072), fed with the history's pages; and the queue count badges.
//
// Every edit goes through actions.editQueue(expect, next, label), from upNext.ts's effects. Nothing here
// touches playback.
import { $$, api, h, on, reportFault, store } from "./core.js";
import { onView, route } from "./router.js";
import { reason } from "./errors.js";
import { btn } from "./lists.js";
import { historyLoader, startedAPlay } from "./historyLogic.js";
import { narrowedView, matchSet, clearNarrowing } from "./narrow.js";
import { keptWidths, rowSource, world } from "./rowWorld.js";
import { LIST_ID, narrowOf, upNextPanel, upNextView } from "./upNext.js";
import { HISTORY_ID, recentlyPlayed } from "./recentlyPlayed.js";

const KEY = "queue"; // the Up next view's key in store.nb

/* ------------------------------------------------------------ recently played */

/**
 * The Recently played section below Up next (ADR-017 §2.10): what the node's library lists as played,
 * newest first, 50 at a time, drawn by its root (recentlyPlayed.ts). It starts over when the playing
 * track changes (a new play is the newest entry). Returns { el, reload(), sync(), dispose() }.
 */
function historySection() {
  const el = h("section", { class: "qhistory" });
  const loader = historyLoader(
    (path) => api(path),
    () => sync(),
  );
  /** The pages as they stand, and the store, for the root. */
  const source = () => {
    const s = loader.state();
    const pages = { loaded: s.loaded, busy: s.busy, error: s.error ? reason(s.error) : null, failed: s.failed, more: s.more };
    return { ...rowSource(), plays: s.rows, pages };
  };
  const root = recentlyPlayed(el, source(), keptWidths(HISTORY_ID), { ...world(), load: (op) => (op === "retry" ? loader.retry() : loader.more()) });
  const sync = () => root.dispatch({ type: "history-synced", ...source() });
  return { el, reload: () => loader.reload(), sync, dispose: root.stop };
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
 * What Up next's roots read from the store: Up next, and what every list's rows read (rowWorld.js). The
 * store's queue is replaced on each change, never edited (core.js applyQueue), so a root holds it as it is.
 */
const synced = () => ({ items: store.player.queue, ...rowSource() });

/** Each mounted root of Up next, by its box: the [data-queue] panels, and the view while its route is shown. */
const roots = new Map();

function mountPanels() {
  const widths = keptWidths(LIST_ID);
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
      const upNext = upNextView(box, synced(), keptWidths(LIST_ID), { ...world(), clearNarrowing: () => clearNarrowing(KEY) });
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
        render: (state, ctx) => upNext.dispatch({ type: "narrowed", narrow: narrowOf(state, ctx) }),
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
        else history.sync();
        before = after;
      });
      onView("tracks", () => {
        view.refresh();
        history.sync();
      });
      onView("notation", history.sync); // the Key column
      onView("marks", history.sync); // the heart, the chips and the energy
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
