// The Bin (ADR-055): one page for the three kinds, tracks, playlists and recordings, each its own
// section (bin.js binSection) with its own rows, Restore and Purge, and one "Empty bin" for all of
// them. Everything it decides or says is in binLogic.js; this file draws and calls the node. The
// Recordings section needs the recordings source: when the node's sources do not include one, the
// section says "Not running" and has nothing to empty; a list that fails to read is a failure like any
// other kind's, and it blocks Empty bin.
import { h, route, api, enc, toast, confirmDlg, loadPlaylists } from "./core.js";
import { runRestore, confirmIrreversible, restoreRefused } from "./destructive.js";
import { exclusive } from "./flow.js";
import { lifetime } from "./poll.js";
import { formatBytes } from "./format.js";
import { btn, pageHead, reloadAfterBin, titleCell } from "./lists.js";
import { binSection, playlistBinRow, PLAYLIST_BIN_NOTE } from "./bin.js";
import { recordingsBin } from "./recordings.js";
import {
  trackLabel,
  trackPurgeTitle,
  trackPurgeText,
  trackBinSub,
  emptyConfirm,
  emptyPlan,
  emptyKinds,
  emptySummary,
  recordingsAbsent,
  sourceAbsent,
  recordingsSource,
  NO_SOURCE_ANSWER,
  TRACK_REFUSALS,
  TRACK_OWN,
} from "./binLogic.js";

const TRACK_NOTE = ["No tracks in the bin", "Tracks you move to the bin wait here until you purge them."];

/** A binned track's address under the track bin routes. */
const at = (hash, sub) => "/api/bin/tracks/" + enc(hash) + (sub ? "/" + sub : "");

/** A binned track's row: Restore (its audio may be purged: the node says so) and Purge. */
function trackBinRow(row, draw) {
  const label = trackLabel(row);
  const restoring = exclusive((on) => (restoreBtn.disabled = on));
  const restoreBtn = btn("undo", "Restore", { "aria-label": "Restore “" + label + "”", onclick: () => restore() });
  async function restore() {
    const out = await restoring.run(() => runRestore(() => api(at(row.hash, "restore"), { method: "POST" }), { reasons: TRACK_REFUSALS, own: TRACK_OWN }));
    if (!out) return;
    if (out.kind !== "restored") return toast(out.kind === "taken" ? restoreRefused("track") : out.text);
    toast("Restored “" + label + "”");
    await reloadAfterBin();
    draw(true);
  }
  const purge = () =>
    confirmIrreversible({
      confirm: confirmDlg,
      toast,
      title: trackPurgeTitle(row),
      text: trackPurgeText(row),
      okLabel: "Purge",
      perform: () => api(at(row.hash), { method: "DELETE" }),
      done: (a) => "Purged “" + label + "”: freed " + formatBytes(a.freed),
      failWhat: "purge",
      reasons: TRACK_REFUSALS,
      own: TRACK_OWN,
      after: () => Promise.all([loadPlaylists(), draw(true)]),
    });
  return h("div", { class: "bin-row" }, [
    titleCell(row.title || label, trackBinSub(row), { keepSmall: true }),
    h("div", { class: "btn-row" }, [restoreBtn, btn("trash", "Purge", { class: "danger", "aria-label": "Purge “" + label + "”", onclick: purge })]),
  ]);
}

/** What emptying each kind asks of the node. */
const EMPTY = {
  tracks: () => api("/api/bin/tracks", { method: "DELETE" }),
  playlists: () => api("/api/bin", { method: "DELETE" }),
  recordings: recordingsBin.empty,
};

/** The recordings list, once the node's sources say there is a recordings source (the registry, not a guess from an error). */
async function loadRecordings() {
  // fresh: ask the gateway, not the cache, so a source that has just started or stopped is seen as it is
  const source = recordingsSource(await api("/api/sources?fresh=1"));
  if (source === "absent") throw sourceAbsent();
  if (source === "unknown") throw new Error(NO_SOURCE_ANSWER); // a failure: it blocks Empty bin
  return recordingsBin.load();
}

function viewBin(root) {
  const life = lifetime();
  const heading = pageHead(root, { href: "#/library", text: "Library" }, "Bin").querySelector("h1");
  const bar = h("div", { class: "btn-row", style: "margin-top:var(--s-3)" });
  const sections = h("div");
  root.append(bar, sections);

  /** What each section last said: its rows, "absent" or "failed" (binLogic emptyPlan). */
  const states = {};
  const stated = (kind) => (list, why) => {
    states[kind] = list ? { list } : why === "absent" ? { absent: true } : { failed: true };
    drawBar();
  };
  const focus = () => heading.focus();

  const tracks = binSection(sections, { life, kind: "Tracks", load: () => api("/api/bin/tracks"), row: trackBinRow, note: TRACK_NOTE, onLoaded: stated("tracks"), focus });
  const playlists = binSection(sections, { life, kind: "Playlists", load: () => api("/api/bin"), row: playlistBinRow, note: PLAYLIST_BIN_NOTE, onLoaded: stated("playlists"), focus });
  const recordings = binSection(sections, { life, kind: "Recordings", load: loadRecordings, row: recordingsBin.row, note: recordingsBin.note, absent: recordingsAbsent, onLoaded: stated("recordings"), focus });

  const drawAll = () => Promise.all([tracks.draw(false), playlists.draw(false), recordings.draw(false)]);

  /** What "Empty bin" does now (kept for the button's click, which reads it when pressed). */
  let plan = emptyPlan({});
  /** The one Empty bin, for every kind, made once and updated in place. */
  const emptyBtn = btn("trash", "Empty bin", { class: "danger", hidden: "", onclick: () => ask() });
  bar.append(emptyBtn);

  const ask = () => {
    // The plan as it is when asked: the same one is confirmed and then run, whatever the sections redraw to meanwhile.
    const asked = plan;
    const { title, text } = emptyConfirm(asked.counts);
    confirmIrreversible({
      confirm: confirmDlg,
      toast,
      title,
      text,
      okLabel: "Empty bin",
      before: () => (emptyBtn.disabled = true),
      perform: async () => emptySummary(await emptyKinds(asked.kinds, EMPTY)),
      done: (summary) => summary.text,
      failWhat: "empty the bin",
      after: async () => {
        try {
          await reloadAfterBin();
        } finally {
          // whatever the reload did, the button comes back and the sections are read again
          emptyBtn.disabled = false;
          if (!life.gone) {
            await drawAll();
            focus();
          }
        }
      },
    });
  };

  /** Show Empty bin once every section has been read and something is in the bin; it waits for each section, and a kind that failed to list blocks it. */
  function drawBar() {
    if (life.gone) return;
    plan = emptyPlan(states);
    emptyBtn.hidden = !plan.ready || !plan.kinds.length;
  }

  drawAll();
  return life.end;
}

/** Register the Bin page. app.js calls it. */
export function init() {
  route("bin", viewBin, { nav: "bin" });
}
