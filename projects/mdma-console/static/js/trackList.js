// The one track list: Library, Up next, playlists, albums, artists, Marked and both workbench panes
// are made by trackList() (and narrowedTracks(), the narrowing bar over it). The columns of each list
// are a preset (trackListLogic.js); this file is the thin UI over that logic: the header (sortable,
// with column resizers), the width variable the header and every row read, the drag handle that is
// always the first cell on the left, and the paged rows (lists.js trackRow / pagedList).
//
// Layout follows the list's own width, measured here (ResizeObserver): below COMPACT_PX the wrapper
// gets .compact (no header, no resizers, titles may wrap), otherwise the columns that do not fit are
// hidden. Widths: one CSS variable `--tlist-cols` on the wrapper. A resize writes only that variable
// (rAF-throttled) and never redraws rows; the widths are kept per list in localStorage.
//
// Nothing here runs at import time.
import { h, store, onView } from "./core.js";
import { sortTracks } from "./logic.js";
import { pagedList, emptyNote, setRove, rowFocus, rowRove, rowsOfKey, STEP } from "./lists.js";
import { narrowedView, matchSet, setSort, searchFailedNote, FILTERS_EMPTY_NOTE } from "./narrow.js";
import { columnsFor, gridTemplate, visibleColumns, actionsPxFor, tradeWidths, tradePartner, resetWidth, parseWidths, serializeWidths, widthsKey, ariaSort, dropIndex, dropEdge, stepTarget, moveTargets, isCompact, MAX_PX } from "./trackListLogic.js";

/** localStorage that never throws (private mode, quota): a width that cannot be kept is just not kept. */
const browserStorage = {
  get(key) {
    try {
      return localStorage.getItem(key);
    } catch {
      return null;
    }
  },
  set(key, value) {
    try {
      localStorage.setItem(key, value);
    } catch {
      /* not kept */
    }
  },
};

/** How far one arrow key press moves a column's edge, in px. */
const KEY_STEP = 8;
/** What a reorderable row answers to besides the row keys (aria-keyshortcuts), and the menu's two moves. */
const REORDER_KEYS = "Alt+ArrowUp Alt+ArrowDown";
const MOVE_ITEMS = [
  [-1, "up", "Move up (Alt+↑)"],
  [1, "down", "Move down (Alt+↓)"],
];

/* ============================================================ reorder */

/** The nearest ancestor of `el` that scrolls by itself, or null for the page. */
function scrollerOf(el) {
  for (let p = el.parentElement; p; p = p.parentElement) {
    const oy = getComputedStyle(p).overflowY;
    if ((oy === "auto" || oy === "scroll") && p.scrollHeight > p.clientHeight) return p;
  }
  return null;
}

/**
 * Make the handle of `row` (the first cell, left) drag the row `li` within `ul`: pointer events from
 * the handle only (a pointer captured by it, so it works with touch and mouse alike), a line where
 * the row will land, the list scrolling by itself near its edge. Dropping calls reorder.onMove(from,
 * to) with the rows' own indexes (moveTargets). Escape, a lost pointer capture and the list going
 * away (`drag.active()`) cancel it. Alt+Up / Alt+Down on the row move it by a step, onMove(from, to, { focus: true }).
 * `rows` are the list's rows, `drag` is { active } shared by the list's rows.
 */
function attachReorder(li, row, ul, reorder, rows, drag) {
  const handle = row.querySelector(".handle");
  if (!handle) return;
  const items = () => Array.from(ul.children).filter((c) => c.tagName === "LI"); // rows loaded while scrolling count
  handle.addEventListener("click", (e) => e.stopPropagation());
  handle.addEventListener("touchstart", (e) => e.stopPropagation(), { passive: true }); // not the row's swipe
  handle.addEventListener("pointerdown", (e) => {
    if (!reorder.enabled() || (e.pointerType === "mouse" && e.button !== 0)) return;
    e.preventDefault();
    e.stopPropagation();
    if (drag.active) drag.active();
    handle.setPointerCapture(e.pointerId);
    const from = items().indexOf(li);
    const scroller = scrollerOf(ul);
    const line = h("div", { class: "tlist-drop", "aria-hidden": "true", hidden: "" });
    ul.appendChild(line);
    li.classList.add("dragging");
    let to = from;
    let y = e.clientY;
    let raf = 0;
    let over = false;
    const aim = () => {
      const all = items();
      to = dropIndex(y, all.map((it) => { const r = it.getBoundingClientRect(); return r.top + r.height / 2; }), from);
      const edge = dropEdge(from, to);
      line.hidden = !edge;
      if (edge) {
        const r = all[to].getBoundingClientRect();
        line.style.top = (edge === "bottom" ? r.bottom : r.top) - ul.getBoundingClientRect().top + "px";
      }
    };
    const tick = () => {
      raf = requestAnimationFrame(tick);
      const edge = 56;
      const box = scroller ? scroller.getBoundingClientRect() : { top: 0, bottom: window.innerHeight };
      const dy = y < box.top + edge ? y - (box.top + edge) : y > box.bottom - edge ? y - (box.bottom - edge) : 0;
      if (!dy) return;
      const step = Math.max(-18, Math.min(18, dy / 3));
      if (scroller) scroller.scrollTop += step;
      else window.scrollBy(0, step);
      aim();
    };
    const move = (ev) => {
      y = ev.clientY;
      aim();
    };
    const end = (commit) => {
      if (over) return;
      over = true;
      drag.active = null;
      cancelAnimationFrame(raf);
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", up);
      handle.removeEventListener("pointercancel", cancel);
      handle.removeEventListener("lostpointercapture", cancel);
      document.removeEventListener("keydown", key, true);
      line.remove();
      li.classList.remove("dragging");
      if (commit && to !== from) reorder.onMove(...moveTargets(rows, from, to));
    };
    const up = () => end(true);
    const cancel = () => end(false);
    const key = (ev) => {
      if (ev.key !== "Escape") return;
      ev.preventDefault();
      end(false);
    };
    drag.active = cancel;
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", up);
    handle.addEventListener("pointercancel", cancel);
    handle.addEventListener("lostpointercapture", cancel);
    document.addEventListener("keydown", key, true);
    raf = requestAnimationFrame(tick);
  });
  row.addEventListener("keydown", (e) => {
    if (e.target !== row || !e.altKey || e.ctrlKey || e.metaKey || !STEP[e.key] || !reorder.enabled()) return;
    const at = items().indexOf(li);
    const to = stepTarget(at, STEP[e.key], items().length);
    if (to === null) return;
    e.preventDefault();
    reorder.onMove(...moveTargets(rows, at, to), { focus: true });
  });
}

/* ============================================================ the list */

/**
 * Draw `rows` (tracks, or unavailable playlist lines) into `container` as a track list.
 * o.listId: the preset (trackListLogic PRESETS) and the key the widths are remembered under.
 * o.columns: override the preset's columns. o.sortable / o.onSort(sortKey): the header sorts.
 * o.reorder: { enabled(), onMove(from, to, via), disabledHint }: a drag handle first, left; menu Move up / Move down and
 * Alt+Up / Alt+Down. `from` and `to` are the rows' own `at` indexes (a row without one: its place); via.focus is
 * set when the keyboard asked, so the owner can put the focus back on the row at `to`. Every row <li> has data-at.
 * o.initial: rows to draw first. o.storage: { get, set } for the widths (default: localStorage).
 * The rest (sub, quick, extra, end, decorate, preview, previewing, number, markCurrent) goes to trackRow.
 * Returns { count(), destroy() }.
 */
export function trackList(container, rows, o = {}) {
  const listId = o.listId || "library";
  const all = o.columns || columnsFor(listId);
  const storage = o.storage || browserStorage;
  const reorder = o.reorder || null;
  let widths = parseWidths(storage.get(widthsKey(listId)));
  const wrap = h("div", { class: "tlist" + (reorder ? " has-handle" : ""), "data-list": listId });
  container.appendChild(wrap);

  let raf = 0;
  let lastW = -1;
  let shownCols = all; // the columns that fit, as last painted
  let hidden = new Set(); // ids of the columns that do not fit
  let activeRz = null; // the separator being used: only its aria-valuenow is kept up to date
  const heads = new Map(); // column id -> its header cell
  const rzs = new Map(); // column id -> its resizer
  const describe = (rz) => {
    const px = Math.round(heads.get(rz.dataset.col).getBoundingClientRect().width);
    rz.setAttribute("aria-valuenow", String(px));
    rz.setAttribute("aria-valuetext", px + " pixels");
  };
  const paint = () => {
    raf = 0;
    const px = wrap.clientWidth;
    lastW = px;
    const compact = isCompact(px);
    const opts = { handle: !!reorder, actionsPx: actionsPxFor(!!o.end) };
    const shown = compact || !px ? all : visibleColumns(all, px, widths, opts);
    shownCols = shown;
    wrap.classList.toggle("compact", compact);
    const now = new Set(all.filter((c) => !shown.includes(c)).map((c) => c.id));
    if (now.size !== hidden.size || [...now].some((id) => !hidden.has(id))) {
      hidden = now;
      for (const el of wrap.querySelectorAll("[data-col]")) el.hidden = hidden.has(el.dataset.col);
    }
    // A grip with nothing to trade with (the column before actions, or its neighbour is hidden) is not a control.
    for (const [id, rz] of rzs) rz.hidden = !tradePartner(shown, id);
    wrap.style.setProperty("--tlist-cols", gridTemplate(shown, widths, opts));
    if (activeRz) describe(activeRz);
  };
  const schedule = () => {
    if (!raf) raf = requestAnimationFrame(paint);
  };
  const keep = () => storage.set(widthsKey(listId), serializeWidths(widths));

  function resizer(c, th) {
    const rz = h("span", { class: "rz", role: "separator", "data-col": c.id, "aria-orientation": "vertical", "aria-label": "Resize " + c.label + " column", tabindex: "0", "aria-valuemin": String(c.minPx), "aria-valuemax": String(MAX_PX) });
    const width = () => th.getBoundingClientRect().width;
    const use = () => {
      activeRz = rz;
      describe(rz);
    };
    // Drag this column's right divider by dx, trading room with the next column (its widths when the drag began).
    const trade = () => {
      const partner = tradePartner(shownCols, c.id);
      if (!partner) return null;
      // Whole px: a zoomed page measures fractions, which must not be stored.
      const a = Math.round(width());
      const b = Math.round(heads.get(partner).getBoundingClientRect().width);
      return (dx) => {
        widths = tradeWidths(widths, c.id, a, partner, b, dx);
        schedule();
      };
    };
    const release = () => {
      if (activeRz === rz) activeRz = null;
    };
    rzs.set(c.id, rz);
    rz.addEventListener("focus", use);
    rz.addEventListener("blur", release);
    rz.addEventListener("click", (e) => e.stopPropagation());
    rz.addEventListener("pointerdown", (e) => {
      if (e.pointerType === "mouse" && e.button !== 0) return;
      e.preventDefault();
      e.stopPropagation();
      rz.setPointerCapture(e.pointerId);
      use();
      const x0 = e.clientX;
      const dragBy = trade() || (() => {});
      let over = false;
      const move = (ev) => dragBy(ev.clientX - x0);
      const done = () => {
        if (over) return;
        over = true;
        rz.removeEventListener("pointermove", move);
        rz.removeEventListener("pointerup", done);
        rz.removeEventListener("pointercancel", done);
        rz.removeEventListener("lostpointercapture", done);
        if (document.activeElement !== rz) release();
        keep();
      };
      rz.addEventListener("pointermove", move);
      rz.addEventListener("pointerup", done);
      rz.addEventListener("pointercancel", done);
      rz.addEventListener("lostpointercapture", done);
    });
    rz.addEventListener("keydown", (e) => {
      if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
        e.preventDefault();
        const by = trade();
        if (by) {
          by(e.key === "ArrowLeft" ? -KEY_STEP : KEY_STEP);
          // Paint now, not next frame: the next press measures what this one made, so two in a frame both count.
          cancelAnimationFrame(raf);
          paint();
        }
      } else if (e.key === "Enter") {
        e.preventDefault();
        widths = resetWidth(widths, c.id);
        schedule();
      } else return;
      keep();
    });
    rz.addEventListener("dblclick", () => {
      widths = resetWidth(widths, c.id);
      schedule();
      keep();
    });
    return rz;
  }

  // The header is a group of controls, not a table row: the rows are not a table either.
  const head = h("div", { class: "thead", role: "group", "aria-label": "Columns" });
  if (reorder) head.appendChild(h("span", { "data-col": "handle" }));
  for (const c of all) {
    const th = h("div", { class: "th", "data-col": c.id });
    if (o.sortable && c.sortKey) {
      const sort = ariaSort(c.sortKey, store.sort);
      th.appendChild(h("button", { "data-sort": sort, "aria-label": sort === "none" ? c.label : c.label + ", sorted " + sort, onclick: () => o.onSort(c.sortKey) }, [c.label]));
    } else {
      th.appendChild(h("span", { class: "lab", text: c.label }));
    }
    if (!c.fixed) th.appendChild(resizer(c, th));
    heads.set(c.id, th);
    head.appendChild(th);
  }
  wrap.appendChild(head);

  // The rows. A list that reorders adds the move items to every menu and wires the handle.
  const drag = { active: null };
  const moves = (i) =>
    !reorder || !reorder.enabled()
      ? []
      : MOVE_ITEMS.flatMap(([step, iconId, label]) => {
          const to = stepTarget(i, step, rows.length);
          return to === null ? [] : [[iconId, label, () => reorder.onMove(...moveTargets(rows, i, to))]];
        });
  // trackRow decorates a row before pagedList appends it to its ul, so the ul is looked up from the wrapper.
  const ul = () => wrap.querySelector("ul.trows");
  const rowOpts = {
    ...o,
    columns: all,
    reorder,
    hidden: (id) => hidden.has(id),
    extra: (t, i) => [...(o.extra ? o.extra(t, i) : []), ...moves(i)],
    decorate: (li, row, t, i) => {
      li.dataset.at = String(t.at ?? i);
      if (reorder) {
        attachReorder(li, row, ul(), reorder, rows, drag);
        if (reorder.enabled()) row.setAttribute("aria-keyshortcuts", [row.getAttribute("aria-keyshortcuts"), REORDER_KEYS].filter(Boolean).join(" "));
      }
      if (o.decorate) o.decorate(li, row, t, i);
    },
  };
  const list = pagedList(wrap, rows, rowOpts);

  let ro = null;
  if (typeof ResizeObserver !== "undefined") {
    ro = new ResizeObserver(() => {
      if (wrap.clientWidth !== lastW) schedule();
    });
    ro.observe(wrap);
  }
  paint();

  return {
    count: () => list.count(),
    destroy() {
      if (drag.active) drag.active(); // a drag of a row that is drawn away never ends by itself
      list.destroy();
      if (ro) ro.disconnect();
      if (raf) cancelAnimationFrame(raf);
    },
  };
}

/* ============================================================ narrowed track pane */

/**
 * A narrowing bar and a track list, with no page chrome: what an album, artist or playlist page
 * and the workbench are made of. Subscribes to "tracks" and "player" itself; call dispose() from
 * the view's cleanup.
 * o.key: view key. o.instance: the name shown (resets the key's narrowing when it changes).
 * o.listId: the list's preset (trackListLogic PRESETS). o.placeholder. o.tracks(): the tracks in
 * natural order, evaluated on each draw; empty when unknown or the catalogue is not loaded.
 * o.order: "natural" keeps o.tracks() order (no sortable header); "global" follows the global sort.
 * o.row: { sub: "artist"|"album", number(t), extra(t, i), quick, end(t, i), decorate(li, row, t, i),
 * reorder } as for trackList.
 * o.fetch(text, f): the lookup instead of narrow.js matchSet, with o.setOf(data) the Set of hashes in its
 * answer (default: the answer is the Set). o.relative (see narrowedView) and o.filtersHint(state, { text, f,
 * nFilters }): a line for filters that leave nothing, or null for the standard note. refreshSoon(opts) is refresh, debounced.
 * o.above(rows): node between the bar and the column header, or null.
 * o.empty: { missing() -> [title, text, link?] when o.tracks() is empty, none: [title, text] when
 * the text leaves nothing }. Filters and failed searches use the standard notes.
 * o.onChange({ all, rows, narrowed, failed }): after every draw; rows are the displayed tracks in
 * displayed order, which is what buttons next to the pane must act on.
 * Returns { el, rows(), narrowed(), refresh(opts), dispose() }: refresh(opts) redraws from
 * o.tracks() again (opts as for narrowedView's refresh) for a page whose tracks changed under it,
 * and resolves once the rows are drawn. narrowed() says whether the rows being drawn (or last
 * drawn) are a narrowed set: row callbacks may read it.
 */
export function narrowedTracks(o) {
  const row = o.row || {};
  const global = o.order === "global";
  const el = h("div");
  let view = null;
  let list = null;
  let shown = [];
  let isNarrowed = false;

  function stop() {
    if (view) view.dispose();
    view = null;
    if (list) list.destroy();
    list = null;
  }

  function report(info) {
    shown = info.rows;
    if (o.onChange) o.onChange(info);
  }

  function mount() {
    stop();
    el.innerHTML = "";
    const all = o.tracks();
    if (!all.length) {
      isNarrowed = false;
      el.appendChild(emptyNote(...o.empty.missing()));
      report({ all, rows: [], narrowed: false, failed: false });
      return;
    }
    const region = h("div");

    function draw(state, { keep, narrowed, nFilters, text, f }) {
      const everything = o.tracks();
      const failed = state.kind === "failed";
      isNarrowed = narrowed && !failed;
      const set = state.kind === "matched" ? (o.setOf ? o.setOf(state.data) : state.data) : null;
      // The server's set covers text, tempo, key and added; here it is only intersected.
      const ts = failed ? [] : everything.filter((t) => !set || set.has(t.hash));
      const rows = global ? sortTracks(ts, store.sort.by, store.sort.dir) : ts;

      const initial = keep && list ? list.count() : 0;
      const scrollY = window.scrollY;
      // A row that has the focus gets it back once the rows are drawn anew (a preview changes the
      // player, which redraws, and the keyboard goes on from the row it was on), if it is still there.
      const focused = rowFocus(region);
      const roving = rowRove(region);
      if (list) list.destroy();
      list = null;
      region.innerHTML = "";
      if (failed) {
        region.appendChild(emptyNote(...searchFailedNote(state.error)));
      } else if (!rows.length) {
        const hint = nFilters && o.filtersHint ? o.filtersHint(state, { text, f, nFilters }) : null; // a line of its own for these filters
        region.appendChild(emptyNote(...(hint ? [FILTERS_EMPTY_NOTE[0], hint] : nFilters ? FILTERS_EMPTY_NOTE : o.empty.none)));
      } else {
        const above = o.above ? o.above(rows) : null;
        if (above) region.appendChild(above);
        list = trackList(region, rows, { ...row, listId: o.listId, sortable: global, onSort: (by) => setSort(by), initial });
      }
      if (keep) window.scrollTo(0, scrollY);
      // The Tab stop stays on its row (the focus, when a row had it, takes it there by itself).
      if (roving) {
        const r = rowsOfKey(region, roving.key)[roving.nth];
        if (r) setRove(r);
      }
      if (focused) rowsOfKey(region, focused.key)[focused.nth]?.focus({ preventScroll: true });
      report({ all: everything, rows, narrowed: isNarrowed, failed });
    }

    view = narrowedView({ key: o.key, instance: o.instance, placeholder: o.placeholder, sort: global, fetch: o.fetch || matchSet, relative: o.relative, render: draw });
    el.appendChild(view.el);
    el.appendChild(region);
    return view.refresh({ bar: true });
  }

  // Rows appearing, or all of them vanishing, changes what the pane is (rows or a note): rebuild
  // it then. Otherwise the same state: redraw with `opts`. Resolves when drawn.
  const redraw = (opts) => (view && o.tracks().length > 0 ? view.refresh(opts) : mount());

  mount();

  // The catalogue may arrive after the pane opens, or lose the tracks. Same state: keep rows and
  // scroll, and leave the bar alone while typing. Idle changes redraw the buttons beside it.
  const offs = [
    onView("tracks", () => redraw({ bar: !(view && view.el.contains(document.activeElement)), keep: true })),
    onView("player", () => view && view.refresh({ keep: true })),
    // A mark changed: a list of marked tracks gains or loses rows, and a mark facet's answer is stale.
    onView("marks", () => redraw({ keep: true })),
  ];

  return {
    el,
    rows: () => shown,
    narrowed: () => isNarrowed,
    refresh: redraw,
    refreshSoon: (opts) => view && view.refreshSoon(opts),
    dispose() {
      for (const off of offs) off();
      stop();
    },
  };
}
