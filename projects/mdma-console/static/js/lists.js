// Building blocks for lists of music: the action menu, the rules of a track row's keys (trackRow.ts draws
// the rows, on utsikt), the bulk bar, the page builders and the cards.
// Every click that can change what is heard goes through core's `actions`; nothing here calls a
// playback route. A plain tap on a row or card opens a menu or a page and NEVER plays; the one
// exception is a preview row (the playlist workbench's), which can always go Back.
// Play now is always offered (idle, playing, paused or previewing): a deliberate click on it plays,
// the server cuts to the set and keeps Up next. Opening a row, a menu or a card never plays.
import { setFocusHome, $$, albumHref, artistHref, goToItems, fill, kicker, h, icon, store, actions, queueBusy, setOf, enc, plural, openMenu, playlistHref, marksOf, keyText, api, toast, call, loadCatalogue, loadPlaylists, editPlaylist, revertPlaylist } from "./core.js";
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
import { isPreviewOf, groupAlbums, trackTitle, placeholderTrack, albumCovers, coverOf, LIKED, markLabel, markKeyAction, appendOps, editOutcome, addedAndSkipped } from "./logic.js";
import { stepTarget } from "./trackListLogic.js";

/** How far a swipe goes before letting go runs the row's quick action, in px (trackRow.ts). */
export const SWIPE_THRESHOLD = 96;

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
 * (rowHome). Without a row it goes back to the anchor, if that is still on the page.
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
 * Whether a key pressed at `place` (keyPlace) is the row's: on the row, or on a button inside it. Enter and
 * Space on a button press that button, so they stay its own.
 * @param {"row" | "control" | "outside"} place @param {string} key
 */
export const ownsKey = (place, key) => place === "row" || (place === "control" && key !== "Enter" && key !== " ");

/** What a reorderable row answers to besides the row keys (aria-keyshortcuts): Alt+Up / Alt+Down move it a step. */
export const REORDER_KEYS = "Alt+ArrowUp Alt+ArrowDown";
const MOVE_STEP = { "Alt+ArrowUp": -1, "Alt+ArrowDown": 1 };
const REPEAT = { type: "repeat" };

/**
 * What a key does to a track row (trackRow.ts), from the key's fields alone.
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

/** What the cells of a row show: the console's own formatting, handed to the column registry's text() (trackRow.ts). */
export const CELL_FMT = { title: trackTitle, bpm: (t) => bpmText(t), key: keyText, dur: fmt };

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

/* ============================================================ row keys */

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
 * Meta or AltGr, or with Shift but on G.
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

/** Where a closing menu or the editor gives the focus back to (rowHome, rowAnchor). app.js calls it. */
export function init() {
  setFocusHome(rowHome, rowAnchor);
}

/* ============================================================ row places (where the focus goes back to after a redraw) */

/** What a row is: its track's hash, or for an unavailable line its token (the two cannot collide). */
const rowKey = (r) => (r.dataset.mid !== undefined ? "track:" + r.dataset.mid : "token:" + r.dataset.token);

/** The focusable rows of `key` drawn in `region`, in order (a list may hold a track twice). */
const rowsOfKey = (region, key) => $$(NAV, region).filter((r) => rowKey(r) === key);

/** Which row of `region` is `row`: { key, nth } (the nth row of that key), or null if it is not in it. */
function rowPlace(region, row) {
  if (!row || !region.contains(row)) return null;
  const key = rowKey(row);
  return { key, nth: rowsOfKey(region, key).indexOf(row) };
}

/**
 * The home of `row` in `region`: a function giving the row itself while it is on the page, else the row now in
 * its place (same key, same nth), else null. A null row has no home.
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
