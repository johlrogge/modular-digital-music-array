// Recordings (#174): the recorder imports with their cover and metadata. The list has Edit (title,
// artist, genre, description, cover), Export (pick a preset, follow the render, download) and Delete
// (into the bin, with Undo); the Bin page (binView.js) restores and purges. Everything it decides or says is in
// recordingsLogic.js; this file only draws and calls the node.
import { cachedPromise, fill, h, icon, route, api, call, enc, toast, confirmDlg } from "./core.js";
import { isGone, failure } from "./errors.js";
import { confirmIrreversible, binWithUndo, runRestore } from "./destructive.js";
import { latest } from "./flow.js";
import { followJob, lifetime } from "./poll.js";
import { art } from "./art.js";
import { btn, topbar, emptyNote, failedNote, loadInto, sectionHead, titleCell } from "./lists.js";
import { mountPanels } from "./extensionsUi.js";
import { claimLocal, releaseLocal } from "./localSound.js";
import {
  LIST_POLL_MS,
  pendingRow,
  pendingVerdict,
  pendingResolved,
  pendingIds,
  expectSession,
  SAVING_UNKNOWN,
  RECORDING_RESTORE_OWN,
  BIN_REFUSALS,
  RESTORE_REFUSED,
  NO_RECORDINGS,
  EMPTY_BIN,
  choosePreset,
  chooseLevel,
  exportStartText,
  exportView,
  importView,
  lostText,
  titleOf,
  subLine,
  partLines,
  partLengths,
  locate,
  globalPosition,
  progressText,
  nextPart,
  preloadPart,
  handoffDelay,
  binSub,
  metadataPlan,
  clearedText,
  PLAY_LOCALLY,
  ON_THIS_DEVICE,
  purgeText,
} from "./recordingsLogic.js";

const BASE = "/api/recordings";
const POLL_MS = 1000;
const MAX_FAILS = 5;

/** A recording's address under the recordings routes. */
const at = (id, sub) => BASE + "/" + enc(id) + (sub ? "/" + sub : "");

/** Follow a job to its end, telling `show(view)` the line each time. `read` maps an answer to a JobView, `fetch` asks again. Returns the follower (stop it with the page). */
function follow({ fetch, read, what, show, onDone }) {
  return followJob({
    fetch,
    classify: (answer) => read(answer).kind,
    intervalMs: POLL_MS,
    maxFails: MAX_FAILS,
    onProgress: (a) => show(read(a)),
    onDone: (a) => {
      show(read(a));
      if (onDone) onDone(a);
    },
    onFailed: (a) => show(read(a)),
    onLost: (why) => show({ kind: "lost", text: lostText(why, what) }),
  });
}

/** The cover and the lines every recording row starts with. */
function rowHead(rec, sub) {
  return [art(titleOf(rec), { cover: rec.cover_url }), titleCell(titleOf(rec), sub, { keepSmall: true })];
}

/* ============================================================ the list */

function viewRecordings(root) {
  const life = lifetime();
  const stops = []; // the exports being followed; a redraw drops them
  const body = h("div");
  const bin = h("a", { class: "btn ghost", href: "#/bin", style: "text-decoration:none" }, [icon("trash", "sm"), "Bin"]);
  // The captures that have ended and are not recordings yet (the node is still saving them): rows of
  // their own above the list, so that asking again every few seconds does not redraw the list (and
  // close the player or an open edit). Watched for as long as any are listed, however long the save
  // takes; when one has gone it became a recording, and the list is read again.
  const saving = h("div", { class: "list" });
  let shown = new Set(); // the sessions drawn as pending, and the one that has just ended
  let watching = null;
  const show = (list) => {
    const resolved = pendingResolved(shown, list);
    shown = pendingIds(list);
    fill(saving, ...list.map(pendingView));
    if (resolved) draw();
  };
  /** Watch the pending captures; `session` is the one that has just ended, if the page was told. */
  const watch = (session) => {
    shown = expectSession(shown, session);
    if (watching) watching.stop();
    watching = followJob({
      fetch: () => api(BASE + "/pending"),
      classify: pendingVerdict,
      intervalMs: LIST_POLL_MS,
      maxFails: MAX_FAILS,
      onProgress: show,
      onDone: show,
      onLost: () => fill(saving, h("div", { class: "idle-note", text: SAVING_UNKNOWN })),
    });
  };
  // `recordings.top` (ADR-049): the panels extensions bring (the Record panel of mdma-capture). The page
  // documents one event for them: `recordingEnded(session)`, after which the pending captures are watched
  // until each is a recording in the list (the page also watches when it opens, for saves under way).
  const top = h("div", { class: "ext-panels" });
  root.append(topbar("Recordings", "", bin), top, saving, body);
  mountPanels("recordings.top", top, { recordingEnded: watch }, life);
  life.onEnd(() => stops.splice(0).forEach((stop) => stop()));
  life.onEnd(() => watching && watching.stop());

  const presets = new Map(); // the node's presets, read once the first export panel opens
  const loadPresets = () => cachedPromise(presets, "presets", () => api(BASE + "/presets"));

  const listing = loadInto(body, {
    life,
    load: () => api(BASE),
    // Try again goes through draw: it also stops the followed exports and the local player
    failed: (e) => failedNote("Couldn't load the recordings", e, draw),
    render: (list) => {
      return list.length ? [sectionHead("Recordings", { count: list.length }), h("div", { class: "list" }, list.map(row))] : [emptyNote(...NO_RECORDINGS)];
    },
  });

  function draw() {
    stops.splice(0).forEach((stop) => stop());
    if (stopPlaying) stopPlaying(); // its row is about to be drawn again
    return listing.reload();
  }

  /** The row `rec` becomes (an answer of a write): drawn in place of `el`. */
  const replace = (el, rec) => {
    if (stopPlaying) stopPlaying();
    el.replaceWith(row(rec));
  };

  let stopPlaying = null; // closes the player that is open; one recording plays at a time
  const newestPress = latest(); // the newest press of a Play locally button: an older one still waiting for its answer gives way
  life.onEnd(() => stopPlaying && stopPlaying());

  /**
   * Play `rec` locally (in this browser, on this device) in `slot`: its parts one after the other, one
   * seek bar over all of them, in an "On this device" strip. A second press on the same button closes
   * the player. One sound on this device at a time (localSound.js): starting it pauses listening
   * along (listen.js), which carries on when it stops; turning listening along on stops it.
   *
   * Two audio elements take turns: while one plays a part, the other holds the next part, loaded
   * ahead. A timer starts it a few ms before the part ends (the `ended` event is the fallback for
   * a background tab, where timers are slowed), and then the two swap roles. Two elements, not a
   * playlist on one, because setting `src` always drops the decoder and the buffered data; that
   * is the gap. It is the best an <audio> element can do (a few ms), short of decoding the
   * recording into the Web Audio API, which a multi-gigabyte FLAC rules out.
   */
  async function listen(rec, slot, button) {
    const mine = newestPress();
    if (slot.childNodes.length > 0) {
      // A second press closes it, and the device is free again (listening along carries on).
      if (stopPlaying) stopPlaying();
      return;
    }
    // Hold the device while the answer comes: claimed BEFORE the old recording stops, so listening along
    // does not come back in between. Turning listening along on meanwhile drops this press.
    let settled = false;
    const waitStop = () => {
      if (!settled && mine()) newestPress();
    };
    claimLocal(waitStop);
    if (stopPlaying) stopPlaying(); // the device is held: its release changes nothing
    let answer;
    try {
      answer = await api(at(rec.id, "listen"));
    } catch (e) {
      if (mine()) toast(failure("play the recording", e));
      releaseLocal(waitStop);
      return;
    }
    // Another press came while we waited, the page went, or this row was drawn again.
    if (!mine() || life.gone || !slot.isConnected) {
      releaseLocal(waitStop);
      return;
    }
    settled = true;
    if (stopPlaying) stopPlaying();
    const lengths = partLengths(answer.parts);
    const count = lengths.length;
    let index = 0; // the part `audio` holds
    let pending = 0; // ms to seek to once the part's metadata is in
    let loaded = null; // the part `spare` holds, if any
    let timer = 0;
    let audio = player();
    let spare = player();
    function player() {
      const a = new Audio();
      a.preload = "auto";
      return a;
    }
    const seek = h("input", { class: "slider", type: "range", min: 0, max: 0, step: 1, value: 0, "aria-label": "Seek on this device" });
    const time = h("span", { role: "timer" });
    const toggle = h("button", { class: "icon-btn ls-pp" });
    const position = () => globalPosition(lengths, index, audio.currentTime * 1000);
    const draw = () => {
      const now = position();
      const total = lengths.reduce((a, b) => a + b, 0);
      seek.max = total;
      seek.value = now;
      seek.style.setProperty("--p", (total ? Math.round((now / total) * 1000) / 10 : 0) + "%");
      time.textContent = progressText(lengths, now);
      fill(toggle, icon(audio.paused ? "play" : "pause", "fill sm"));
      toggle.setAttribute("aria-label", audio.paused ? "Play" : "Pause");
    };
    const empty = (a) => {
      a.pause();
      a.removeAttribute("src");
      a.load();
    };
    const remaining = () => lengths[index] - audio.currentTime * 1000;
    /** Load part `part` into the playing element, from `offset` ms; the spare is loaded again. */
    const load = (part, offset) => {
      clearTimeout(timer);
      index = part;
      pending = offset;
      empty(spare); // also ends a tail that is still playing out
      loaded = null;
      audio.src = answer.parts[part].url;
    };
    /** Keep the spare loaded with the part that follows, once the end is near; time its start. */
    const prepare = () => {
      // A spare still playing out the tail of the part before is not free to load.
      const free = spare.ended || !spare.getAttribute("src");
      const part = free ? preloadPart(count, index, loaded, remaining()) : null;
      if (part !== null) {
        spare.src = answer.parts[part].url;
        loaded = part;
      }
      clearTimeout(timer);
      if (loaded === index + 1 && !audio.paused) timer = setTimeout(next, handoffDelay(remaining()));
    };
    /**
     * The end of the part: the spare takes over where it is loaded, else the element loads the next one.
     * The spare starts HANDOFF_LEAD_MS early, so the join overlaps by up to that; the outgoing element
     * plays out its tail and is emptied on its own `ended`. Nothing is cut.
     */
    function next() {
      clearTimeout(timer);
      const to = nextPart(count, index);
      if (to === null) {
        // The end of the recording: back to the start, paused.
        load(0, 0);
        return draw();
      }
      if (loaded === to) {
        const done = audio;
        audio = spare;
        spare = done;
        index = to;
        loaded = null;
        audio.play().catch(() => {});
      } else {
        load(to, 0);
        audio.play().catch(() => {});
      }
      draw();
    }
    // Both elements are listened to; only what the playing one says counts.
    const playing = (e) => e.target === audio;
    for (const a of [audio, spare]) {
      a.addEventListener("loadedmetadata", (e) => {
        const part = playing(e) ? index : loaded;
        if (part !== null && Number.isFinite(a.duration)) lengths[part] = Math.round(a.duration * 1000);
        if (playing(e)) {
          if (pending) a.currentTime = pending / 1000;
          pending = 0;
        }
        draw();
      });
      a.addEventListener("timeupdate", (e) => {
        if (!playing(e)) return;
        draw();
        prepare();
      });
      a.addEventListener("play", (e) => playing(e) && (draw(), prepare()));
      a.addEventListener("pause", (e) => playing(e) && (clearTimeout(timer), draw()));
      a.addEventListener("ended", (e) => (playing(e) ? next() : empty(a)));
      a.addEventListener("error", (e) => playing(e) && audio.getAttribute("src") && toast("Couldn't play that recording"));
    }
    seek.oninput = () => {
      const where = locate(lengths, Number(seek.value));
      if (where.index === index && audio.readyState > 0) audio.currentTime = where.offset / 1000;
      else load(where.index, where.offset);
    };
    toggle.onclick = () => (audio.paused ? audio.play().catch(() => {}) : audio.pause());
    const stop = () => {
      clearTimeout(timer);
      empty(audio);
      empty(spare);
      slot.replaceChildren();
      fill(button, icon("headphones", "sm"), PLAY_LOCALLY);
      if (stopPlaying === stop) stopPlaying = null;
      releaseLocal(stop);
    };
    stopPlaying = stop;
    claimLocal(stop); // takes over from waitStop; listening along stays paused until this stops
    fill(button, icon("close", "sm"), "Close");
    const close = h("button", { class: "icon-btn ls-close", "aria-label": "Stop playing on this device", title: "Stop playing on this device", onclick: stop }, [icon("close", "sm")]);
    slot.replaceChildren(
      h("div", { class: "local-strip inline", role: "region", "aria-label": "Playing on this device" }, [
        localHead([h("div", { class: "t", text: titleOf(rec) })]),
        toggle,
        h("div", { class: "seek num ls-seek" }, [seek, time]),
        close,
      ]),
    );
    load(0, 0);
    draw();
    audio.play().catch(() => {});
  }

  /** The head of the "On this device" strip: the headphones and the kicker, over `kids` (the title). */
  const localHead = (kids) =>
    h("div", { class: "ls-head" }, [icon("headphones", "ls-icon"), h("div", { class: "info" }, [h("div", { class: "k", text: ON_THIS_DEVICE }), ...kids])]);

  /** The row of a capture that is being saved: what it is, no buttons. */
  function pendingView(pending) {
    const { title, sub } = pendingRow(pending);
    return h("div", { class: "bin-row rec-row", role: "status" }, [art(title, {}), titleCell(title, sub, { keepSmall: true })]);
  }

  function row(rec) {
    const panel = h("div", { class: "rec-panel" });
    const player = h("div", { class: "rec-player" });
    const listenBtn = btn("headphones", PLAY_LOCALLY, { onclick: () => listen(rec, player, listenBtn) });
    const el = h("div", { class: "bin-row rec-row" }, [
      ...rowHead(rec, subLine(rec)),
      h("div", { class: "btn-row" }, [
        listenBtn,
        btn("wrench", "Edit", { onclick: () => editPanel(panel, rec, (saved) => replace(el, saved)) }),
        btn("download", "Export", { onclick: () => exportPanel(panel, rec) }),
        btn("trash", "Delete", { class: "danger", onclick: () => remove(rec) }),
      ]),
      player,
      panel,
    ]);
    return el;
  }

  const remove = (rec) =>
    binWithUndo({
      toast,
      bin: () => api(at(rec.id), { method: "DELETE" }),
      restore: () => api(at(rec.id, "restore"), { method: "POST" }),
      failWhat: "delete the recording",
      binnedText: "“" + titleOf(rec) + "” moved to the bin",
      restoredText: (back) => "Restored “" + titleOf(back) + "”",
      takenText: RESTORE_REFUSED,
      onBinned: () => draw(),
      onRestored: () => !life.gone && draw(),
      reasons: BIN_REFUSALS,
      restoreOwn: RECORDING_RESTORE_OWN,
    });

  /** Open the edit form of `rec` in `panel`; `saved(rec)` gets the node's answer. */
  function editPanel(panel, rec, saved) {
    if (panel.querySelector(".rec-edit")) return panel.replaceChildren();
    const field = (name, label, value, el = "input") =>
      h("label", { class: "field" }, [label, h(el, { name, value: el === "input" ? value || "" : null, text: el === "textarea" ? value || "" : null, rows: el === "textarea" ? 4 : null, maxlength: el === "input" ? 200 : null })]);
    const form = h("form", { class: "rec-edit" }, [
      field("title", "Title", rec.title),
      field("artist", "Artist", rec.artist),
      field("genre", "Genre", rec.genre),
      field("description", "Description", rec.description, "textarea"),
      h("div", { class: "btn-row" }, [btn("check", "Save", { type: "submit" })]),
      h("div", { class: "idle-note", text: partLines(rec).join("\n"), style: "white-space:pre-line" }),
    ]);
    const file = h("input", { type: "file", accept: "image/jpeg,image/png", hidden: "" });
    const save = btn("upload", "Cover", { type: "button", onclick: () => file.click() });
    file.onchange = async () => {
      const [pick] = file.files;
      if (!pick) return;
      const out = await call("set the cover", () => api(at(rec.id, "cover"), { method: "PUT", body: pick }));
      if (!out.ok) return;
      saved(out.value);
      toast("Cover set");
    };
    form.querySelector(".btn-row").append(save, file);
    form.onsubmit = async (ev) => {
      ev.preventDefault();
      const values = Object.fromEntries(["title", "artist", "genre", "description"].map((k) => [k, form.elements[k].value]));
      const { body, cleared } = metadataPlan(values, rec);
      const note = clearedText(cleared);
      if (!body) return toast(note || "Nothing to save");
      const out = await call("save", () => api(at(rec.id), { method: "PATCH", body }));
      if (!out.ok) return;
      saved(out.value);
      toast(note ? "Saved. " + note : "Saved");
    };
    panel.replaceChildren(form);
    form.elements.title.focus();
  }

  /** Open the export controls of `rec` in `panel`: the preset, Export, the line of the render, and the download. */
  async function exportPanel(panel, rec) {
    if (panel.querySelector(".rec-export")) return panel.replaceChildren();
    const select = h("select", { "aria-label": "Preset" });
    const say = h("div", { class: "idle-note", role: "status" });
    const go = btn("download", "Export", { disabled: "" });
    const level = h("select", { "aria-label": "Level" });
    const advanced = h("details", { class: "rec-advanced" }, [h("summary", {}, ["Advanced"]), h("label", { class: "field" }, ["Level", level])]);
    panel.replaceChildren(h("div", { class: "rec-export" }, [h("label", { class: "field" }, ["Preset", select]), advanced, h("div", { class: "btn-row" }, [go]), say]));
    let offered;
    try {
      offered = await loadPresets();
    } catch (e) {
      return say.replaceChildren(failure("load the presets", e));
    }
    fill(select, ...offered.presets.map((p) => h("option", { value: p.key, text: p.label })));
    fill(level, ...offered.levels.map((c) => h("option", { value: c.value, text: c.label })));
    select.value = choosePreset(offered.presets) || "";
    // The level follows the preset until the user picks one in Advanced.
    let picked = null;
    const follows = () => (level.value = chooseLevel(offered.presets, select.value, picked));
    select.onchange = follows;
    level.onchange = () => (picked = level.value);
    follows();
    go.disabled = false;

    /** Show a job's line; a finished export offers its file. */
    const show = (view) => {
      go.disabled = view.kind === "progress";
      fill(say, view.text, view.download ? h("a", { class: "btn", href: view.download.href, download: view.download.name }, [icon("download", "sm"), "Download " + view.download.name]) : null);
    };
    go.onclick = async () => {
      go.disabled = true;
      let status;
      try {
        status = await api(at(rec.id, "export"), { method: "POST", body: { preset: select.value, normalize: level.value } });
      } catch (e) {
        go.disabled = false;
        return show({ kind: "failed", text: exportStartText(e) });
      }
      // What the node says it started is what later statuses are compared with.
      const read = (s) => exportView(s, { preset: status.preset, normalize: status.normalize });
      show(read(status));
      if (read(status).kind === "progress") stops.push(follow({ fetch: () => api(status.status_url), read, what: "export", show }).stop);
    };
  }

  draw();
  watch(undefined); // saves already under way when the page opens
  return life.end;
}

/* ============================================================ the bin */

/** A binned recording's row: Restore (following the copy back from the card) and Purge. */
function binRow(rec, draw, life) {
  const say = h("div", { class: "rec-panel idle-note", role: "status" });
  const restoreBtn = btn("undo", "Restore", { "aria-label": "Restore “" + titleOf(rec) + "”", onclick: () => restore() });
  const purge = () =>
    confirmIrreversible({
      confirm: confirmDlg,
      toast,
      title: "Purge “" + titleOf(rec) + "”?",
      what: "the recording's audio",
      okLabel: "Purge",
      perform: () => api(BASE + "/bin/" + enc(rec.id) + "?confirm=true", { method: "DELETE" }),
      done: purgeText,
      failWhat: "purge",
      reasons: BIN_REFUSALS,
      ignore: isGone,
      after: () => draw(true),
    });
  async function restore() {
    // disabled while the import job runs (re-enabled by show/follow), not just while the request is out
    restoreBtn.disabled = true;
    const out = await runRestore(() => api(at(rec.id, "restore"), { method: "POST" }), { reasons: BIN_REFUSALS, own: RECORDING_RESTORE_OWN });
    if (out.kind === "restored" && out.value.restoring) {
      const show = (view) => {
        say.textContent = view.text;
        restoreBtn.disabled = view.kind === "progress";
      };
      const first = importView(out.value.import);
      show(first);
      if (first.kind !== "progress") return;
      const fetch = () => api(out.value.import_url);
      life.onEnd(follow({ fetch, read: importView, what: "restore", show, onDone: () => (toast("Restored “" + titleOf(out.value) + "”"), draw(true)) }).stop);
      return;
    }
    restoreBtn.disabled = false;
    if (out.kind === "restored") {
      toast("Restored “" + titleOf(out.value) + "”");
      draw(true);
    } else toast(out.kind === "taken" ? RESTORE_REFUSED : out.text);
  }
  return h("div", { class: "bin-row rec-row" }, [
    ...rowHead(rec, binSub(rec)),
    h("div", { class: "btn-row" }, [restoreBtn, btn("trash", "Purge", { class: "danger", "aria-label": "Purge “" + titleOf(rec) + "”", onclick: purge })]),
    say,
  ]);
}

/**
 * The recordings' part of the Bin page (binView.js): how the section lists, draws a row, and
 * empties. Emptying purges every binned recording's audio (the page asks first).
 */
export const recordingsBin = {
  load: () => api(BASE + "/bin"),
  row: binRow,
  empty: () => api(BASE + "/bin?confirm=true", { method: "DELETE" }),
  note: EMPTY_BIN,
};

/** The recordings' own bin page moved into the one Bin page (ADR-055): the old address goes there. */
function viewRecordingsBin() {
  location.replace("#/bin");
}

/** Register the recordings page and the old address of its bin. app.js calls it. */
export function init() {
  route("recordings", viewRecordings, { nav: "recordings" });
  route("recordings/bin", viewRecordingsBin, { nav: "bin" });
}
