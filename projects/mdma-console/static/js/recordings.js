// Recordings (#174): the recorder imports with their cover and metadata. The list has Edit (title,
// artist, genre, description, cover), Export (pick a preset, follow the render, download) and Delete
// (into the bin, with Undo); the bin page restores and purges. Everything it decides or says is in
// recordingsLogic.js; this file only draws and calls the node.
import { fill, h, icon, kicker, route, api, enc, toast, confirmDlg } from "./core.js";
import { isGone, failure } from "./errors.js";
import { confirmIrreversible, binWithUndo, runRestore } from "./destructive.js";
import { followJob, lifetime } from "./poll.js";
import { art } from "./art.js";
import { topbar, emptyNote, failedNote } from "./lists.js";
import { binPage } from "./bin.js";
import {
  REFUSALS,
  RESTORE_OWN,
  RESTORE_REFUSED,
  NO_RECORDINGS,
  EMPTY_BIN,
  choosePreset,
  exportStartText,
  exportView,
  importView,
  lostText,
  titleOf,
  subLine,
  partLines,
  binSub,
  metadataPlan,
  clearedText,
  purgeText,
  emptyText,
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
  return [art(titleOf(rec), { cover: rec.cover_url }), h("div", { class: "ttl" }, [titleOf(rec), h("small", { text: sub })])];
}

/* ============================================================ the list */

function viewRecordings(root) {
  const life = lifetime();
  const stops = []; // the exports being followed; a redraw drops them
  const body = h("div");
  const bin = h("a", { class: "btn ghost", href: "#/recordings/bin", style: "text-decoration:none" }, [icon("trash", "sm"), "Bin"]);
  root.append(topbar("Recordings", "", bin), body);
  life.onEnd(() => stops.splice(0).forEach((stop) => stop()));

  let presets = null; // the node's presets, read once the first export panel opens
  const loadPresets = () => (presets = presets || api(BASE + "/presets").catch((e) => ((presets = null), Promise.reject(e))));

  async function draw() {
    stops.splice(0).forEach((stop) => stop());
    let list;
    try {
      list = await api(BASE);
    } catch (e) {
      if (!life.gone) body.replaceChildren(...failedNote("Couldn't load the recordings", e, draw));
      return;
    }
    if (life.gone) return;
    if (!list.length) return body.replaceChildren(emptyNote(...NO_RECORDINGS));
    body.replaceChildren(h("div", { class: "section-head" }, [h("h2", {}, ["Recordings ", kicker(list.length)])]), h("div", { class: "list" }, list.map(row)));
  }

  /** The row `rec` becomes (an answer of a write): drawn in place of `el`. */
  const replace = (el, rec) => el.replaceWith(row(rec));

  function row(rec) {
    const panel = h("div", { class: "rec-panel" });
    const el = h("div", { class: "bin-row rec-row" }, [
      ...rowHead(rec, subLine(rec)),
      h("div", { class: "btn-row" }, [
        h("button", { class: "btn", onclick: () => editPanel(panel, rec, (saved) => replace(el, saved)) }, [icon("wrench", "sm"), "Edit"]),
        h("button", { class: "btn", onclick: () => exportPanel(panel, rec) }, [icon("download", "sm"), "Export"]),
        h("button", { class: "btn danger", onclick: () => remove(rec) }, [icon("trash", "sm"), "Delete"]),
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
      reasons: REFUSALS,
      restoreOwn: RESTORE_OWN,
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
      h("div", { class: "btn-row" }, [h("button", { class: "btn", type: "submit" }, [icon("check", "sm"), "Save"])]),
      h("div", { class: "idle-note", text: partLines(rec).join("\n"), style: "white-space:pre-line" }),
    ]);
    const save = h("button", { class: "btn", type: "button" }, [icon("upload", "sm"), "Cover"]);
    const file = h("input", { type: "file", accept: "image/jpeg,image/png", hidden: "" });
    save.onclick = () => file.click();
    file.onchange = async () => {
      const [pick] = file.files;
      if (!pick) return;
      try {
        saved(await api(at(rec.id, "cover"), { method: "PUT", body: pick }));
        toast("Cover set");
      } catch (e) {
        toast(failure("set the cover", e));
      }
    };
    form.querySelector(".btn-row").append(save, file);
    form.onsubmit = async (ev) => {
      ev.preventDefault();
      const values = Object.fromEntries(["title", "artist", "genre", "description"].map((k) => [k, form.elements[k].value]));
      const { body, cleared } = metadataPlan(values, rec);
      const note = clearedText(cleared);
      if (!body) return toast(note || "Nothing to save");
      try {
        saved(await api(at(rec.id), { method: "PATCH", body }));
        toast(note ? "Saved. " + note : "Saved");
      } catch (e) {
        toast(failure("save", e));
      }
    };
    panel.replaceChildren(form);
    form.elements.title.focus();
  }

  /** Open the export controls of `rec` in `panel`: the preset, Export, the line of the render, and the download. */
  async function exportPanel(panel, rec) {
    if (panel.querySelector(".rec-export")) return panel.replaceChildren();
    const select = h("select", { "aria-label": "Preset" });
    const say = h("div", { class: "idle-note", role: "status" });
    const go = h("button", { class: "btn", disabled: "" }, [icon("download", "sm"), "Export"]);
    panel.replaceChildren(h("div", { class: "rec-export" }, [h("label", { class: "field" }, ["Preset", select]), h("div", { class: "btn-row" }, [go]), say]));
    let offered;
    try {
      offered = await loadPresets();
    } catch (e) {
      return say.replaceChildren(failure("load the presets", e));
    }
    fill(select, ...offered.map((p) => h("option", { value: p.key, text: p.label })));
    select.value = choosePreset(offered) || "";
    go.disabled = false;

    /** Show a job's line; a finished export offers its file. */
    const show = (view) => {
      go.disabled = view.kind === "progress";
      fill(say, view.text, view.download ? h("a", { class: "btn", href: view.download.href, download: view.download.name }, [icon("download", "sm"), "Download " + view.download.name]) : null);
    };
    go.onclick = async () => {
      const asked = select.value;
      go.disabled = true;
      let status;
      try {
        status = await api(at(rec.id, "export"), { method: "POST", body: { preset: asked } });
      } catch (e) {
        go.disabled = false;
        return show({ kind: "failed", text: exportStartText(e) });
      }
      const read = (s) => exportView(s, asked);
      show(read(status));
      if (read(status).kind === "progress") stops.push(follow({ fetch: () => api(status.status_url), read, what: "export", show }).stop);
    };
  }

  draw();
  return life.end;
}

/* ============================================================ the bin */

/** A binned recording's row: Restore (following the copy back from the card) and Purge. */
function binRow(rec, draw, life) {
  const say = h("div", { class: "rec-panel idle-note", role: "status" });
  const restoreBtn = h("button", { class: "btn", onclick: () => restore() }, [icon("undo", "sm"), "Restore"]);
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
      reasons: REFUSALS,
      ignore: isGone,
      after: () => draw(true),
    });
  async function restore() {
    restoreBtn.disabled = true;
    const out = await runRestore(() => api(at(rec.id, "restore"), { method: "POST" }), { reasons: REFUSALS, own: RESTORE_OWN });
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
    h("div", { class: "btn-row" }, [restoreBtn, h("button", { class: "btn danger", onclick: purge }, [icon("trash", "sm"), "Purge"])]),
    say,
  ]);
}

const viewRecordingsBin = (root) =>
  binPage(root, {
    back: { href: "#/recordings", text: "Recordings" },
    kind: "Recordings",
    load: () => api(BASE + "/bin"),
    row: binRow,
    emptyBin: {
      what: (list) => (list.length === 1 ? "the recording and its audio" : "all " + list.length + " recordings and their audio"),
      perform: () => api(BASE + "/bin?confirm=true", { method: "DELETE" }),
      done: emptyText,
      reasons: REFUSALS,
    },
    note: EMPTY_BIN,
  });

/** Register the recordings page and its bin. app.js calls it. */
export function init() {
  route("recordings", viewRecordings, { nav: "recordings" });
  route("recordings/bin", viewRecordingsBin, { nav: "recordings" });
}
