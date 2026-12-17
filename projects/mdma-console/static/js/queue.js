// Up next: the `queue` view, the Up next panel in the desktop full player, row actions (menu,
// swipe-left remove, drag reorder), Clear, and the queue count badges.
//
// Every edit goes through actions.editQueue(expect, next, label) where `expect` is the snapshot the
// rendered rows were built from and `next` is computed with logic.js by INDEX (the same track may
// be queued twice). Nothing here touches playback.
import { moveToNext, removeAt, reorder, isIdle, trackTitle, coverUrlOf, placeholderTrack } from "./logic.js";
import { art } from "./art.js";
import { $$, actions, confirmDlg, h, icon, on, onView, plural, route, store } from "./core.js";
import { trackList } from "./trackList.js";
import { reorderAllowed } from "./trackListLogic.js";
import { narrowedView, matchSet, clearNarrowing } from "./narrow.js";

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
  const had = box.querySelector(".trow:focus");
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
    box.appendChild(h("div", { class: "empty", html: "<b>Nothing queued</b>Open any track and choose Queue next or Queue last." }));
    return;
  }
  const nw = opts.narrow;
  const filtered = !!nw && !!nw.set;
  box.classList.toggle("filtered", filtered);
  const visible = queueTracks(snap).filter((t) => !filtered || nw.set.has(t.hash));
  if (filtered) box.appendChild(filterBar(visible.length, snap.length, nw.failed, nw.onClear));
  if (visible.length) box._list = trackList(box, visible, { listId: "queue", ...queueRow(snap, filtered) });
  if (focusAt !== null) box.querySelector('li[data-at="' + focusAt + '"] .trow')?.focus({ preventScroll: true });
}

/* ------------------------------------------------------------ clear + badges */

function clearQueue() {
  const snap = store.player.queue.slice();
  if (!snap.length) return;
  const go = () => edit(snap, [], "Cleared Up next");
  if (snap.length > 5) confirmDlg("Clear Up next?", "This removes " + plural(snap.length, "song") + " from Up next.", "Clear", go);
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

function renderPanels() {
  for (const box of $$("[data-queue]")) renderRows(box, { showNow: false });
}

/** Wire Clear, keep the counts and the Up next panels drawn, and register the Up next view. app.js calls it. */
export function init() {
  document.addEventListener("click", (e) => {
    const c = e.target.closest("[data-clear]");
    if (!c) return;
    e.stopPropagation();
    clearQueue();
  });

  on("queue", () => {
    updateCounts();
    renderPanels();
  });
  on("player", renderPanels);
  on("tracks", renderPanels);
  updateCounts();
  renderPanels();

  /* ------------------------------------------------------------ the view */

  route(
    "queue",
    (root) => {
      const clear = h("button", { class: "btn ghost", onclick: clearQueue }, [icon("trash", "sm"), "Clear"]);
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
      view.refresh({ bar: true });
      // Queue, player and catalogue changes keep the bar (and its typing) as it is.
      onView("queue", () => view.refresh());
      onView("player", () => view.refresh());
      onView("tracks", () => view.refresh());
      return view.dispose;
    },
    { nav: "queue" },
  );
}
