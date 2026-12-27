// Building blocks for lists of music: action menu, track rows, paged list, bulk bar and cards.
// Every click that can change what is heard goes through core's `actions`; nothing here calls a
// playback route. A plain tap on a row or card opens a menu or a page and NEVER plays; the one
// exception is a preview row (opts.previews, the playlist workbench), which can always go Back.
// Play now is always offered (idle, playing, paused or previewing): a deliberate click on it plays,
// the server cuts to the set and keeps Up next. Opening a row, a menu or a card never plays.
import { setFocusHome, $$, albumHref, artistHref, goToItems, paintToggle, fill, kicker, typing, h, icon, store, actions, queueBusy, setOf, enc, plural, openMenu, on, playlistHref, marksOf, keyText, api, toast, call, loadCatalogue, loadPlaylists, editPlaylist, revertPlaylist } from "./core.js";
import { restoreTarget } from "./overlays.js";
import { conflictCurrent, reason } from "./errors.js";
import { exclusive, loader } from "./flow.js";
import { chord, noModifiers } from "./keys.js";
import { SETTINGS_LINK } from "./links.js";
import { binWithUndo, restoreRefused } from "./destructive.js";
import { binMany, restoreMany, movedText, movingText, restoredText, TRACK_REFUSALS, TRACK_OWN } from "./binLogic.js";
import { art } from "./art.js";
import { openEditor } from "./editor.js";
import { bpmText, fmt, songCounts } from "./format.js";
import { isIdle, isPreviewOf, groupAlbums, trackTitle, placeholderTrack, albumCovers, coverOf, coverUrlOf, LIKED, markLabel, markKeyAction, likeView, appendOps, editOutcome, addedAndSkipped } from "./logic.js";
import { COLUMNS, columnsFor, stepTarget, techLine } from "./trackListLogic.js";
import { lockAxis, shouldCommit } from "./swipeLogic.js";

const PAGE = 60;
/** How far a swipe goes before letting go runs the row's quick action, in px: lists.js's rows and trackRow.ts's. */
export const SWIPE_THRESHOLD = 96;

/* ============================================================ swipe */

/**
 * Horizontal swipe gesture on `el` (touch). The element follows the finger up to `max` px in
 * direction `dir` ("right" or "left"); letting go past `threshold` px calls onCommit(), a shorter
 * swipe snaps back, and a mostly vertical gesture is a scroll that cancels the swipe.
 * Hooks: onMove(dx, armed) while dragging (dx is the distance in px, always >= 0), and
 * onEnd(moved) after every gesture (moved: dragged more than 8 px).
 */
export function swipe(el, { dir = "right", threshold, max = 160, onMove, onEnd, onCommit }) {
  const sign = dir === "left" ? -1 : 1;
  let x0 = null;
  let y0 = 0;
  let dx = 0;
  let mx = 0;
  let my = 0;
  let axis = null;
  el.addEventListener(
    "touchstart",
    (e) => {
      x0 = e.touches[0].clientX;
      y0 = e.touches[0].clientY;
      dx = 0;
      mx = 0;
      my = 0;
      axis = null;
    },
    { passive: true },
  );
  el.addEventListener(
    "touchmove",
    (e) => {
      if (x0 === null) return;
      mx = (e.touches[0].clientX - x0) * sign;
      my = e.touches[0].clientY - y0;
      axis = lockAxis(axis, mx, my);
      if (axis === "y") {
        x0 = null; // a vertical scroll, not a swipe: locked out for the rest of the gesture
        return;
      }
      if (axis === null) return; // too short to tell yet
      dx = Math.max(0, Math.min(max, mx));
      el.style.transform = "translateX(" + sign * dx + "px)";
      if (onMove) onMove(dx, dx >= threshold);
    },
    { passive: true },
  );
  const end = (commit) => {
    if (x0 === null) return;
    x0 = null;
    el.style.transition = "transform .2s";
    el.style.transform = "";
    setTimeout(() => (el.style.transition = ""), 200);
    const moved = dx > 8;
    if (onEnd) onEnd(moved);
    if (commit && shouldCommit(axis, mx, my, threshold) && onCommit) onCommit();
  };
  el.addEventListener("touchend", () => end(true));
  el.addEventListener("touchcancel", () => end(false));
}

/* ============================================================ track menu */

/**
 * Menu for one track. `extra` is spliced in after the play, queue and preview items (openMenu's format);
 * `opts` goes to openMenu (opts.onClose, opts.drawsMark); opts.submenu goes to the menus its items
 * open at the same anchor (Set energy, Add to playlist: see openSubmenu).
 */
export function trackMenu(anchor, track, extra, opts = {}) {
  const label = trackTitle(track);
  const tech = [track.artist, bpmText(track, " BPM"), keyText(track.key)].filter(Boolean);
  openMenu(anchor, trackMenuItems(anchor, track, extra, opts.submenu), [label, tech.join(" · ")], opts);
}

/**
 * Open a second-level menu at `anchor`, in the place of the one its item was chosen in. `opts` goes to
 * openMenu; opts.onOpen runs first: an anchor that draws its own mark (drawsMark) is told its menu is open
 * again, since the first one's onClose has run by then.
 */
function openSubmenu(anchor, items, head, opts = {}) {
  if (opts.onOpen) opts.onOpen();
  openMenu(anchor, items, head, opts);
}

/** The keys of a focused row (ADR-031 A6): the key handler and the hints in menus and buttons both read these. */
export const PREVIEW_KEY = "P";
export const QUEUE_NEXT_KEY = "N"; // with Shift
export const QUEUE_LAST_KEY = "L"; // with Shift
export const EDIT_KEY = "E";

/**
 * Open the editor (ADR-067) on `track` from `anchor`: the row the key was pressed on, or what a menu was
 * opened at (a row's more button, a row, or something that is not a row). When the editor closes the focus
 * goes back to the same row, or, if `follow` (Esc, Close: a redraw may have replaced it), to its place
 * (as narrowedTracks does). Without a row it goes back to the anchor, if that is still on the page.
 */
export function editFrom(anchor, track) {
  const row = anchor && anchor.closest(".trow");
  const home = rowHome(anchor); // the same home a closing menu goes back to
  openEditor(track, (follow) => {
    // Not `follow`: the page changed, so a row of the same place there is not this one; only this row, still here, is.
    const back = !row || follow || row.isConnected ? restoreTarget(anchor, home) : null;
    if (back) back.focus({ preventScroll: true });
  });
}

/**
 * What Preview (P) does to `track`, from the player as it is: start the preview, or, when this track
 * is the one previewing, pause or resume it. One rule for every menu, row and key. Sends nothing.
 * `previewing` says whether this track is the preview now.
 * @param {{ hash: string, title?: string | null }} track
 * @param {import("../../types/api.d.ts").ApiPlayer & { preview?: unknown }} [player]
 */
export function previewAction(track, player = store.player) {
  const is = (previewing, icon, verb, run) => ({ previewing, icon, verb, label: verb + " (" + PREVIEW_KEY + ")", run });
  if (!isPreviewOf(track.hash, player)) return is(false, "play", "Preview", () => actions.preview(track.hash, trackTitle(track)));
  return player.state === "playing" ? is(true, "pause", "Pause preview", actions.pause) : is(true, "play", "Resume preview", actions.resume);
}

/** The menu item of previewAction, in openMenu's format. */
const previewItem = (track) => {
  const a = previewAction(track);
  return [a.icon, a.label, a.run];
};

/** The items of trackMenu. Building them sends nothing: only choosing one can change what is heard. */
export function trackMenuItems(anchor, track, extra, submenu = {}) {
  const items = [];
  const label = trackTitle(track);
  const set = setOf([track]);
  // An item whose request is still pending is disabled and aria-busy: a second choice would queue the track again.
  const busy = (action) => queueBusy(set, action);
  items.push(["play", "Play now", () => actions.playNow(set, label), "primary", busy("now"), busy("now")]);
  items.push(["next-up", QUEUE_NEXT_QUICK.title, () => actions.queueNext(set, label), null, busy("next"), busy("next")]);
  items.push(["plus", QUEUE_LAST_QUICK.title, () => actions.queueLast(set, label), null, busy("last"), busy("last")]);
  items.push(["queue", "Replace queue", () => actions.replaceQueue(set, label), null, busy("replace"), busy("replace")]);
  items.push(previewItem(track)); // in every track menu: it never touches Up next (ADR-031 A6)
  items.push(["sliders", "Open in editor (" + EDIT_KEY + ")", () => editFrom(anchor, track)]);
  if (extra) items.push(...extra);
  // Each item does what its label says: mark or unmark is chosen from the same `marks` the labels came from.
  const marks = marksOf(track.hash);
  const flip = (m) => () => (marks.includes(m) ? actions.unmark : actions.mark)(track.hash, label, m);
  items.push("-", ["heart", marks.includes(LIKED) ? "Unlike (M)" : "Like (M)", flip(LIKED)]);
  store.macros.forEach((m, i) => items.push(["tag", (marks.includes(m) ? "Remove " + markLabel(m) + " mark" : "Mark as " + markLabel(m)) + " (Shift+" + (i + 1) + ")", flip(m)]));
  items.push(["sliders", "Set energy ›", () => energyMenu(anchor, [track], label, submenu)]);
  items.push(["plus", "Add to playlist ›", () => playlistMenu(anchor, [track], label, submenu)]);
  const nav = goToItems(track);
  if (nav.length) items.push("-", ...nav);
  // A line the catalogue lacks (a placeholder) is not a track the console can name: it is not offered.
  if (store.tracks.has(track.hash)) items.push("-", ["bin", "Move to bin", () => moveToBin(track)]);
  return items;
}

/* ------------------------------------------------------------ the bin */

const binTrackPath = (hash) => "/api/tracks/" + enc(hash);
const restoreTrackPath = (hash) => "/api/bin/tracks/" + enc(hash) + "/restore";
const binOne = (hash) => api(binTrackPath(hash), { method: "DELETE" });
const restoreOne = (hash) => api(restoreTrackPath(hash), { method: "POST" });

/** A track went into or out of the bin: the catalogue and the playlists (a line's availability) are read again. */
export const reloadAfterBin = () => Promise.all([loadCatalogue(), loadPlaylists()]);

/**
 * Move one track to the bin at once (ADR-055: no confirm, the toast's Undo restores it) and read the
 * lists again. Resolves true when it was binned.
 */
export const moveToBin = (track) =>
  binWithUndo({
    toast,
    bin: () => binOne(track.hash),
    restore: () => restoreOne(track.hash),
    failWhat: "move to bin",
    binnedText: "Moved to bin",
    restoredText: () => "Restored “" + trackTitle(track) + "”",
    takenText: restoreRefused("track"),
    onBinned: reloadAfterBin,
    onRestored: reloadAfterBin,
    reasons: TRACK_REFUSALS,
    own: TRACK_OWN,
    restoreOwn: TRACK_OWN,
  });

/**
 * Move every track of a set to the bin (each one tried, in order); one toast says how it went, and its
 * Undo restores what was binned. Partial failures are said in the toast.
 */
export async function moveSetToBin(tracks) {
  toast(movingText(tracks.length));
  const out = await binMany(
    tracks.map((t) => t.hash),
    binOne,
  );
  if (out.binned.length) await reloadAfterBin();
  const undo = async () => {
    const back = await restoreMany(out.binned, restoreOne);
    await reloadAfterBin();
    toast(restoredText(out.binned.length, back));
  };
  toast(movedText(tracks.length, out), out.binned.length ? undo : null);
}

/**
 * Menu to set the energy (1..10) of `tracks`, or clear it: one entry per level, the level every
 * track already has checked, and Clear when any has one. No confirm: the toast offers Undo.
 */
export function energyMenu(anchor, tracks, label, opts = {}) {
  const now = tracks.map((t) => (store.tracks.get(t.hash) || t).energy ?? null);
  const same = now.every((e) => e === now[0]) ? now[0] : null;
  const items = [];
  for (let level = 1; level <= 10; level++) {
    const note = level === same ? " (current)" : level === 1 ? " (mellow)" : level === 10 ? " (peak)" : "";
    items.push([level === same ? "check" : null, "Energy " + level + note, () => actions.setEnergy(tracks, level, label)]);
  }
  if (now.some((e) => e !== null)) items.push("-", ["close", "Clear energy", () => actions.setEnergy(tracks, null, label)]);
  openSubmenu(anchor, items, ["Energy", label], opts);
}

/** How many times an add tries: a stale version (409) comes with the playlist as it is now, and the add goes again against that. */
const ADD_ATTEMPTS = 2;

/** Send the append of `hashes` to `name`, read first; a 409 retries against the `current` it carries (ADR-027 §5.1), up to ADD_ATTEMPTS. */
async function appendTo(name, hashes, duplicates) {
  let snap = await api("/api/playlists/" + enc(name));
  for (let attempt = 1; ; attempt++) {
    try {
      return await editPlaylist(name, snap.version, appendOps(snap, hashes, duplicates));
    } catch (e) {
      const current = conflictCurrent(e);
      if (!current || attempt >= ADD_ATTEMPTS) throw e;
      snap = current;
    }
  }
}

/**
 * Append `hashes` to playlist `name` at its end (ADR-027 §9): the same Insert the workbench sends.
 * `duplicates` is "Skip" (the default) or "Keep". The toast offers Undo (a revert to the file as it
 * was before, at the new version) and, when some were skipped as duplicates, "Add again". `before`
 * is the file before an earlier add of the same pick: Add again hands it on, so one Undo takes
 * both adds back.
 */
export async function addToPlaylist(name, hashes, duplicates = "Skip", before = null) {
  const added = await call("add to “" + name + "”", () => appendTo(name, hashes, duplicates), { own: { 409: "“" + name + "” changed elsewhere. Try again." } });
  if (!added.ok) return;
  const res = added.value;
  loadPlaylists();
  const { wrote, skipped } = editOutcome(res);
  const back = before ?? res.previous;
  const undo = [
    "Undo",
    async () => {
      const undone = await call("undo", () => revertPlaylist(name, res.snapshot.version, back), { own: { 409: "“" + name + "” changed since; can't undo" } });
      if (!undone.ok) return;
      loadPlaylists();
      toast("Removed from " + name);
    },
  ];
  const again = ["Add again", () => addToPlaylist(name, skipped, "Keep", back)];
  if (skipped.length) {
    if (wrote) toast(addedAndSkipped(hashes.length - skipped.length, skipped.length, name), [undo, again]);
    else toast(plural(skipped.length, "track") + " already in " + name, [again]);
  } else if (wrote) toast("Added to " + name, [undo]);
  else toast("Nothing changed");
}

/**
 * Second-level menu: every playlist by name, picking one appends `tracks` to it. The playlist on
 * screen (its page or workbench) is disabled: the workbench holds its own version of it.
 */
export function playlistMenu(anchor, tracks, label, opts = {}) {
  const names = (store.playlists || []).map((p) => p.name).sort((a, b) => a.localeCompare(b));
  const items = names.map((name) => {
    const here = location.hash === playlistHref(name) || location.hash.startsWith(playlistHref(name) + "/");
    return ["plus", name + (here ? " (this playlist)" : ""), () => addToPlaylist(name, tracks.map((t) => t.hash)), null, here];
  });
  if (!items.length) items.push([null, "No playlists yet", () => {}, null, true]);
  openSubmenu(anchor, items, ["Add to playlist", label], opts);
}

/** What Enter does on a focused row: Shift+Enter plays it now (deliberate); plain Enter only opens the menu. */
export const enterAction = (shiftKey) => (shiftKey ? "play-now" : "open");

/**
 * Where a key was pressed, for a row: "row" on the row itself, "control" on a button inside it (a click on the
 * heart, a quick button or the more button leaves the focus there), else "outside". Reads the nodes only.
 * @param {EventTarget | null} target @param {EventTarget | null} row @returns {"row" | "control" | "outside"}
 */
export function keyPlace(target, row) {
  if (target === row) return "row";
  const control = target && target.closest && target.closest("button");
  return control && row.contains(control) ? "control" : "outside";
}

/**
 * Whether a key pressed at `place` (keyPlace) is the row's: on the row, or on a button inside it (rowNav already
 * counts that as being on the row). Enter and Space on a button press that button, so they stay its own.
 * @param {"row" | "control" | "outside"} place @param {string} key
 */
export const ownsKey = (place, key) => place === "row" || (place === "control" && key !== "Enter" && key !== " ");

/** Whether a keydown is the row's (ownsKey, where keyPlace says it was pressed). */
export const rowOwnsKey = (e, row) => ownsKey(keyPlace(e.target, row), e.key);

/** What a reorderable row answers to besides the row keys (aria-keyshortcuts): Alt+Up / Alt+Down move it a step. */
export const REORDER_KEYS = "Alt+ArrowUp Alt+ArrowDown";
const MOVE_STEP = { "Alt+ArrowUp": -1, "Alt+ArrowDown": 1 };
const REPEAT = { type: "repeat" };

/**
 * What a key does to a track row, from the key's fields alone: one rule for lists.js's DOM rows and trackRow.ts's.
 * ctx: place (keyPlace), previews (a preview row), reorder (it can be moved now: its index `at`, and whether it is the
 * list's `last` row; null while it can't), macros (the node's macro marks), deletes (Delete and Backspace are the
 * row's tool: the workbench's Remove).
 * Null when it is not the row's key; otherwise the row takes it (its default is stopped), and:
 * "move" (Alt+Up/Down, to the index a step away; with no room there, as on the first row's Alt+Up, the key is
 * not the row's and the browser keeps it), a line's keys (lineKeyAction: "let-go", "delete"), "play-now" (Shift+Enter), "open" (Enter,
 * Space but on a preview row, where Space is the page's play/pause), "preview" (P), "edit" (E), "preview-step"
 * (Shift+Up/Down on a preview row, step), "queue" (Shift+N / Shift+L, which), "mark" (M, Shift+1..9), or "repeat":
 * a held key that plays, previews, edits or marks, which does nothing again. A held Shift+N is not taken: each
 * queue request adds the track again.
 * @typedef {{ type: "move", to: number } | { type: "preview-step", step: number } | { type: "play-now" | "open" | "preview" | "edit" | "repeat" } | { type: "queue", which: "next" | "last" } | { type: "mark", mark: string } | LineKeyAct} RowKeyAct
 * @param {import("./keys.js").KeyLike & { repeat?: boolean }} e
 * @param {{ place: "row" | "control" | "outside", previews?: boolean, reorder?: { at: number, last: boolean } | null, macros?: readonly string[], deletes?: boolean }} ctx
 * @returns {RowKeyAct | null}
 */
export function rowKeyAction(e, { place, previews = false, reorder = null, macros = [], deletes = false }) {
  if (!ownsKey(place, e.key)) return null;
  const step = reorder ? MOVE_STEP[chord(e)] : undefined;
  if (step) {
    const to = stepTarget(reorder, step);
    return to === null ? null : { type: "move", to };
  }
  const line = lineKeyAction(e, { place, deletes });
  if (line) return line;
  if (!noModifiers(e)) return null;
  const once = (act) => (e.repeat ? REPEAT : act);
  if (e.key === "Enter" && enterAction(e.shiftKey) === "play-now") return once({ type: "play-now" });
  if (e.key === "Enter" || (e.key === " " && !previews)) return { type: "open" };
  if (e.key.toUpperCase() === PREVIEW_KEY && !e.shiftKey) return once({ type: "preview" });
  if (e.key.toUpperCase() === EDIT_KEY && !e.shiftKey) return once({ type: "edit" });
  if (previews && e.shiftKey && (e.key === "ArrowUp" || e.key === "ArrowDown")) return once({ type: "preview-step", step: STEP[e.key] });
  const queue = queueKeyAction(e);
  if (queue) return { type: "queue", which: queue };
  const mark = markKeyAction(e, macros);
  return mark ? once({ type: "mark", mark }) : null;
}

/**
 * What a key does to any line of a list, a track's or an unavailable one, from the key's fields alone: Esc lets
 * go of the line ("let-go": the focus leaves it), and with `deletes` Delete or Backspace is its tool ("delete": the
 * workbench's Remove). Neither with a modifier, Shift included. Null for any other key, and for one not the line's.
 * @typedef {{ type: "let-go" | "delete" }} LineKeyAct
 * @param {import("./keys.js").KeyLike} e
 * @param {{ place: "row" | "control" | "outside", deletes?: boolean }} ctx
 * @returns {LineKeyAct | null}
 */
export function lineKeyAction(e, { place, deletes = false }) {
  if (!ownsKey(place, e.key) || !noModifiers(e) || e.shiftKey) return null;
  if (e.key === "Escape") return { type: "let-go" };
  return deletes && (e.key === "Delete" || e.key === "Backspace") ? { type: "delete" } : null;
}

/** What a row whose tool takes Delete answers to besides its other keys (aria-keyshortcuts). */
export const DELETE_KEYS = "Delete Backspace";

/**
 * What a key does to a focused row's queue: "next" for Shift+N, "last" for Shift+L, else null. A bare
 * n or l does nothing (a brush of the key must not change Up next), and neither does a repeat of a
 * held key (each queue request adds the track again).
 */
export function queueKeyAction(e) {
  if (!e.shiftKey || e.repeat || !noModifiers(e)) return null;
  // With Caps Lock on, Shift+N reports "n": the chord is Shift plus the letter, in either case.
  const letter = e.key.toUpperCase();
  if (letter === QUEUE_NEXT_KEY) return "next";
  if (letter === QUEUE_LAST_KEY) return "last";
  return null;
}

/** The Play now quick button of a row: what it says and its hint. */
export const PLAY_NOW_QUICK = { label: "Play now", title: "Play now (Shift+Enter)" };
/** The Queue next and Queue last quick buttons of a row: what they say and their hints. */
export const QUEUE_NEXT_QUICK = { label: "Queue next", title: "Queue next (Shift+" + QUEUE_NEXT_KEY + ")" };
export const QUEUE_LAST_QUICK = { label: "Queue last", title: "Queue last (Shift+" + QUEUE_LAST_KEY + ")" };

/** The accessible name of a row's more button, for the track titled `title`. */
export const actionsLabel = (title) => "Actions for " + title;

/** The hint of a row's drag handle: how to use it, or why it is off (`disabledHint`). */
export const handleTitle = (enabled, disabledHint) => (enabled ? "Drag to reorder" : disabledHint || "");

/**
 * A track row's accessible name: the track (`title`, by `artist` when there is one) and what a press does: open the
 * actions, or on a preview row (`previews`) preview the track, or pause or resume it while it is the preview.
 * @param {{ title: string, artist?: string | null, previews: boolean, previewing: boolean, playing: boolean }} row
 */
export function rowLabel({ title, artist, previews, previewing, playing }) {
  const who = title + (artist ? " by " + artist : "");
  if (!previews) return who + ". Opens actions.";
  return who + (previewing ? ". Previewing. Click to " + (playing ? "pause" : "resume") + "." : ". Click to preview.");
}

/* ============================================================ track row */

/** What the cells of a row show: the console's own formatting, handed to the column registry's text(). trackRow.ts reads it too. */
export const CELL_FMT = { title: trackTitle, bpm: (t) => bpmText(t), key: keyText, dur: fmt };

/** The cells every row of a list has, as the list's columns (trackListLogic.columnsFor) say. */
const columnsOf = (opts) => opts.columns || columnsFor("library");

/** `cell` hidden when the list says the column of `id` does not fit (opts.hidden(id), trackList.js). */
function shown(cell, id, opts) {
  if (opts.hidden && opts.hidden(id)) cell.hidden = true;
  return cell;
}

/** The drag handle cell, first in the row of a list that can be reordered; dimmed while it cannot. */
function handleCell(reorder) {
  const on = reorder.enabled();
  return h("span", { class: "handle" + (on ? "" : " off"), "data-col": "handle", "aria-hidden": "true", title: handleTitle(on, reorder.disabledHint) }, [icon("drag", "sm")]);
}

/**
 * A playlist line the library could not resolve ({ kind: "unresolved", at, token, reason }), in
 * its place: dimmed, the reason under the usual fallback title, and no actions but opts.end's.
 * With those it can take the focus, so the keyboard reaches them. The cells match a track row's
 * so the desktop columns line up.
 */
function unavailableRow(t, opts, index) {
  const title = trackTitle(t);
  const cells = opts.reorder ? [handleCell(opts.reorder)] : [];
  for (const c of columnsOf(opts)) {
    let cell;
    if (c.id === "num") cell = h("span", { class: "no", "data-col": "num", text: String(opts.number(t)) });
    else if (c.id === "title") cell = h("div", { style: "min-width:0", "data-col": "title" }, [h("div", { class: "t", title, text: title }), h("div", { class: "m", title: t.reason, text: t.reason })]);
    else if (c.id === "actions") cell = h("div", { class: "end", "data-col": "actions" }, opts.end ? opts.end(t, index) : []);
    else cell = h("span", { class: c.id === "art" ? "" : "c", "data-col": c.id });
    cells.push(shown(cell, c.id, opts));
  }
  return h("li", { style: "position:relative" }, [
    h("div", { class: "trow unavailable", "data-token": t.token, tabindex: opts.end ? "-1" : null, "aria-label": title + ", unavailable. " + t.reason }, cells),
  ]);
}

/**
 * One track as <li> (put it in a ul.trows). opts (the "row" shape): columns (trackListLogic: which
 * cells, in order; a first column "num" shows number(t), a playlist's line number or an album's
 * track number, "art" the cover); reorder ({ enabled(), disabledHint }: the first cell is a drag
 * handle, drawn dimmed while it is not enabled; trackList.js makes it work); sub "artist"
 * (default) or "album" under the title; extra(t, i): menu items
 * spliced in after the play, queue and preview items, where `i` is the row's index (a list may hold a track twice).
 * Tap/click or Enter opens the action menu and never plays; Shift+Enter (and the Play now quick button)
 * plays the track now, over whatever plays; Shift+N / Shift+L queue next / last from the keyboard, M likes and
 * Shift+1..9 sets the node's macro marks (a heart and mark chips show what it carries); on phones swipe
 * right past ~96px runs opts.quick ({ label, run(t, i) }), by default Queue last.
 * More opts: end(t, i) -> nodes shown first in the row's button area (an unavailable line gets
 * them too), hidden(id) -> whether the column `id` is hidden for lack of room, and decorate(li, row,
 * t, i), called with every finished row: its <li> and its .trow element (the workbench adds its
 * Delete key and timeline here).
 * opts.previews makes the row a preview row (the workbench's, the one place a click may
 * interrupt playback, and only because it can always go Back): a click or Shift+Up / Shift+Down
 * (which moves to the row above / below) runs previewAction instead of opening the menu (the menu
 * stays on the more button and Enter; Space is the page's play/pause). P runs previewAction on
 * every row. The row of the track being previewed gets an accent bar and a play/pause button, and
 * a click on it pauses or resumes, from the state it was drawn with.
 */
export function trackRow(t, opts = {}, index = 0) {
  const li = t.kind === "unresolved" ? unavailableRow(t, opts, index) : resolvedRow(t, opts, index);
  if (opts.decorate) opts.decorate(li, li.querySelector(".trow"), t, index);
  return li;
}

function resolvedRow(t, opts, index) {
  const now = store.player.now;
  const current = opts.markCurrent !== false && now === t.hash && !isIdle(store.player);
  const title = trackTitle(t);
  const tech = techLine(t, CELL_FMT); // under the title of a compact row
  const more = h("button", { class: "icon-btn more-btn", "aria-label": actionsLabel(title), "aria-haspopup": "menu", tabindex: "-1" }, [icon("more", "sm")]);
  // The words of the quick buttons are in .lbl: a narrow list shows only their icons (the title says what they do).
  const pn = h("button", { class: "qa play-now", title: PLAY_NOW_QUICK.title, "aria-label": PLAY_NOW_QUICK.label, tabindex: "-1" }, [icon("play", "fill sm"), h("span", { class: "lbl", text: PLAY_NOW_QUICK.label })]);
  const qn = h("button", { class: "qa", title: QUEUE_NEXT_QUICK.title, "aria-label": QUEUE_NEXT_QUICK.label, tabindex: "-1" }, [icon("next-up", "sm"), h("span", { class: "lbl", text: QUEUE_NEXT_QUICK.label })]);
  const ql = h("button", { class: "qa", title: QUEUE_LAST_QUICK.title, "aria-label": QUEUE_LAST_QUICK.label, tabindex: "-1" }, [icon("plus", "sm"), h("span", { class: "lbl", text: QUEUE_LAST_QUICK.label })]);
  const heart = h("button", { class: "icon-btn more-btn heart-btn", tabindex: "-1" }, [icon("heart", "sm")]);
  const mks = h("span", { class: "mks" });
  const energyCell = h("span", { class: "c num", "data-col": "energy", text: COLUMNS.energy.text(t, CELL_FMT) });
  const sub = opts.sub === "album" ? t.album || "" : t.artist || "";
  const cell = (c) => {
    switch (c.id) {
      case "num":
        return h("span", { class: "no", "data-col": "num", text: current ? "▶" : String(opts.number(t)) });
      case "art": {
        const a = art(t.album || title, { cover: coverUrlOf(t) });
        a.setAttribute("data-col", "art");
        return a;
      }
      case "title":
        return h("div", { style: "min-width:0", "data-col": "title" }, [
          h("div", { class: "t", title, text: title }),
          h("div", { class: "m", title: sub }, [sub, tech ? h("span", { class: "tech", text: tech }) : null, mks]),
          // The quick buttons take no column: they overlay the right end of this cell on hover (app.css .qas).
          // The preview button leads them and keeps the overlay up while its row previews.
          h("span", { class: "qas" }, [pv, pn, qn, ql]),
        ]);
      case "energy":
        return energyCell;
      case "actions":
        return h("div", { class: "end", "data-col": "actions" }, [...(opts.end ? opts.end(t, index) : []), heart, more]);
      default: {
        const text = c.text(t, CELL_FMT);
        return h("span", { class: "c" + (c.id === "album" ? "" : " num"), "data-col": c.id, title: c.id === "album" ? text : null, text });
      }
    }
  };
  // What P does on every row, from the state this row is drawn with (previewAction: preview this
  // track, or pause or resume it when it is the preview). A preview row (opts.previews) also does it
  // on a click and on Shift+Up/Down; null on any other row, where a click opens the menu.
  const pa = previewAction(t);
  const previewing = pa.previewing;
  const activate = opts.previews ? pa.run : null;
  const playing = store.player.state === "playing";
  const pv = previewing ? h("button", { class: "icon-btn more-btn pv-btn on", "aria-label": pa.verb, title: pa.label, tabindex: "-1" }, [icon(pa.icon, "fill sm")]) : null;
  const row = h(
    "div",
    {
      class: "trow" + (current ? " current" : "") + (previewing ? " previewing" : ""),
      "data-mid": t.hash,
      tabindex: "-1", // pagedList makes one row per list the Tab stop (setRove)
      role: "button",
      "aria-keyshortcuts": ROW_KEYS + " " + ROW_ACTION_KEYS,
      "aria-haspopup": activate ? null : "menu",
      // A preview row: Space on it is the page's play/pause (player.js), as on trackRow.ts's.
      "data-previews": activate ? "" : null,
      "aria-label": rowLabel({ title, artist: t.artist, previews: !!activate, previewing, playing }),
    },
    [...(opts.reorder ? [handleCell(opts.reorder)] : []), ...columnsOf(opts).map((c) => shown(cell(c), c.id, opts))],
  );
  row._preview = activate;
  if (pv) {
    pv.addEventListener("click", (e) => {
      e.stopPropagation();
      activate();
    });
  }
  // The heart and the chips show what the catalogue says; a "marks" event repaints them in place.
  // `painted` is what is on screen: the heart and the keys mark or unmark from it, so they do what
  // the user saw, not what the store holds by the time of the click.
  let painted = [];
  const flip = (m) => (painted.includes(m) ? actions.unmark : actions.mark)(t.hash, title, m);
  row._msync = () => {
    painted = marksOf(t.hash);
    const view = likeView(painted.includes(LIKED), title);
    heart.classList.toggle("on", view.pressed);
    paintToggle(heart, view);
    mks.replaceChildren(...painted.filter((m) => m !== LIKED).map((m) => h("span", { class: "mk", text: markLabel(m) })));
    energyCell.textContent = COLUMNS.energy.text(store.tracks.get(t.hash) || t, CELL_FMT);
  };
  row._msync();
  heart.addEventListener("click", (e) => {
    e.stopPropagation();
    flip(LIKED);
  });
  const playNow = () => actions.playNow(setOf([t]), title);
  const queueNext = () => actions.queueNext(setOf([t]), title);
  const queueLast = () => actions.queueLast(setOf([t]), title);
  for (const [button, run] of [[pn, playNow], [qn, queueNext], [ql, queueLast]]) {
    const go = gated(button, run);
    button.addEventListener("click", (e) => {
      e.stopPropagation();
      go();
    });
  }

  // A plain tap or click opens the menu, or previews in a preview row. It never plays otherwise.
  let swiped = false;
  const open = (e) => {
    if (e) e.stopPropagation();
    row.classList.add("sel");
    // A wide list anchors the menu at the more button; a compact one (a phone, a narrow pane) at the row.
    trackMenu(row.closest(".tlist.compact") ? row : more, t, opts.extra ? opts.extra(t, index) : null, { onClose: () => row.classList.remove("sel") });
  };
  more.addEventListener("click", open);
  row.addEventListener("click", (e) => {
    if (swiped) {
      swiped = false;
      return;
    }
    if (activate) activate();
    else open(e);
  });
  row.addEventListener("keydown", (e) => {
    // rowKeyAction decides (trackRow.ts asks it too); a move is trackList.js's (its reorder), not this handler's.
    const key = rowKeyAction(e, { place: keyPlace(e.target, row), previews: !!activate, reorder: null, macros: store.macros });
    // Esc on a DOM row is rowNav's: it lets go of whatever in the row has the focus.
    if (!key || key.type === "let-go") return;
    e.preventDefault();
    switch (key.type) {
      case "play-now":
        playNow();
        break;
      case "open":
        open(e);
        break;
      case "preview":
        pa.run();
        break;
      case "edit":
        editFrom(row, t);
        break;
      case "preview-step": {
        // The next row that is a track: an unavailable line has none to preview.
        const side = key.step < 0 ? "previousElementSibling" : "nextElementSibling";
        for (let item = li[side]; item; item = item[side]) {
          const r = item.querySelector(".trow[data-mid]");
          if (r) {
            r.focus();
            r._preview();
            break;
          }
        }
        break;
      }
      case "queue":
        if (key.which === "next") queueNext();
        else queueLast();
        break;
      case "mark":
        flip(key.mark);
        break;
      // "repeat": a held key that plays, previews, edits or marks is taken, and does nothing again.
    }
  });

  // Phones: swipe right past the threshold runs the quick action. A short swipe snaps back and a
  // mostly vertical gesture is a scroll, which cancels the swipe.
  // quick.dir "left" swipes the other way (Up next removes that way); quick.icon names the hint's icon.
  const quick = opts.quick || { label: "Queue last", run: queueLast };
  const dir = quick.dir || "right";
  const li = h("li", { style: "position:relative" }, [h("div", { class: "swipe" + (dir === "left" ? " left" : ""), "aria-hidden": "true" }, [icon(quick.icon || "plus", "sm"), quick.label]), row]);
  const hint = li.firstChild;
  swipe(row, {
    dir,
    threshold: SWIPE_THRESHOLD,
    onMove: (dx, armed) => {
      hint.style.opacity = dx > 8 ? "1" : "0";
      hint.classList.toggle("armed", armed);
    },
    onEnd: (moved) => {
      setTimeout(() => (hint.style.opacity = "0"), 200);
      if (moved) {
        swiped = true; // swallow the click some browsers fire after a swipe
        setTimeout(() => (swiped = false), 400);
      }
    },
    onCommit: () => quick.run(t, index),
  });
  return li;
}

/* ============================================================ paged list */

/**
 * Render `tracks` into `container` as a ul.trows, 60 rows at a time; the next page loads when the
 * "load more" sentinel comes near the viewport. opts go to trackRow, plus opts.initial (rows to
 * render first, to keep a scroll position across a re-render). Returns { count(), destroy() }.
 */
export function pagedList(container, tracks, opts = {}) {
  const ul = h("ul", { class: "trows" });
  ownLists.add(ul); // its Tab stop is setRove's to keep; an utsikt list draws its own (trackRow.ts)
  const more = h("div", { class: "loadmore" });
  container.appendChild(ul);
  container.appendChild(more);
  let shown = 0;
  let io = null;
  const page = (n) => {
    const end = Math.min(tracks.length, shown + n);
    for (let i = shown; i < end; i++) ul.appendChild(trackRow(tracks[i], opts, i));
    shown = end;
    if (!ul._rove) {
      const r = ul.querySelector(NAV);
      if (r) setRove(r); // a list starts with its first row as the Tab stop
    }
    more.textContent = shown < tracks.length ? "Showing " + shown + " of " + tracks.length + " · loading more…" : plural(tracks.length, "track");
  };
  page(Math.max(PAGE, opts.initial || 0));
  if (shown < tracks.length && "IntersectionObserver" in window) {
    io = new IntersectionObserver(
      (entries) => {
        if (!entries.some((en) => en.isIntersecting)) return;
        page(PAGE);
        if (shown >= tracks.length) {
          io.disconnect();
        } else {
          // Still near the viewport after adding rows? Observing again reports it afresh.
          io.unobserve(more);
          io.observe(more);
        }
      },
      { rootMargin: "600px" },
    );
    io.observe(more);
  }
  return {
    count: () => shown,
    destroy: () => io && io.disconnect(),
  };
}

/* ============================================================ bulk bar */

/**
 * The one set of buttons that act on a set of tracks (setOf, or core's ofPlaylist): Play now
 * (primary, always offered: a deliberate click plays), Queue next, Queue last and Replace queue
 * (Up next only; what plays keeps playing). `subject` names the set in the toasts; opts.suffix is
 * appended to the labels (e.g. " · 5"). Which entries can play, and how many were skipped, is the
 * server's answer.
 */
export function queueButtons(set, subject, { suffix = "" } = {}) {
  const row = h("div", { class: "btn-row" });
  const button = (cls, ic, label, run) => {
    const b = h("button", { class: cls }, [icon(ic, ic === "play" ? "fill sm" : "sm"), label + suffix]);
    b.onclick = gated(b, run);
    return b;
  };
  row.appendChild(button("btn primary", "play", "Play now", () => actions.playNow(set, subject)));
  row.appendChild(button("btn", "next-up", "Queue next", () => actions.queueNext(set, subject)));
  row.appendChild(button("btn", "plus", "Queue last", () => actions.queueLast(set, subject)));
  row.appendChild(button("btn", "queue", "Replace queue", () => actions.replaceQueue(set, subject)));
  return row;
}

/**
 * The click handler that runs `run` with `button` aria-busy, aria-disabled and dimmed until it settles;
 * a click while it runs does nothing. Not `disabled`: a disabled button drops the keyboard focus, and
 * the person who pressed it would lose their place in the list.
 */
function gated(button, run) {
  const gate = exclusive((on) => {
    for (const attr of ["aria-busy", "aria-disabled"]) {
      if (on) button.setAttribute(attr, "true");
      else button.removeAttribute(attr);
    }
    button.style.opacity = on ? ".55" : "";
  });
  return () => gate.run(run);
}

/** Bar offered when a list is narrowed: acts on exactly the tracks passed in (the visible ones). Null for an empty list. */
export function bulkBar(tracks) {
  if (!tracks.length) return null;
  const what = plural(tracks.length, "track");
  const energy = btn("sliders", "Set energy ›", { "aria-haspopup": "menu", onclick: (e) => energyMenu(e.currentTarget, tracks, what) });
  const add = btn("plus", "Add to playlist ›", { "aria-haspopup": "menu", onclick: (e) => playlistMenu(e.currentTarget, tracks, what) });
  return h("div", { class: "bulk" }, [h("span", { class: "kicker", text: what + " match" }), queueButtons(setOf(tracks), what), energy, add]);
}

/** A page's heading row: title, an optional line under it, an optional `link` node, and the Settings gear on phones. */
export function topbar(title, sub, link) {
  const gear = h("a", { class: "icon-btn status-dot mobile-only", href: "#/settings", "aria-label": "Settings" }, [icon("gear")]);
  return h("div", { class: "topbar" }, [
    h("div", {}, [h("h1", { text: title, tabindex: "-1" }), sub ? h("div", { class: "sub", text: sub }) : null]),
    link ? h("div", { style: "display:flex;align-items:center;gap:4px" }, [link, gear]) : gear,
  ]);
}

/** The link back to the page this one belongs to. */
export const backLink = (href, text) => h("a", { class: "back", href }, [icon("left", "sm"), text]);

/** A sub page's head: a back link to `back` ({ href, text }), then the title. Returns the topbar. */
export function pageHead(root, back, title) {
  const top = topbar(title);
  root.append(h("div", { class: "coll-bar" }, [backLink(back.href, back.text)]), top);
  return top;
}

/** A settings page: its head (back to Settings, `title`), then `kids` in the page's settings-wrap, which is returned. */
export function settingsPage(root, title, kids) {
  pageHead(root, SETTINGS_LINK, title);
  const wrap = h("div", { class: "settings-wrap" }, kids);
  root.appendChild(wrap);
  return wrap;
}

/** A note in place of rows. link: { href, text } adds a link after the text. */
export function emptyNote(title, text, link) {
  return h("div", { class: "empty" }, [h("b", { text: title }), text, link ? h("a", { class: "link", href: link.href, text: link.text }) : null]);
}

/** The nodes of a failed load: the note and a "Try again" that calls `retry`. */
export const failedNote = (title, e, retry) => [emptyNote(title, reason(e)), h("button", { class: "link", text: "Try again", onclick: retry })];

/* ------------------------------------------------------------ settings-page builders */

/** A note in place of rows while they load. */
export const loadingNote = (text = "Loading…") => h("div", { class: "empty", text });

/** A section's head: the title, its `count` as a kicker and a `link` node at the far end, when given; `spaced` sets space above it (a section below others), `style` is any other inline style. */
export const sectionHead = (title, { count, link, spaced = false, style } = {}) => h("div", { class: "section-head" + (spaced ? " spaced" : ""), style }, [h("h2", {}, [title, ...(count == null ? [] : [" ", kicker(count)])]), link]);

/** A button with an icon before its label. `attrs.class` is added to "btn". */
export const btn = (iconId, label, attrs = {}) => h("button", { ...attrs, class: ["btn", attrs.class].filter(Boolean).join(" ") }, [icon(iconId, "sm"), label]);

/** A link that looks like a button, with an icon before its label. `cls` is added to "btn"; `attrs` go on the <a>. */
export const linkBtn = (href, iconId, label, cls = "ghost", attrs = {}) => h("a", { ...attrs, class: ["btn", cls].filter(Boolean).join(" "), href, style: "text-decoration:none" }, [icon(iconId, "sm"), label]);

/** Set aria-pressed on each of `buttons` to what `isOn(button, index)` says. */
export const pressOnly = (buttons, isOn) => buttons.forEach((b, i) => b.setAttribute("aria-pressed", String(isOn(b, i))));

/** Add `keys` to the aria-keyshortcuts of `el` (the row navigation keys lists.js gave it stay). */
export const addKeys = (el, keys) => el.setAttribute("aria-keyshortcuts", [el.getAttribute("aria-keyshortcuts"), keys].filter(Boolean).join(" "));

/** A row's title cell: the title and, under it, a small `sub` (text or a node). `keepSmall` keeps the sub line small on narrow screens too. */
export const titleCell = (title, sub, { keepSmall = false } = {}) => h("span", { class: "ttl" + (keepSmall ? " keep-small" : "") }, [title, sub ? h("small", {}, [sub]) : null]);

/**
 * What a region shows for a loader state ({ kind, busy }, flow.js): "keep" what is there while a value
 * is fetched again, "loading" while there is none yet (first load, or Try again after a failure),
 * else the settled "failed" or "ready".
 */
export const regionShows = ({ kind, busy }) => (busy ? (kind === "ready" ? "keep" : "loading") : kind);

/**
 * Draw what `load(arg)` resolves into `region`: loadingNote until the first answer, then
 * `render(value, arg)` (an array of nodes), or `failed(error, retry)` (default: failedNote(failTitle))
 * with a Try again that loads again with the same `arg`. An answer that comes after `life.gone` is
 * dropped, and so is one a newer `reload()` has overtaken (flow.js loader). Returns { reload(arg) }.
 */
export function loadInto(region, { life, load, render, failTitle, failed = (e, retry) => failedNote(failTitle, e, retry) }) {
  const view = loader(load, () => {
    if (life.gone) return;
    const state = view.state();
    const { value, error, arg } = state;
    const draw = {
      keep: () => {},
      loading: () => region.replaceChildren(loadingNote()),
      failed: () => region.replaceChildren(...failed(error, () => view.retry())),
      ready: () => fill(region, ...render(value, arg)),
    };
    draw[regionShows(state)]();
  });
  return { reload: (arg) => view.reload(arg) };
}

/** The onChange for flow.js exclusive that only says so: while a run is out `el` is aria-busy. */
export const markBusy = (el) => (on) => el.setAttribute("aria-busy", String(on));

/** The onChange for flow.js exclusive: while a run is out `el` is aria-busy and its buttons are disabled. */
export const holding = (el) => {
  const mark = markBusy(el);
  return (on) => {
    mark(on);
    for (const b of el.querySelectorAll("button")) b.disabled = on;
  };
};

/* ============================================================ keyboard row navigation */

/** What every track row answers to for moving between rows (aria-keyshortcuts). */
export const ROW_KEYS = "ArrowUp ArrowDown j k Home End g Shift+G";

/** What a track row's keys do to its track: Shift+Enter plays now, Shift+N / Shift+L queue next / last, P previews, E opens the editor, M likes (aria-keyshortcuts). */
export const ROW_ACTION_KEYS = "Shift+Enter Shift+" + QUEUE_NEXT_KEY + " Shift+" + QUEUE_LAST_KEY + " " + PREVIEW_KEY + " " + EDIT_KEY + " M";

/** Up/Down as a step along a list: shared with the workbench's Alt+Up/Down move. */
export const STEP = { ArrowUp: -1, ArrowDown: 1 };
const VI_STEP = { j: 1, k: -1 };

/** The step a row key asks for (-1 up, 1 down), or undefined: arrows, and j / k ignoring case. */
export const rowStep = (e) => STEP[e.key] ?? VI_STEP[e.key.toLowerCase()];

/** What the utsikt rows answer to beside ROW_KEYS: a page up or down (trackListView.ts page). */
export const PAGE_KEYS = "PageUp PageDown";

/**
 * Where a row key moves the focus along its list, from the key's fields alone: a step (-1 up, 1 down:
 * the arrows, j / k ignoring case), one of its ends ("first": Home, g; "last": End, G, vim's end), or a
 * page ("page-up", "page-down": PageUp, PageDown). Null for any other key, and for one with Ctrl, Alt,
 * Meta or AltGr, or with Shift but on G. One rule for rowNav's DOM rows and trackRow.ts's.
 * @param {import("./keys.js").KeyLike} e @returns {1 | -1 | "first" | "last" | "page-up" | "page-down" | null}
 */
export function rowStepAction(e) {
  if (!noModifiers(e) || (e.shiftKey && e.key !== "G")) return null;
  if (e.key === "Home" || e.key === "g") return "first";
  if (e.key === "End" || e.key === "G") return "last";
  if (e.key === "PageUp") return "page-up";
  if (e.key === "PageDown") return "page-down";
  return rowStep(e) ?? null;
}

/** Rows that can take the focus: track rows, and unavailable lines that have buttons. A row with no actions has no tabindex. */
const NAV = ".trow[tabindex]";
const shownRows = (scope) => $$(NAV, scope).filter((r) => r.offsetParent !== null);
const isShown = (el) => !!el && el.isConnected && el.offsetParent !== null;

/**
 * Roving tabindex: a ul.trows has exactly one row in the Tab order (tabindex 0), the rest are -1,
 * so Tab passes through a list in one stop and comes back to the row it left. `row` becomes it.
 */
export function setRove(row) {
  const ul = row.closest("ul.trows");
  if (!ul) return;
  if (ul._rove && ul._rove !== row) ul._rove.setAttribute("tabindex", "-1");
  row.setAttribute("tabindex", "0");
  ul._rove = row;
}

/** The ul.trows that pagedList made: the lists whose rows setRove may write on. An utsikt list draws its own tabindex. */
const ownLists = new WeakSet();

/** The list the focus was last in: where j/k/g/G begin from the bare page. */
let lastList = null;

const focusRowEl = (r) => {
  r.focus({ preventScroll: true });
  r.scrollIntoView({ block: "nearest" });
};

/**
 * Row keys for the DOM rows (rowStepAction says what a key does). From a row, Up/Down and j/k step along
 * its list, Home/End and g/G go to its ends, and Esc lets go of it. An utsikt row (trackRow.ts) steps by
 * its own action and its draw's focus, and utsikt stops the key's default, so only its Esc and the bare
 * page's keys come here. From the bare page (nothing has the focus) only j, k, g and G
 * enter a list (the arrows and Home/End stay the browser's, to scroll): the one last used, else the
 * first shown, j/k at its roving row. j and k ignore case; g and G do not (vim: G is the end).
 * Tab, h and l are not taken: Tab moves between lists natively (Left/Right beat
 * steps). A key a row or the page already handled (defaultPrevented), one with Ctrl, Alt, Meta or AltGr
 * (keys.js noModifiers: row keys are shortcuts, not typed characters), and any key while typing, are left alone. The row's own keys (M, N, L, P, Delete ...) are theirs.
 */
function rowNav(e) {
  if (e.defaultPrevented || typing()) return;
  const a = document.activeElement;
  const cur = a && a.closest(NAV);
  if (a && a !== document.body && !cur) return; // a button, link or other control has the keys
  if (e.key === "Escape") {
    if (cur && noModifiers(e) && !e.shiftKey) a.blur(); // whatever in the row has the focus (a button too), not only the row
    return;
  }
  const by = rowStepAction(e); // the one guard for steps: no modifier but Shift on G
  // A page is the utsikt rows' alone: a DOM list leaves PageUp and PageDown to the browser, to scroll.
  if (by === null || by === "page-up" || by === "page-down") return;
  if (!cur && !(e.key.toLowerCase() in VI_STEP || e.key === "g" || e.key === "G")) return;
  const step = typeof by === "number" ? by : 0;
  const list = cur ? cur.closest("ul.trows") : isShown(lastList) && shownRows(lastList).length ? lastList : $$("ul.trows").find((u) => isShown(u) && shownRows(u).length);
  if (!list) return;
  const rows = shownRows(list);
  const last = rows.length - 1;
  let to;
  // From the bare page, the list's Tab stop as drawn (rowRove reads it the same way), whoever drew it.
  const stop = rows.find((r) => r.getAttribute("tabindex") === "0");
  if (step) to = cur ? rows[Math.max(0, Math.min(last, rows.indexOf(cur) + step))] : stop || rows[0];
  else to = by === "first" ? rows[0] : rows[last];
  if (!to) return;
  e.preventDefault();
  focusRowEl(to);
}

/** Repaint hearts and chips on every mark change, and wire row keyboard navigation. app.js calls it. */
export function init() {
  on("marks", () => $$("[data-mid]").forEach((e) => e._msync && e._msync()));
  setFocusHome(rowHome, rowAnchor);
  document.addEventListener("keydown", rowNav);
  document.addEventListener("focusin", (e) => {
    const r = e.target.closest && e.target.closest(NAV);
    if (!r) return;
    lastList = r.closest("ul.trows");
    if (ownLists.has(lastList)) setRove(r); // an utsikt list's rows say it themselves (row-focus)
  });
}

/* ============================================================ row places (for trackList.js narrowedTracks, which keeps focus across redraws) */

/** What a row is: its track's hash, or for an unavailable line its token (the two cannot collide). */
const rowKey = (r) => (r.dataset.mid !== undefined ? "track:" + r.dataset.mid : "token:" + r.dataset.token);

/** The focusable rows of `key` drawn in `region`, in order (a list may hold a track twice). */
export const rowsOfKey = (region, key) => $$(NAV, region).filter((r) => rowKey(r) === key);

/** The row of `region` whose list index is `at` (the data-at trackList.js puts on every <li>), or null. */
export const rowAt = (region, at) => region.querySelector('li[data-at="' + at + '"] .trow');

/** Which row of `region` is `row`: { key, nth } (the nth row of that key), or null if it is not in it. */
function rowPlace(region, row) {
  if (!row || !region.contains(row)) return null;
  const key = rowKey(row);
  return { key, nth: rowsOfKey(region, key).indexOf(row) };
}

/**
 * The home of `row` in `region`: a function giving the row itself while it is on the page, else the row now in
 * its place (same key, same nth, as narrowedTracks follows it), else null. A null row has no home.
 */
export function rowHomeIn(row, region) {
  const place = row && region ? rowPlace(region, row) : null;
  return () => (row && row.isConnected ? row : place ? rowsOfKey(region, place.key)[place.nth] || null : null);
}

/**
 * Where the focus goes back to for an `opener` (a row's more button, the row itself, or something that is not
 * in a row): the row it is in, the keyboard focus unit. Menus (overlays.ts) and the editor share it.
 */
export function rowHome(opener) {
  const row = opener && opener.closest && opener.closest(".trow");
  return rowHomeIn(row, row && (row.closest("main") || document.body));
}

/**
 * What an open menu is placed next to when a redraw has replaced its `opener`: a function giving the opener
 * while it is on the page, else its twin in the row `home` gives (the row itself, or the row's menu button
 * when the opener was one: MENU_BUTTON, the more button), else null.
 */
const MENU_BUTTON = '[aria-haspopup="menu"]';
export function anchorIn(opener, home) {
  const isRow = home() === opener;
  // The mark of a row's menu button: classes would also match the heart and preview buttons (all more-btn).
  const twin = !isRow && opener.getAttribute("aria-haspopup") === "menu" ? MENU_BUTTON : null;
  return () => {
    if (opener.isConnected) return opener;
    const row = home();
    return !row ? null : isRow ? row : twin ? row.querySelector(twin) : null;
  };
}

/** anchorIn for an opener in a row: core.js openMenu asks it. */
export const rowAnchor = (opener) => anchorIn(opener, rowHome(opener));

/** The row of `region` that has the focus or a control in it (the heart, the more button), or null: what a redraw gives the focus back to. */
export const focusedRow = (region) => region.querySelector(".trow:focus-within");

/** Which row of `region` has the focus, or null. */
export const rowFocus = (region) => rowPlace(region, document.activeElement && document.activeElement.closest(NAV));

/** Which row of `region` is in the Tab order (the roving one), or null. */
export const rowRove = (region) => rowPlace(region, region.querySelector(NAV + '[tabindex="0"]'));

/* ============================================================ cards */

/**
 * A collection card. Tapping the card follows `href` (the collection's page) and never plays.
 * The corner button is always a play button: a deliberate click plays the collection now.
 * artOpts goes to art() (round, cover); tracksFn returns the collection's tracks lazily.
 * `subject` names the collection in toasts and the menu (default: its name).
 */
export function card(name, meta, artOpts, tracksFn, href, subject = name) {
  const fab = h("button", { class: "play-fab", "aria-label": "Play " + name }, [icon("play", "fill sm")]);
  fab.addEventListener("click", (e) => {
    e.stopPropagation();
    e.preventDefault(); // the card is a link
    actions.playNow(setOf(tracksFn()), subject);
  });
  return h("a", { class: "card", href, style: "text-decoration:none;color:inherit" }, [
    h("div", { class: "art-wrap" }, [art(name, artOpts || {}), fab]),
    h("div", { class: "t", text: name }),
    h("div", { class: "m", text: meta }),
  ]);
}

/** Tracks of a playlist ({ name, hashes: [full], unavailable }), joined with the catalogue (a hash it lacks is a placeholder track). */
export function playlistTracks(pl) {
  return pl.hashes.map((hash) => store.tracks.get(hash) || placeholderTrack(hash));
}

/** Card for an album as grouped by logic.groupAlbums. */
export function albumCard(a) {
  return card(a.name, a.artist || "", { cover: a.cover }, () => a.tracks, albumHref(a.name));
}

/** Card for a playlist ({ name, hashes, unavailable }). */
export function playlistCard(pl) {
  const tracks = playlistTracks(pl);
  return card(pl.name, songCounts(pl.hashes.length, pl.unavailable), { covers: albumCovers(tracks) }, () => playlistTracks(pl), playlistHref(pl.name));
}

/**
 * A link to a playlist's page: its art and its name (the Home quick tiles, the rail). `attrs` are
 * added to the <a>. `mosaic: false` is for tiles too small for four covers (the rail): one cover.
 */
export function playlistTile(pl, attrs, { mosaic = true } = {}) {
  const tracks = playlistTracks(pl);
  const cover = mosaic ? { covers: albumCovers(tracks) } : { cover: coverOf(tracks) };
  return h("a", { href: playlistHref(pl.name), ...attrs }, [art(pl.name, cover), h("span", { class: "pl-name", text: pl.name })]);
}

/** Card for an artist as grouped by logic.groupArtists. */
export function artistCard(a) {
  return card(a.name, plural(a.albums.length, "album"), { round: true }, () => a.tracks, artistHref(a.name));
}

/** Albums grouped from tracks, most recently added first (by newest track). */
export function recentAlbums(tracks) {
  const newest = (a) => a.tracks.reduce((m, t) => (t.added && t.added > m ? t.added : m), "");
  return groupAlbums(tracks).sort((a, b) => (newest(a) < newest(b) ? 1 : newest(a) > newest(b) ? -1 : 0));
}
