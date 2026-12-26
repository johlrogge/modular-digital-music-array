// Up next: the `queue` view with its DOM rows (trackList.js: menu, swipe-left remove, drag reorder),
// the Up next panels in the desktop full player (upNext.ts, on utsikt: this file feeds them the store
// and Clear's clicks), Clear, and the queue count badges.
//
// Every edit goes through actions.editQueue(expect, next, label) where `expect` is the snapshot the
// rendered rows were built from and `next` is computed with logic.js by INDEX (the same track may
// be queued twice). Nothing here touches playback.
import { moveToNext, removeAt, reorder, isIdle, trackTitle, coverUrlOf, placeholderTrack } from "./logic.js";
import { art } from "./art.js";
import { $$, actions, api, confirmDlg, getKeyNotation, h, on, onView, plural, reportFault, route, setOf, store } from "./core.js";
import { reason } from "./errors.js";
import { trackList } from "./trackList.js";
import { btn, editFrom, emptyNote, focusedRow, previewAction, rowAt, trackMenu } from "./lists.js";
import { historyLoader, historyRows, playedText, startedAPlay } from "./historyLogic.js";
import { parseWidths, reorderAllowed, widthsKey } from "./trackListLogic.js";
import { narrowedView, matchSet, clearNarrowing } from "./narrow.js";
import { browserStorage } from "./storage.js";
import { clearAsk, clearEdit, LIST_ID, upNextPanel } from "./upNext.js";

const KEY = "queue"; // the Up next view's key in store.nb

/* ------------------------------------------------------------ rows */

const meta = (hash) => store.tracks.get(hash) || null;
const titleOf = trackTitle;

function edit(snap, next, label) {
  return actions.editQueue(snap, next, label);
}

/** Remove the row of `snap` at index `i`. */
function removeRow(snap, i) {
  const t = meta(snap[i]);
  return edit(snap, removeAt(snap, i), 'Removed "' + titleOf(t) + '"');
}

function trackArt(t) {
  return art(t ? t.album || t.title || "?" : "?", { cover: t ? coverUrlOf(t) : null });
}

/**
 * The Up next rows as tracks, each carrying `at`, its index in `snap`: a queue may hold a track
 * twice, and a filtered list lacks some, so every edit goes by that index, never by hash or by
 * the row's place on screen. A hash the catalogue lacks is a placeholder.
 */
const queueTracks = (snap) => snap.map((hash, at) => ({ ...(store.tracks.get(hash) || placeholderTrack(hash)), at }));

/** The keyboard move in flight, { from, to } (queue indexes): the redraw it causes puts the focus on the row at `to`. */
let moved = null;

/** The row shape of Up next (trackList.js): Move to next and Remove in the menu, swipe left removes, the handle reorders. */
function queueRow(snap, filtered) {
  return {
    sub: "artist",
    markCurrent: false,
    quick: { label: "Remove", icon: "trash", dir: "left", run: (t) => removeRow(snap, t.at) }, // Undo comes with the edit
    extra: (t) => [
      ...(t.at > 0 ? [["next-up", "Move to next", () => edit(snap, moveToNext(snap, t.at), 'Moved "' + titleOf(t) + '" to next')]] : []),
      ["trash", "Remove from Up next", () => removeRow(snap, t.at)],
    ],
    reorder: {
      enabled: () => reorderAllowed({ count: snap.length, filtered }),
      // `from` and `to` are queue indexes (trackList's moveTargets). A move by key keeps the focus on the row, wherever it lands.
      onMove: async (from, to, via) => {
        if (via && via.focus) moved = { from, to };
        // `moved` is cleared where renderRows consumes it, or here when the edit did not happen.
        const ok = await edit(snap, reorder(snap, from, to), 'Moved "' + titleOf(meta(snap[from])) + '"');
        if (ok === false) moved = null;
        return ok;
      },
      disabledHint: "Reordering is off while filtered",
    },
  };
}

/** The bar that says Up next is filtered, how much is shown, why reordering is off, and clears it. */
function filterBar(shown, total, failed, onClear) {
  return h("div", { class: "qfilter", role: "status" }, [
    h("div", { class: "msg" }, [
      "Showing " + shown + " of " + total + " · filtered",
      h("span", { class: "sub", text: failed ? "Search failed, nothing shown" : "Reordering is off while filtered" }),
    ]),
    h("button", { class: "btn ghost", onclick: onClear }, ["Show all"]),
  ]);
}

/**
 * Render the Up next rows into `box`. opts.showNow: include the Now playing row.
 * opts.narrow (the Up next view only): { set, failed, onClear }. `set` is the server's Set of
 * matching hashes (null: no search or filter on); a row is visible when its hash is in it. While
 * narrowed (or failed) the filtered bar shows and drag-reordering is off. The side panels never narrow.
 */
function renderRows(box, opts = {}) {
  const p = store.player;
  const snap = p.queue.slice();
  // A row that has the focus gets it back once the rows are drawn anew: the same index, or after a
  // keyboard move (Alt+Up / Down) the index it moved to.
  const had = focusedRow(box);
  let focusAt = had ? Number(had.closest("li").dataset.at) : null;
  const key = snap.join("\n");
  if (focusAt !== null && moved && moved.from === focusAt && box._key !== key) {
    focusAt = moved.to;
    moved = null;
  }
  box._key = key;
  if (box._list) box._list.destroy(); // the rows are drawn anew: a drag that began on an old one is over
  box._list = null;
  box.innerHTML = "";
  if (opts.showNow && !isIdle(p) && p.now) {
    const t = meta(p.now);
    box.appendChild(h("div", { class: "q-label", text: "Now playing" }));
    box.appendChild(
      h("div", { class: "qnow" }, [
        trackArt(t),
        h("div", { style: "min-width:0" }, [h("div", { class: "t", text: titleOf(t) }), h("div", { class: "m", text: t && t.artist ? t.artist : "" })]),
        h("span", { class: "eq", "aria-hidden": "true" }, [h("i"), h("i"), h("i")]),
      ]),
    );
  }
  box.appendChild(h("div", { class: "q-label", text: (isIdle(p) && snap.length ? "Ready · " : "Next · ") + plural(snap.length, "song") }));
  if (!snap.length) {
    box.appendChild(emptyNote("Nothing queued", "Open any track and choose Queue next or Queue last."));
    return;
  }
  const nw = opts.narrow;
  const filtered = !!nw && !!nw.set;
  box.classList.toggle("filtered", filtered);
  const visible = queueTracks(snap).filter((t) => !filtered || nw.set.has(t.hash));
  if (filtered) box.appendChild(filterBar(visible.length, snap.length, nw.failed, nw.onClear));
  if (visible.length) box._list = trackList(box, visible, { listId: "queue", ...queueRow(snap, filtered) });
  if (focusAt !== null) rowAt(box, focusAt)?.focus({ preventScroll: true });
}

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

/* ------------------------------------------------------------ clear + badges */

/** The view's Clear: the live Up next, asked first over upNext.ts's limit, as the panels' Clear. */
function clearQueue() {
  const snap = store.player.queue.slice();
  if (!snap.length) return;
  const cleared = clearEdit(snap);
  const go = () => edit(snap, cleared.next.slice(), cleared.label);
  const ask = clearAsk(snap.length);
  if (ask) confirmDlg(ask.title, ask.text, ask.ok, go);
  else go();
}

/** Show the Up next count on every [data-qcount] pill (hidden when Up next is empty). */
export function updateCounts() {
  const n = store.player.queue.length;
  for (const e of $$("[data-qcount]")) {
    e.textContent = n ? String(n) : "";
    e.hidden = !n;
  }
}

/* ------------------------------------------------------------ the panels (upNext.ts) */

/**
 * What the panels read from the store: Up next, the player, the catalogue, the macros and the key notation.
 * Nothing in it is a pass over Up next: the store's queue is replaced on each change, never edited (core.js
 * applyQueue), so the panel holds it as it is, and it reads the catalogue for the rows it draws alone.
 */
function synced() {
  const p = store.player;
  return { queue: p.queue, player: { ...p }, tracks: store.tracks, macros: store.macros.slice(), notation: getKeyNotation() };
}

const QUICK_RUN = { now: actions.playNow, next: actions.queueNext, last: actions.queueLast };

/** What a panel's effects ask of the node, the menu and the editor. */
const panelNode = {
  edit: (expect, next, label) => edit(expect.slice(), next.slice(), label),
  queue: (quick, t) => QUICK_RUN[quick](setOf([t]), trackTitle(t)),
  mark: (t, mark, on) => (on ? actions.mark : actions.unmark)(t.hash, trackTitle(t), mark),
  preview: (t) => previewAction(t).run(),
  editor: (row, t) => editFrom(row, t),
  // The row draws its own `opening` mark (trackRow.ts), for its menu and the submenus its items open at
  // the same anchor: the overlay layer leaves its class alone, and the panel's state is told of each.
  menu: (anchor, t, extra, onOpen, onClose) => {
    const marked = { onClose, drawsMark: true };
    trackMenu(anchor, t, extra.map((e) => [...e]), { ...marked, submenu: { ...marked, onOpen } });
  },
};

/** Each [data-queue] panel, and the dispatch of the utsikt App that draws it. */
const panels = new Map();

function mountPanels() {
  const widths = parseWidths(browserStorage.get(widthsKey(LIST_ID)));
  for (const box of $$("[data-queue]")) {
    const world = { doc: document, schedule: (draw) => requestAnimationFrame(draw), report: reportFault, confirm: confirmDlg, node: panelNode };
    panels.set(box, upNextPanel(box, synced(), widths, world));
  }
}

const syncPanels = () => {
  const now = synced();
  for (const dispatch of panels.values()) dispatch({ type: "synced", ...now });
};

/** The panel a Clear button belongs to: the one in the nearest ancestor that holds one. */
function panelOf(button) {
  for (let at = button.parentElement; at; at = at.parentElement) {
    const box = at.querySelector("[data-queue]");
    if (box) return panels.get(box) || null;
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

  mountPanels();
  on("queue", () => {
    updateCounts();
    syncPanels();
  });
  on("player", syncPanels);
  on("tracks", syncPanels);
  on("notation", syncPanels); // the Key column
  on("marks", syncPanels); // the heart, the chips and the energy
  updateCounts();

  /* ------------------------------------------------------------ the view */

  route(
    "queue",
    (root) => {
      const clear = btn("trash", "Clear", { class: "ghost", onclick: clearQueue });
      root.appendChild(h("div", { class: "topbar" }, [h("h1", { text: "Up next" }), clear]));
      const box = h("div", { class: "qview" });
      const onClear = () => clearNarrowing(KEY);
      // The controller owns the bar, the stale guard and the failure policy, and rebuilds the bar
      // (badge, chips, text) when this view's filters change or Clear is pressed.
      const view = narrowedView({
        key: KEY,
        placeholder: "Filter Up next",
        fetch: matchSet,
        render: (state) => {
          const failed = state.kind === "failed";
          // On failure show no rows (an empty set), never the unfiltered list.
          const set = failed ? new Set() : state.kind === "matched" ? state.data : null;
          renderRows(box, { showNow: true, narrow: { set, failed, onClear } });
        },
      });
      root.appendChild(view.el);
      root.appendChild(box);
      const history = historySection();
      root.appendChild(history.el);
      history.reload();
      view.refresh({ bar: true });
      // Queue, player and catalogue changes keep the bar (and its typing) as it is.
      onView("queue", () => view.refresh());
      let before = { ...store.player };
      onView("player", () => {
        view.refresh();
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
        history.dispose();
        view.dispose();
      };
    },
    { nav: "queue" },
  );
}
