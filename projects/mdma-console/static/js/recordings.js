// Recordings (#174): the recorder imports with their cover and metadata. The list has Edit (title,
// artist, genre, description, cover), Export (pick a preset, follow the render, download) and Delete
// (into the bin, with Undo); the Bin page (bin.ts) restores and purges. Everything it decides or says is in
// recordingsLogic.js; this file only draws and calls the node.
import { actions, cachedPromise, h, api, call, enc } from "./core.js";
import { fill, icon } from "./dom.js";
import { toast } from "./toast.js";
import { route } from "./router.js";
import { failure } from "./errors.js";
import { binWithUndo } from "./destructive.js";
import { followJob, lifetime } from "./poll.js";
import { art } from "./art.js";
import { btn, topbar, emptyNote, failedNote, loadInto, sectionHead, titleCell } from "./domPage.js";
import { mountPanels } from "./extensionsUi.js";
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
  choosePreset,
  chooseLevel,
  exportStartText,
  exportView,
  followJobView,
  titleOf,
  subLine,
  partLines,
  metadataPlan,
  clearedText,
} from "./recordingsLogic.js";

const BASE = "/api/recordings";
const MAX_FAILS = 5;

/** A recording's address under the recordings routes. */
const at = (id, sub) => BASE + "/" + enc(id) + (sub ? "/" + sub : "");

/**
 * The row's Play: the recording plays on the node (the mixer) as a held listen, over what plays, with
 * Back to it (ADR-065). To hear it on this device too, listen along (listen.js) follows the node.
 */
export const playOnNode = (rec) => btn("play", "Play", { onclick: () => actions.playRecording(rec.id, titleOf(rec)) });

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
  // close an open edit). Watched for as long as any are listed, however long the save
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
    // Try again goes through draw: it also stops the followed exports
    failed: (e) => failedNote("Couldn't load the recordings", e, draw),
    render: (list) => {
      return list.length ? [sectionHead("Recordings", { count: list.length }), h("div", { class: "list" }, list.map(row))] : [emptyNote(...NO_RECORDINGS)];
    },
  });

  function draw() {
    stops.splice(0).forEach((stop) => stop());
    return listing.reload();
  }

  /** The row `rec` becomes (an answer of a write): drawn in place of `el`. */
  const replace = (el, rec) => el.replaceWith(row(rec));

  /** The row of a capture that is being saved: what it is, no buttons. */
  function pendingView(pending) {
    const { title, sub } = pendingRow(pending);
    return h("div", { class: "bin-row rec-row", role: "status" }, [art(title, {}), titleCell(title, sub, { keepSmall: true })]);
  }

  function row(rec) {
    const panel = h("div", { class: "rec-panel" });
    const el = h("div", { class: "bin-row rec-row" }, [
      ...rowHead(rec, subLine(rec)),
      h("div", { class: "btn-row" }, [
        playOnNode(rec),
        btn("wrench", "Edit", { onclick: () => editPanel(panel, rec, (saved) => replace(el, saved)) }),
        btn("download", "Export", { onclick: () => exportPanel(panel, rec) }),
        btn("trash", "Delete", { class: "danger", onclick: () => remove(rec) }),
      ]),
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
      if (read(status).kind === "progress") stops.push(followJobView({ fetch: () => api(status.status_url), read, what: "export", show }).stop);
    };
  }

  draw();
  watch(undefined); // saves already under way when the page opens
  return life.end;
}

/** The recordings' own bin page moved into the one Bin page (ADR-055): the old address goes there. */
function viewRecordingsBin() {
  location.replace("#/bin");
}

/** Register the recordings page and the old address of its bin. app.js calls it. */
export function init() {
  route("recordings", viewRecordings, { nav: "recordings" });
  route("recordings/bin", viewRecordingsBin, { nav: "bin" });
}
