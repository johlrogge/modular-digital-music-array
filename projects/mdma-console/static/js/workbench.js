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
import { h, on, store, playlistHref, plural, loadPlaylists, editPlaylist, revertPlaylist } from "./core.js";
import { icon } from "./dom.js";
import { toast } from "./toast.js";
import { route } from "./router.js";
import { trackTitle, placeholderTrack, editOutcome, insertedCount, addedAndSkipped } from "./logic.js";
import { endCursor, gapOf, clampCursor, advance, insertOps, insertedVisible, travelHistory, cursorStatus } from "./cursorLogic.js";
import { backLink, emptyNote, markBusy, pressOnly } from "./domPage.js";
import { exclusive } from "./flow.js";
import { narrowedRows } from "./rowPane.js";
import { LIB_KIND, PL_KIND, libraryMount, playlistMount } from "./workbenchRows.js";
import { WORKBENCH_LIB_KEY, filtersOf, matchRelative } from "./narrow.js";
import { nearHashes, nearKey, shouldRequery, sidesOf, sideOf, emptyHint } from "./relativeLogic.js";
import { NO_MUSIC, NONE } from "./collections.js";
import { conflictCurrent, failure } from "./errors.js";
import { lifetime } from "./poll.js";
import { load, notes, rowsOf } from "./playlist.js";
import { timeline } from "./timeline.js";

const LIB_KEY = WORKBENCH_LIB_KEY;
const PL_KEY = "workbench-pl";
const quoted = (t) => "“" + trackTitle(t) + "”";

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

/**
 * The preview deck: under the panes, kept in view at the bottom above the player bar, it says what is
 * being previewed and holds its timeline (timeline.js). It shows whatever the node previews, also a track
 * whose rows narrowing hides, and is hidden while nothing is. It is painted on every player and tracks
 * event, but the timeline is drawn again only when it is out of date (timeline.js timeline). While the deck shows, the
 * page keeps a focused row clear of it (scroll-padding-bottom, from the deck's height). `stop()` when the
 * page goes.
 */
function previewDeck() {
  const head = h("div", { class: "kicker wb-deck-head" });
  const slot = h("div");
  const el = h("section", { class: "wb-deck", "aria-label": "Preview", hidden: true }, [head, slot]);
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
      if (!now) slot.replaceChildren(); // no timeline left for the preview keys to find
    }
    if (!now) return;
    const t = store.tracks.get(now) || placeholderTrack(now); // the catalogue may not be loaded yet
    const said = "Previewing " + quoted(t) + (t.artist ? " · " + t.artist : "");
    if (head.textContent !== said) head.textContent = said;
    // Drawn again only for another track, a spectrum the track has got since (a reload of the catalogue), or a fetch
    // that failed; otherwise it stays as drawn, its playhead on player.js's clock.
    timeline(slot, t);
  };
  const offs = [on("player", paint), on("tracks", paint)];
  paint();
  const stop = () => {
    offs.forEach((off) => off());
    if (ro) ro.disconnect();
    html.classList.remove("wb-decked");
    html.style.removeProperty("--wb-deck-h");
  };
  return { el, stop };
}

function viewWorkbench(root, params) {
  const name = params.name;
  const undo = [];
  const redo = [];
  const wb = h("div", { class: "wb", "data-show": "lib", "aria-busy": "false" });
  let snap = null; // { version, entries }: the last answer of the server
  const busyMark = markBusy(wb);
  const sending = exclusive((on) => {
    busyMark(on);
    paintHistory();
  });
  const life = lifetime();
  let libPane = null;
  let plPane = null;
  let cursor = endCursor(); // nothing selected: the end, so adding appends
  const status = h("div", { class: "kicker wb-cursor", role: "status", "aria-live": "polite" });

  /** The track of a playlist entry, or null for an unavailable line. */
  const trackOf = (entry) => (entry.status === "Track" ? store.tracks.get(entry.hash) || placeholderTrack(entry.hash) : null);
  const titleOf = (entry) => (entry.status === "Track" ? trackTitle(trackOf(entry)) : "an unavailable line");

  /**
   * Say where an add goes. The status line is read out (`announce`) only when the cursor moved for a
   * reason other than the focus moving, which the screen reader already says: an add, Undo or Redo, a
   * step before the first track, Esc, a conflict. The playlist pane draws the marker.
   */
  function sayCursor(announce = false) {
    if (!snap) return;
    status.setAttribute("aria-live", announce ? "polite" : "off");
    status.textContent = cursorStatus(cursor, snap.entries, titleOf);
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

  const undoBtn = historyButton("Undo", "left", undo, () => undoIt(), sending.busy);
  const redoBtn = historyButton("Redo", "right", redo, () => redoIt(), sending.busy);
  const paintHistory = () => {
    undoBtn.paint();
    redoBtn.paint();
  };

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

  // Reordering needs the whole playlist in view: the pane turns it off while narrowed, and this says why.
  const hint = h("div", { class: "idle-note", text: "Clear the filter to reorder", hidden: true });
  const count = h("span", { class: "kicker" });
  const tabCount = h("span", { class: "n" });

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
      onChange: ({ all, narrowed }) => {
        count.textContent = tabCount.textContent = String(all.length);
        hint.hidden = !narrowed;
        sayCursor(); // a catalogue loaded since names the line the cursor is after
      },
      mount: playlistMount(playlist, () => cursor),
    });

    wb.append(
      h("section", { class: "wb-pane", "data-pane": "lib" }, [h("h2", { text: "Library" }), libPane.el]),
      h("section", { class: "wb-pane", "data-pane": "pl" }, [h("h2", {}, ["In the playlist", count]), status, hint, plPane.el]),
    );
    sayCursor();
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
              pressOnly([...tabs.children], (b) => b.dataset.pane === id);
            },
          },
          [label, n],
        ),
      );
    }
    paintHistory();
    // Made with the parts it is appended with: its timeline is drawn a promise later, on the page.
    const deck = previewDeck();
    life.onEnd(deck.stop);
    return [h("div", { class: "wb-bar" }, [tabs, undoBtn.el, redoBtn.el]), wb, deck.el];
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
