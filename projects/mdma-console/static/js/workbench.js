// The playlist workbench, #/playlist/:name/edit: the library on one side, the playlist on the
// other, both narrowable (ADR-029 keys workbench-lib and workbench-pl). The browser holds no
// rule: it sends ops (ADR-027 §9), redraws from the snapshot every answer carries, and keeps the
// `previous` values it is given so Undo and Redo can send them back (a revert to a whole file).
//
// Narrowing is per view, not per playlist (ADR-029): the search text and filters of workbench-lib
// persist across playlists, so a search carries over to the next playlist you edit. Those of
// workbench-pl belong to one playlist and start over for another.
//
// History: `undo` holds the `previous` of every edit that wrote, newest last (the server leaves
// `previous` out when nothing was written). Undo sends the newest as a revert; the revert's own
// `previous` goes on `redo`, and Redo sends it back the same way. A new edit empties `redo`. A
// conflict empties both: those files are older than what the playlist is now. Each entry also
// holds the insertion cursor saved with it: Undo restores the cursor from before the edit, Redo
// the one after it.
//
// The insertion cursor (ADR-062 section 2, cursorLogic.js) is a gap in the full playlist that
// follows the focus of the playlist pane: after the row that has it, before the first row after one
// step up from it. Adding inserts at that gap and moves the cursor past what was inserted. It lives
// here, in the browser, per open playlist; nothing is stored on the node.
//
// One request at a time: while one is out (and the list is being redrawn from its answer) every
// other edit, Undo or Redo is dropped, never queued. A queued Remove would be sent with a fresh
// version but the position of a list that has since changed.
//
// Preview: a click never interrupts playback irreversibly. The one interruption is preview, which
// always offers Back to what was playing, and this is the one page that offers it. A click on a row
// (either pane) previews its track; a click on the previewing row pauses or resumes it; Back, B or
// the toast's Back action ends it. What a preview holds and goes back to is the node's (ADR-031),
// and so is which track is the preview: every row of it shows as previewing. The previewing row
// expands into a timeline (timeline.js): seek, cues, bar lines and beat steps.
import { $, $$, h, icon, route, store, playlistHref, plural, toast, catalogue, loadPlaylists, actions, editPlaylist, revertPlaylist } from "./core.js";
import { trackTitle, placeholderTrack, editOutcome, insertedCount, addedAndSkipped } from "./logic.js";
import { endCursor, followFocus, escapeCursor, markerFor, gapOf, clampCursor, stepCursor, advance, insertOps, insertedVisible, travelHistory, cursorStatus } from "./cursorLogic.js";
import { emptyNote, rowStep, setRove } from "./lists.js";
import { narrowedTracks } from "./trackList.js";
import { WORKBENCH_LIB_KEY, filtersOf, matchRelative } from "./narrow.js";
import { nearHashes, nearKey, shouldRequery, sidesOf, sideOf, emptyHint } from "./relativeLogic.js";
import { reorderAllowed } from "./trackListLogic.js";
import { NO_MUSIC, NONE, backLink } from "./collections.js";
import { conflictCurrent, failure } from "./errors.js";
import { lifetime } from "./poll.js";
import { load, notes, rowsOf, PLAYLIST_ROW } from "./playlist.js";
import { timeline } from "./timeline.js";

const LIB_KEY = WORKBENCH_LIB_KEY;
const PL_KEY = "workbench-pl";
/** Add `keys` to the row's aria-keyshortcuts (lists.js gave it the row navigation keys). */
const addKeys = (row, keys) => row.setAttribute("aria-keyshortcuts", [row.getAttribute("aria-keyshortcuts"), keys].filter(Boolean).join(" "));
const quoted = (t) => "“" + trackTitle(t) + "”";

/** A small button inside a row. It never opens the row's menu. */
const tool = (id, label, run) =>
  h(
    "button",
    {
      class: "icon-btn more-btn",
      title: label,
      "aria-label": label,
      tabindex: "-1",
      onclick: (e) => {
        e.stopPropagation();
        run();
      },
    },
    [icon(id, "sm")],
  );

/** A button for a history stack: "Undo · 3", disabled while the stack is empty or a request is out. */
function historyButton(name, iconId, stack, run, busy) {
  const label = h("span");
  const el = h("button", { class: "btn", onclick: run }, [icon(iconId, "sm"), label]);
  const paint = () => {
    el.disabled = stack.length === 0 || busy();
    label.textContent = name + (stack.length ? " · " + stack.length : "");
  };
  return { el, paint };
}

function viewWorkbench(root, params) {
  const name = params.name;
  const undo = [];
  const redo = [];
  const wb = h("div", { class: "wb", "data-show": "lib", "aria-busy": "false" });
  let snap = null; // { version, entries }: the last answer of the server
  let busy = false;
  const life = lifetime();
  let libPane = null;
  let plPane = null;
  let cursor = endCursor(); // nothing selected: the end, so adding appends
  const status = h("div", { class: "kicker wb-cursor", role: "status", "aria-live": "polite" });

  const titleOf = (entry) => (entry.status === "Track" ? trackTitle(store.tracks.get(entry.hash) || placeholderTrack(entry.hash)) : "an unavailable line");

  /**
   * Say where an add goes, and draw the marker (cursorLogic markerFor). The status line is read out
   * (`announce`) only when the cursor moved for a reason other than the focus moving, which the
   * screen reader already says: an add, Undo or Redo, a step before the first track, a conflict.
   */
  function paintCursor(announce = false) {
    if (!plPane || !snap) return;
    status.setAttribute("aria-live", announce ? "polite" : "off");
    status.textContent = cursorStatus(cursor, snap.entries, titleOf);
    const items = $$("ul.trows > li[data-at]", plPane.el);
    for (const li of items) li.classList.remove("ins-before", "ins-after");
    const rows = plPane.rows();
    const mark = markerFor(
      gapOf(cursor, snap.entries.length),
      items.map((li) => Number(li.dataset.at)),
      rows.length ? rows[rows.length - 1].at : null,
    );
    const li = mark && items.find((it) => Number(it.dataset.at) === mark.at);
    if (li) li.classList.add(mark.side === "before" ? "ins-before" : "ins-after");
  }
  const setCursor = (next, announce = false) => {
    cursor = next;
    paintCursor(announce);
    syncLibrary();
  };

  // Relative filters (ADR-062 section 3): the library pane asks with the neighbours of the cursor, in the
  // full playlist. `askedNear` is what it last asked with; when the cursor moves or the playlist changes
  // to other neighbours, it asks again (debounced, and a slower earlier answer is dropped: narrowedView).
  let askedNear = null;
  const gap = () => gapOf(cursor, snap.entries.length);
  const lookup = (text, f) => {
    askedNear = nearKey(snap.entries, gap(), sideOf(f));
    return matchRelative(text, f, nearHashes(snap.entries, gap(), sideOf(f)));
  };
  function syncLibrary() {
    if (libPane && snap && shouldRequery(filtersOf(LIB_KEY), snap.entries, gap(), askedNear)) libPane.refreshSoon({ keep: true });
  }

  /** Make the drawn playlist row at full index `at` the list's Tab stop, so tabbing back does not move the cursor. */
  const roveTo = (at) => {
    const row = $(`ul.trows > li[data-at="${at}"] .trow[tabindex]`, plPane.el);
    if (row) setRove(row);
  };

  // A row is previewing when the node says its track is the preview: every row of that track, in
  // both panes, whoever started the preview and however the page got here.
  const isPreviewing = (t) => !!store.player.preview && store.player.now === t.hash;
  const preview = (t) => actions.preview(t.hash, trackTitle(t));
  // The row's menu item says what the click would do (lists.js does it from the same state).
  const previewItem = (t) => {
    const playing = store.player.state === "playing";
    if (!isPreviewing(t)) return ["play", "Preview (P)", () => preview(t)];
    return playing ? ["pause", "Pause preview (P)", actions.pause] : ["play", "Resume preview (P)", actions.resume];
  };
  const previewRow = { preview, previewing: isPreviewing };
  /** A row that is previewing gets the timeline under it. */
  const withTimeline = (li, row, t) => {
    if (isPreviewing(t)) timeline(li, t);
  };

  const undoBtn = historyButton("Undo", "left", undo, () => undoIt(), () => busy);
  const redoBtn = historyButton("Redo", "right", redo, () => redoIt(), () => busy);
  const paintHistory = () => {
    undoBtn.paint();
    redoBtn.paint();
  };

  /** The position of the playlist row that has the focus, or null. */
  const focusedAt = () => {
    const row = $(".trow:focus", plPane.el);
    return row ? Number(row.closest("li").dataset.at) : null;
  };

  /**
   * Put the focus on the first drawn row at position `at` or after it, else on the last drawn row.
   * A narrowed pane lacks some positions and a paged list has not drawn the far ones.
   */
  const focusRow = (at) => {
    const items = $$("[data-at]", plPane.el);
    const item = items.find((li) => Number(li.dataset.at) >= at) || items[items.length - 1];
    if (item) $(".trow", item).focus();
  };

  /**
   * Draw the playlist pane from `next`, the snapshot of an answer (the list is never patched), and
   * put the focus back: on row `at`, by default the one that had it.
   */
  async function show(next, at = focusedAt()) {
    snap = next;
    cursor = clampCursor(cursor, next.entries.length); // a new snapshot: the selection stays by index
    loadPlaylists(); // the Library's playlist cards show the new count
    if (life.gone) return; // an answer that arrives after leaving the page draws nothing
    await plPane.refresh({ keep: true });
    if (at !== null) focusRow(at);
    paintCursor();
    syncLibrary(); // the neighbours may be other tracks now
  }

  /**
   * Run `call(version)` (core.js editPlaylist or revertPlaylist) at the version last seen. Resolves
   * the body of an applied answer, else null: after a failure, and for a call made while another
   * is out. On 409 the playlist is redrawn from `current`, the history is dropped, and a toast
   * offers `retry` when there is one. `at`: the row to focus afterwards (see show). `call` runs
   * here, once the call is let through, so it sees the snapshot the request is sent against.
   */
  async function send(call, retry, at) {
    if (busy) return null;
    busy = true;
    wb.setAttribute("aria-busy", "true");
    paintHistory();
    try {
      let res;
      try {
        res = await call(snap.version);
      } catch (e) {
        const current = conflictCurrent(e);
        if (current) {
          undo.length = redo.length = 0;
          await show(current);
          paintCursor(true);
          toast("This playlist changed elsewhere", retry, "Try again");
        } else {
          toast(failure("change the playlist", e));
        }
        return null;
      }
      await show(res.snapshot, at);
      return res;
    } finally {
      busy = false;
      wb.setAttribute("aria-busy", "false");
      paintHistory();
    }
  }

  /** Send the ops `ops()` returns. `said` is the toast for a change; `retry` is offered after a conflict. */
  async function edit(ops, said, retry, at, applied) {
    let sent = [];
    const before = cursor; // saved with the undo entry
    const res = await send((version) => editPlaylist(name, version, (sent = ops())), retry, at);
    if (!res) return;
    const { wrote, skipped } = editOutcome(res);
    if (wrote) {
      undo.push({ previous: res.previous, cursor: before });
      redo.length = 0;
      paintHistory();
    }
    const note = applied ? applied(res) : "";
    // Each edit is a step of the history, so Undo here takes back the newest one only: after
    // "Add again" it is the toast's, or the toolbar's, once more for the first.
    if (skipped.length) {
      const text = wrote ? addedAndSkipped(insertedCount(sent) - skipped.length, skipped.length, name) : plural(skipped.length, "track") + " already in " + name;
      toast(text + note, [...(wrote ? [["Undo", undoIt]] : []), ["Add again", () => add(skipped, "Keep", "Added again")]]);
    } else if (wrote) toast(said + note, undoIt);
    else toast("Nothing changed");
  }

  /** Put the newest of `from` back as the playlist; what it replaced goes on `to`. */
  async function travel(from, to, said, back, label) {
    if (!from.length) return;
    const current = cursor; // the live cursor is clamped against the reverted snapshot by then
    const res = await send((version) => revertPlaylist(name, version, from[from.length - 1].previous));
    if (!res) return;
    setCursor(clampCursor(travelHistory(from, to, current, res.previous), snap.entries.length), true);
    paintHistory();
    toast(said, back, label);
  }
  const undoIt = () => travel(undo, redo, "Undone", redoIt, "Redo");
  const redoIt = () => travel(redo, undo, "Redone", undoIt, "Undo");

  // The ops. Rows carry their own position (`at`, 0-based, as the server counts), so they are
  // right even in a narrowed pane. The server says whether an op is valid.
  // Adding inserts at the cursor's gap in the full playlist (also while the pane is narrowed), then
  // moves the cursor past what was inserted. Nothing is refocused: the focus is in the library.
  function add(hashes, duplicates, said) {
    let gap = 0;
    let lenBefore = 0;
    const ops = () => {
      lenBefore = snap.entries.length;
      gap = gapOf(cursor, lenBefore);
      return insertOps(gap, hashes, duplicates);
    };
    const applied = (res) => {
      const added = res.snapshot.entries.length - lenBefore;
      setCursor(advance(cursor, gap, lenBefore, res.snapshot.entries.length), true);
      if (added > 0) roveTo(cursor.selected);
      return added > 0 && plPane.narrowed() && !insertedVisible(plPane.rows(), gap, added) ? " (hidden by the filter)" : "";
    };
    return edit(ops, said, () => add(hashes, duplicates, said), null, applied);
  }
  const addTrack = (t) => add([t.hash], "Skip", "Added " + quoted(t));
  const remove = (t) => edit(() => [{ op: "Remove", at: t.at }], "Removed " + quoted(t), undefined, t.at);
  const move = (from, to) => edit(() => [{ op: "Move", from, to }], "Moved to position " + (to + 1), undefined, to);

  /**
   * What a playlist row can do from the keyboard: Remove is for every row, as its position is its
   * own. Reordering (the handle, Alt+Up / Alt+Down, the menu's Move up / down: trackList.js) needs
   * the whole playlist in view, so it exists only while the pane is not narrowed.
   */
  function editable(li, row, t) {
    addKeys(row, "Delete");
    row.addEventListener("keydown", (e) => {
      if (e.target !== row) return;
      if ((e.key === "Delete" || e.key === "Backspace") && !e.ctrlKey && !e.metaKey) {
        e.preventDefault();
        remove(t);
      }
    });
  }

  // Reordering the playlist rows: a drag handle first, left. Rows are in playlist order while the
  // pane is not narrowed, so a row's position is its place in the list.
  const reorder = {
    enabled: () => reorderAllowed({ count: snap.entries.length, filtered: plPane.narrowed() }),
    onMove: move,
    disabledHint: "Clear the filter to reorder",
  };

  const hint = h("div", { class: "idle-note", text: "Clear the filter to reorder", hidden: true });
  const count = h("span", { class: "kicker" });
  const tabCount = h("span", { class: "n" });

  /**
   * The cursor follows the focus of `pane`: a row that takes it selects that row (its `at` is its
   * place in the full playlist, narrowed or not), except that the focus coming back to the row the
   * cursor is before keeps it there (a redraw refocuses). Up from the first focusable shown row goes
   * before it, and down from there selects it again: the focus does not move, so the keys are taken
   * here. Escape lets go of the selection: the cursor returns to the end.
   */
  function followCursor(pane) {
    const rowOf = (el) => el.closest && el.closest(".trow");
    const atOf = (el) => {
      const li = el.closest("li[data-at]");
      return li ? Number(li.dataset.at) : null;
    };
    pane.el.addEventListener("focusin", (e) => {
      const row = rowOf(e.target);
      const at = row && atOf(row);
      if (at !== null && at !== undefined) setCursor(followFocus(cursor, at));
    });
    pane.el.addEventListener("keydown", (e) => {
      if (e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey || e.target !== rowOf(e.target)) return;
      if (e.key === "Escape") {
        setCursor(escapeCursor(cursor), true);
        return;
      }
      const dir = rowStep(e);
      const at = atOf(e.target);
      if (!dir || at === null) return;
      // An unavailable first row has no tabindex: the first row the keys can reach is the first.
      const first = pane.rows().find((r) => $(`ul.trows > li[data-at="${r.at}"] .trow[tabindex]`, pane.el));
      const next = stepCursor(cursor, dir, first ? [first] : [], at);
      if (!next) return;
      e.preventDefault();
      setCursor(next, next.selected === null);
    });
  }

  function build() {
    libPane = narrowedTracks({
      key: LIB_KEY,
      listId: "wb-lib",
      placeholder: "Search the library",
      tracks: catalogue,
      order: "global",
      fetch: lookup,
      setOf: (data) => (data instanceof Set ? data : data.tracks),
      relative: { sides: () => sidesOf(snap.entries, gap(), sideOf(filtersOf(LIB_KEY))) },
      filtersHint: (state, { text, f }) => emptyHint(f, state.data && state.data.resolved, text),
      row: {
        ...previewRow,
        decorate: withTimeline,
        sub: "artist",
        quick: { label: "Add", run: addTrack }, // swipe right
        end: (t) => [tool("plus", "Add " + quoted(t), () => addTrack(t))],
        extra: (t) => [previewItem(t), ["plus", "Add to playlist", () => addTrack(t), "primary"]],
      },
      empty: { missing: () => NO_MUSIC, none: NONE },
    });
    plPane = narrowedTracks({
      key: PL_KEY,
      listId: "wb-pl",
      instance: name,
      placeholder: "Filter this playlist",
      tracks: () => rowsOf(snap.entries),
      order: "natural",
      row: {
        ...PLAYLIST_ROW,
        ...previewRow,
        reorder,
        end: (t) => [tool("trash", "Remove " + quoted(t) + " (Del)", () => remove(t))],
        extra: (t) => [previewItem(t), ["trash", "Remove from playlist (Del)", () => remove(t)]],
        decorate: (li, row, t) => {
          editable(li, row, t);
          withTimeline(li, row, t);
        },
      },
      empty: { missing: () => (store.order.length ? ["Empty playlist", "Add songs from the library."] : NO_MUSIC), none: NONE },
      onChange: ({ all, narrowed }) => {
        count.textContent = tabCount.textContent = String(all.length);
        hint.hidden = !narrowed;
        paintCursor();
      },
    });

    followCursor(plPane);

    wb.append(
      h("section", { class: "wb-pane", "data-pane": "lib" }, [h("h2", { text: "Library" }), libPane.el]),
      h("section", { class: "wb-pane", "data-pane": "pl" }, [h("h2", {}, ["In the playlist", count]), status, hint, plPane.el]),
    );
    paintCursor();
    // Below 1024px one pane shows at a time.
    const tabs = h("div", { class: "seg", role: "group", "aria-label": "Pane" });
    for (const [id, label, n] of [["lib", "Library"], ["pl", "Playlist", tabCount]]) {
      tabs.appendChild(
        h(
          "button",
          {
            "data-pane": id,
            "aria-pressed": String(id === "lib"),
            onclick: () => {
              wb.dataset.show = id;
              for (const b of tabs.children) b.setAttribute("aria-pressed", String(b.dataset.pane === id));
            },
          },
          [label, n],
        ),
      );
    }
    paintHistory();
    return [h("div", { class: "wb-bar" }, [tabs, undoBtn.el, redoBtn.el]), wb];
  }

  root.appendChild(backLink(playlistHref(name), "Playlist"));
  root.appendChild(h("div", { class: "wb-head" }, [h("span", { class: "kicker", text: "Editing playlist" }), h("h1", { text: name })]));
  root.appendChild(h("div", { class: "kicker wb-tip", text: "Click a track to preview · click again to pause · Back returns to what was playing" }));
  const body = h("div", {}, [emptyNote(...notes(name).loading())]);
  root.appendChild(body);
  load(name).then((state) => {
    if (life.gone) return;
    body.innerHTML = "";
    if (state.status !== "ready") {
      body.appendChild(emptyNote(...notes(name, state)[state.status]()));
      return;
    }
    snap = state;
    for (const part of build()) body.appendChild(part);
  });

  life.onEnd(() => [libPane, plPane].forEach((pane) => pane && pane.dispose()));
  return life.end;
}

/** Register the workbench. app.js calls it. */
export function init() {
  route("playlist/:name/edit", viewWorkbench, { nav: "library" });
}
