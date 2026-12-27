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
// here, in the browser, per open playlist; nothing is stored on the node. This page is its one owner:
// the playlist pane's root is fed a copy to draw its marker from, and asks for every move (its
// `cursor` effect, from the focus, a step past the first row, or Esc).
//
// One request at a time: while one is out (and the list is being redrawn from its answer) every
// other edit, Undo or Redo is dropped, never queued. A queued Remove would be sent with a fresh
// version but the position of a list that has since changed.
//
// Preview: a click never interrupts playback irreversibly. The one interruption is preview, which
// always offers Back to what was playing; every track menu offers it (P, ADR-031 A6), and this is the
// one page where a plain click previews. A click on a row
// (either pane) previews its track; a click on the previewing row pauses or resumes it; Back, B or
// the toast's Back action ends it. What a preview holds and goes back to is the node's (ADR-031),
// and so is which track is the preview: every row of it shows as previewing. The preview deck under
// the panes holds its timeline (timeline.js): seek, cues, bar lines and beat steps.
//
// Both panes are roots of the track list model (#274 S4.2, S4.3): rowPane.ts narrowedRows, owned by
// workbenchRows.ts, whose adds, removes, moves and cursor moves reach `playlist` here (WorkbenchWorld).
// The frame around them is a stack of roots too (#262 S5.9, workbenchFrame.ts): the head, the note while
// loading, the bar and each pane's head, told what the pane shows (its `onChange`), the history and the cursor.
import { on, store, playlistHref, plural, loadPlaylists, editPlaylist, revertPlaylist } from "./core.js";
import { toast } from "./toast.js";
import { route } from "./router.js";
import { trackTitle, placeholderTrack, editOutcome, insertedCount, addedAndSkipped } from "./logic.js";
import { endCursor, gapOf, clampCursor, advance, insertOps, insertedVisible, travelHistory, cursorStatus } from "./cursorLogic.js";
import { exclusive } from "./flow.js";
import { pageWorld } from "./pageFrames.js";
import { classed, domPart, mountPage, mountRoot } from "./pageRoots.js";
import { fixedPart } from "./pageHead.js";
import { barView, deckHeadViews, frameInitial, frameUpdate, libHeadViews, noteViews, plHeadView, wbHeadViews } from "./workbenchFrame.js";
import { narrowedRows } from "./rowPane.js";
import { LIB_KIND, PL_KIND, libraryMount, playlistMount } from "./workbenchRows.js";
import { WORKBENCH_LIB_KEY, filtersOf, matchRelative } from "./narrow.js";
import { nearHashes, nearKey, shouldRequery, sidesOf, sideOf, emptyHint } from "./relativeLogic.js";
import { NO_MUSIC, NONE } from "./collections.js";
import { conflictCurrent, failure } from "./errors.js";
import { lifetime } from "./poll.js";
import { load, notes, rowsOf } from "./playlist.js";
import { stopTimeline, timeline } from "./timeline.js";

const LIB_KEY = WORKBENCH_LIB_KEY;
const PL_KEY = "workbench-pl";
const quoted = (t) => "“" + trackTitle(t) + "”";

/**
 * The preview deck: under the panes, kept in view at the bottom above the player bar, it says what is
 * being previewed and holds its timeline (timeline.js). It shows whatever the node previews, also a track
 * whose rows narrowing hides, and is hidden while nothing is. It is painted on every player and tracks
 * event, but the timeline is drawn again only when it is out of date (timeline.js timeline). While the deck shows, the
 * page keeps a focused row clear of it (scroll-padding-bottom, from the deck's height). A part of the page
 * (the section is its host, so it sticks within the frame); its stop is the page's. Its head is a root; its
 * timeline is DOM in a host of its own (timeline.js), so no root draws the section, and its height is watched
 * by hand until the timeline is a root (it waits for utsikt's `select`, for the profile picker; log, S5.9).
 */
const previewDeck = classed("wb-deck", (el) => {
  const world = pageWorld();
  /** @type {import("./pageRoots.ts").Root<{ type: "said"; said: string }>} */
  let head;
  /** @type {any} */
  let slot = null;
  const stopParts = mountPage(el, [
    (host) => {
      head = mountRoot(host, { init: { state: "", effects: [] }, update: (_s, a) => ({ state: a.said, effects: [] }), view: deckHeadViews }, world, () => {});
      return head.stop;
    },
    (host) => void (slot = host),
  ], world.doc);
  const html = document.documentElement;
  const ro = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => html.style.setProperty("--wb-deck-h", el.offsetHeight + "px"));
  if (ro) ro.observe(el);
  let shown = null; // the hash previewed when last painted
  const previewed = () => (store.player.preview ? store.player.now : null);
  const paint = () => {
    const now = previewed();
    if (now !== shown) {
      shown = now;
      el.hidden = !now;
      html.classList.toggle("wb-decked", !!now);
      if (!now) {
        stopTimeline(slot);
        slot.replaceChildren(); // no timeline left for the preview keys to find
      }
    }
    if (!now) return;
    const t = store.tracks.get(now) || placeholderTrack(now); // the catalogue may not be loaded yet
    const said = "Previewing " + quoted(t) + (t.artist ? " · " + t.artist : "");
    head.dispatch({ type: "said", said });
    // Drawn again only for another track, a spectrum the track has got since (a reload of the catalogue), or a fetch
    // that failed; otherwise it stays as drawn, its playhead on player.js's clock.
    timeline(slot, t);
  };
  const offs = [on("player", paint), on("tracks", paint)];
  paint();
  return () => {
    offs.forEach((off) => off());
    stopTimeline(slot); // its clock and its strip, at once
    stopParts();
    if (ro) ro.disconnect();
    html.classList.remove("wb-decked");
    html.style.removeProperty("--wb-deck-h");
  };
}, { tag: "section", attrs: { "aria-label": "Preview", hidden: "" } });

function viewWorkbench(root, params) {
  const name = params.name;
  const undo = [];
  const redo = [];
  let snap = null; // { version, entries }: the last answer of the server
  const world = pageWorld();
  // The frame's roots (workbenchFrame.ts), once the playlist has loaded: the bar and the playlist pane's head,
  // told the same actions; `tell` before they are mounted is dropped, as they start from what is now.
  /** @type {import("./pageRoots.ts").Root<import("./workbenchFrame.ts").FrameAction>[]} */
  const frame = [];
  const tell = (a) => frame.forEach((r) => r.dispatch(a));
  const sending = exclusive((on) => tell({ type: "busy", on }));
  const life = lifetime();
  let libPane = null;
  let plPane = null;
  let cursor = endCursor(); // nothing selected: the end, so adding appends

  /** The track of a playlist entry, or null for an unavailable line. */
  const trackOf = (entry) => (entry.status === "Track" ? store.tracks.get(entry.hash) || placeholderTrack(entry.hash) : null);
  const titleOf = (entry) => (entry.status === "Track" ? trackTitle(trackOf(entry)) : "an unavailable line");

  /**
   * Say where an add goes. The status line is read out (`announce`) only when the cursor moved for a
   * reason other than the focus moving, which the screen reader already says: an add, Undo or Redo, a
   * step before the first track, Esc, a conflict. The playlist pane draws the marker.
   */
  function sayCursor(announce = false) {
    if (snap) tell({ type: "status", text: cursorStatus(cursor, snap.entries, titleOf), announce });
  }
  /** The cursor is `next`: said, drawn by the playlist pane, and the library asks again if its neighbours are others. */
  const setCursor = (next, announce = false) => {
    cursor = next;
    sayCursor(announce);
    if (plPane) plPane.act({ type: "cursor", cursor });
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

  const paintHistory = () => tell({ type: "history", undo: undo.length, redo: redo.length });

  /** The position of the playlist line that has the focus (the row, or a button in it), or null. */
  const focusedAt = () => {
    const a = document.activeElement;
    const li = a && plPane.el.contains(a) ? a.closest("li[data-at]") : null;
    return li ? Number(li.dataset.at) : null;
  };

  /** Whether the focus is on a playlist line's row itself, not on a button in it. */
  const focusOnRow = () => {
    const a = document.activeElement;
    return !!a && plPane.el.contains(a) && a.classList.contains("trow");
  };

  /**
   * Feed the playlist pane `next`, the snapshot of an answer (the list is never patched), and put the
   * focus back: on the first line the pane shows at position `at` or after it, else on its last, by
   * default the line that had it. The line it lands on is selected (`follow`), as any focus selects,
   * but after Undo or Redo, which put back the cursor saved with the edit.
   */
  function show(next, at = focusedAt(), follow = true) {
    snap = next;
    cursor = clampCursor(cursor, next.entries.length); // a new snapshot: the selection stays by index
    loadPlaylists(); // the Library's playlist cards show the new count
    if (life.gone) return; // an answer that arrives after leaving the page draws nothing
    plPane.reread();
    plPane.act({ type: "cursor", cursor });
    if (at !== null) plPane.act({ type: "refocus", at, follow, onRow: focusOnRow() });
    sayCursor();
    syncLibrary(); // the neighbours may be other tracks now
  }

  /**
   * Run `call(version)` (core.js editPlaylist or revertPlaylist) at the version last seen. Resolves
   * the body of an applied answer, else null: after a failure, and for a call made while another
   * is out. On 409 the playlist is redrawn from `current`, the history is dropped, and a toast
   * offers `retry` when there is one. `at` and `follow`: where the focus goes afterwards (see show). `call` runs
   * here, once the call is let through, so it sees the snapshot the request is sent against.
   */
  async function send(call, retry, at, follow) {
    const res = await sending.run(async () => {
      let res;
      try {
        res = await call(snap.version);
      } catch (e) {
        const current = conflictCurrent(e);
        if (current) {
          undo.length = redo.length = 0;
          paintHistory();
          show(current);
          sayCursor(true);
          toast("This playlist changed elsewhere", retry, "Try again");
        } else {
          toast(failure("change the playlist", e));
        }
        return null;
      }
      show(res.snapshot, at, follow);
      return res;
    });
    return res ?? null;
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
    const res = await send((version) => revertPlaylist(name, version, from[from.length - 1].previous), undefined, undefined, false);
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
  // moves the cursor past what was inserted. Nothing is refocused, as the focus is in the library: the
  // inserted line only becomes the playlist pane's Tab stop.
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
      if (added > 0) plPane.act({ type: "focus-at", at: cursor.selected, ask: false });
      const told = plPane.told();
      return added > 0 && told && told.narrowed && !insertedVisible(told.rows, gap, added) ? " (hidden by the filter)" : "";
    };
    return edit(ops, said, () => add(hashes, duplicates, said), null, applied);
  }
  const addTrack = (t) => add([t.hash], "Skip", "Added " + quoted(t));
  /** Remove the line at `at`; the focus goes to the line after it, which is at `at` then. */
  const remove = (at) => edit(() => [{ op: "Remove", at }], "Removed " + quoted(trackOf(snap.entries[at])), undefined, at);
  /** Move the line at `from` to `to`, the focus with it. */
  const move = (from, to) => edit(() => [{ op: "Move", from, to }], "Moved to position " + (to + 1), undefined, to);
  /** What the panes' roots reach here (workbenchRows.ts WorkbenchWorld). */
  const playlist = { add: addTrack, remove, move, cursor: setCursor };

  /** What the pane shows, as the frame takes it: the playlist's count, and whether it is narrowed (no reordering then). */
  const shownOf = ({ all, narrowed }) => ({ count: all.length, narrowed });

  /** The box of the panes, which shows one of them below 1024px, and is aria-busy while a request is out. */
  let panes = null;
  /** A part drawing the frame's state with `view`, starting from what is now; `run` runs its effects. */
  const framePart = (view, run = () => {}) => (host) => {
    const told = plPane.told();
    const now = { ...(told ? shownOf(told) : {}), undo: undo.length, redo: redo.length, busy: sending.busy(), status: cursorStatus(cursor, snap.entries, titleOf) };
    const r = mountRoot(host, { init: { state: frameInitial(now), effects: [] }, update: frameUpdate, view }, world, run);
    frame.push(r);
    return r.stop;
  };
  /** The bar's effects: the pane shown and the busy mark on the panes' box, Undo, Redo. */
  const runs = {
    show: (e) => panes.setAttribute("data-show", e.pane),
    busy: (e) => panes.setAttribute("aria-busy", String(e.on)),
    undo: () => undoIt(),
    redo: () => redoIt(),
  };

  /** The page's parts once the playlist has loaded: the bar, the panes (each its head, then its list), the preview deck. */
  function build() {
    libPane = narrowedRows({
      key: LIB_KEY,
      placeholder: "Search the library",
      kind: LIB_KIND,
      rows: { order: "sorted" },
      fetch: lookup,
      setOf: (data) => (data instanceof Set ? data : data.tracks),
      relative: { sides: () => sidesOf(snap.entries, gap(), sideOf(filtersOf(LIB_KEY))) },
      filtersNote: (state, { text, f }) => emptyHint(f, state.data && state.data.resolved, text),
      empty: { missing: () => NO_MUSIC, none: NONE },
      mount: libraryMount(playlist),
    });
    plPane = narrowedRows({
      key: PL_KEY,
      instance: name,
      placeholder: "Filter this playlist",
      kind: PL_KIND,
      rows: { order: "own", tracks: () => rowsOf(snap.entries) },
      empty: { missing: () => (store.order.length ? ["Empty playlist", "Add songs from the library."] : NO_MUSIC), none: NONE },
      onChange: (told) => {
        tell({ type: "shown", ...shownOf(told) });
        sayCursor(); // a catalogue loaded since names the line the cursor is after
      },
      mount: playlistMount(playlist, () => cursor),
    });
    const pane = (id, head, list) => classed("wb-pane", (host) => mountPage(host, [head, domPart(list.el, list.dispose)], world.doc), { tag: "section", attrs: { "data-pane": id } });
    return [
      framePart(barView, (e) => runs[e.type](e)),
      classed(
        "wb",
        (host) => {
          panes = host;
          return mountPage(host, [pane("lib", fixedPart(libHeadViews(), world), libPane), pane("pl", framePart(plHeadView), plPane)], world.doc);
        },
        { attrs: { "data-show": "lib", "aria-busy": "false" } },
      ),
      previewDeck,
    ];
  }

  /** @type {import("./pageRoots.ts").Root<{ type: "note"; note: import("./rowPane.ts").Note | null }> | null} */
  let note = null;
  /** @type {import("./ui/reconcile.ts").HostElement | null} */
  let body = null;
  const noteApp = {
    init: { state: notes(name).loading(), effects: [] },
    update: (_s, a) => ({ state: a.note, effects: [] }),
    view: noteViews,
  };
  life.onEnd(
    mountPage(root, [
      fixedPart(wbHeadViews({ href: playlistHref(name), text: "Playlist" }, name), world),
      (host) => {
        note = mountRoot(host, noteApp, world, () => {});
        return note.stop;
      },
      (host) => void (body = host),
    ], world.doc),
  );
  load(name).then((state) => {
    if (life.gone) return;
    note.dispatch({ type: "note", note: state.status === "ready" ? null : notes(name, state)[state.status]() });
    if (state.status !== "ready") return;
    snap = state;
    life.onEnd(mountPage(body, build(), world.doc));
  });
  return life.end;
}

/** Register the workbench. app.js calls it. */
export function init() {
  route("playlist/:name/edit", viewWorkbench, { nav: "library" });
}
