// The recordings pages' decisions and words: no page, no network, no timers.
import {
  REFUSALS,
  choosePreset,
  exportStartText,
  exportView,
  importView,
  lostText,
  titleOf,
  partsText,
  subLine,
  binSub,
  metadataPlan,
  clearedText,
  purgeText,
  emptyText,
  unexplainedConflict,
} from "../static/js/recordingsLogic.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const apiError = (status, body) => Object.assign(new Error("api"), { status, body });
const preset = (key) => ({ key, label: key.toUpperCase(), format: {}, normalize: "none" });
const part = { name: "a.flac", duration: "1:02:06", format: "FLAC", size: "1.4 GB" };
const row = (o = {}) => ({ id: "abc", short_id: "ab", title: "Set", artist: "DJ", genre: null, description: null, recorded: "2026-03-14 23:11 (recorder clock)", length: "2h04m", parts: [part], device: "DR-40X", cut_short: false, state: "active", cover_url: null, ...o });
const render = (o = {}) => ({ state: "running", phase: null, percent: null, eta_seconds: null, text: null, finished: null, failed: null, download_name: null, preset: "share", status_url: "/s", download_url: null, ...o });
const importing = (o = {}) => ({ state: "running", restoring: true, phase: null, percent: null, takes_done: null, takes_total: null, bytes_done: null, bytes_total: null, eta_seconds: null, text: null, finished: null, stopped: null, failed: null, failures: [], ...o });

Deno.test("preset: the current one stays while offered, else share, else the first, else none", () => {
  const offered = [preset("cdj"), preset("share"), preset("mp3")];
  same(choosePreset(offered, "mp3"), "mp3");
  same(choosePreset(offered, "gone"), "share");
  same(choosePreset(offered), "share");
  same(choosePreset([preset("cdj")]), "cdj");
  same(choosePreset([]), null);
});

Deno.test("refusals: both 409 reasons are explained, others are not", () => {
  same(REFUSALS(apiError(409, { reason: "job_running" })).includes("busy"), true);
  same(REFUSALS(apiError(409, { reason: "purged_needs_card", device_name: "DR-40X" })).includes("attach the card DR-40X"), true);
  same(REFUSALS(apiError(409, { reason: "purged_needs_card", device_name: null })).includes("attach the card and"), true);
  same(REFUSALS(apiError(404, { reason: "not_found" })), null);
  same(REFUSALS(apiError(409, {})), null);
});

Deno.test("an unexplained 409 is told apart from the explained ones", () => {
  same(unexplainedConflict(apiError(409, { reason: "other" })), true);
  same(unexplainedConflict(apiError(409, { reason: "job_running" })), false);
  same(unexplainedConflict(apiError(404, {})), false);
});

Deno.test("export start: a busy node is explained, anything else is the standard failure", () => {
  same(exportStartText(apiError(409, { reason: "job_running", error: "busy" })).includes("busy with"), true);
  same(exportStartText(apiError(422, { error: "unknown preset" })), "Couldn't start the export: unknown preset");
});

Deno.test("export view: running shows the node's line", () => {
  same(exportView(render({ text: "mastering 41%" }), "share"), { kind: "progress", text: "mastering 41%" });
  same(exportView(render(), "share").text, "Exporting…");
});

Deno.test("export view: finished with the asked preset offers the download", () => {
  const v = exportView(render({ state: "finished", finished: "Done", download_url: "/d", download_name: "set.flac" }), "share");
  same(v, { kind: "done", text: "Done", download: { href: "/d", name: "set.flac" } });
});

Deno.test("export view: finished of another preset says the slot was taken and offers nothing", () => {
  const v = exportView(render({ state: "finished", preset: "mp3", download_url: "/d", download_name: "set.mp3" }), "share");
  same(v.kind, "lost");
  same(v.download, undefined);
  same(v.text.includes("Another export took the slot"), true);
});

Deno.test("export view: a render the CLI asked for (no preset) is not ours", () => {
  same(exportView(render({ preset: null }), "share").kind, "lost");
  same(exportView(null, "share").kind, "lost");
});

Deno.test("export view: failed and stopped end it with the node's reason or ours", () => {
  same(exportView(render({ state: "failed", failed: "disk full" }), "share"), { kind: "failed", text: "disk full" });
  same(exportView(render({ state: "stopped" }), "share"), { kind: "failed", text: "The export was stopped." });
});

Deno.test("export view: finished without a download url is done with no link", () => {
  same(exportView(render({ state: "finished" }), "share"), { kind: "done", text: "The export is ready." });
});

Deno.test("import view: a restore job reads progress, done and failed; another job is lost", () => {
  same(importView(importing({ text: "[ 1/2] a.wav copying" })), { kind: "progress", text: "[ 1/2] a.wav copying" });
  same(importView(importing({ state: "finished", finished: "Restored 2 takes" })), { kind: "done", text: "Restored 2 takes" });
  same(importView(importing({ state: "failed", failed: "card gone" })), { kind: "failed", text: "card gone" });
  same(importView(importing({ state: "stopped", stopped: "stopped by hand" })), { kind: "failed", text: "stopped by hand" });
  same(importView(importing({ restoring: false })).kind, "lost");
  same(importView(null).kind, "lost");
});

Deno.test("lost jobs are explained by why and what", () => {
  same(lostText("missing", "export"), "The node no longer has that export. Start it again.");
  same(lostText("unreachable", "restore"), "Lost touch with the node while the restore ran.");
  same(lostText("replaced", "export").includes("Another export"), true);
  same(lostText("timeout", "restore").includes("too long"), true);
});

Deno.test("rows: title, parts and the line under the title", () => {
  same(titleOf(row({ title: null })), "Untitled recording");
  same(titleOf(row()), "Set");
  same(partsText(row()), "1 part · FLAC · 1.4 GB");
  same(partsText(row({ parts: [part, part] })), "2 parts");
  same(subLine(row({ cut_short: true })), "DJ · 2026-03-14 23:11 (recorder clock) · 2h04m · 1 part · FLAC · 1.4 GB · cut short");
  same(subLine(row({ artist: null })).startsWith("2026"), true);
});

Deno.test("bin rows say whether the audio is gone", () => {
  same(binSub(row({ state: "binned" })).startsWith("in the bin"), true);
  same(binSub(row({ state: "purged" })).includes("restoring copies it back from the card"), true);
});

Deno.test("metadata plan: only changed texts are sent, trimmed; emptied fields are named", () => {
  const fields = { title: " New ", artist: "DJ", genre: "", description: "" };
  same(metadataPlan(fields, row()), { body: { title: "New" }, cleared: [] });
  same(metadataPlan({ ...fields, artist: "" }, row()), { body: { title: "New" }, cleared: ["artist"] });
  same(metadataPlan({ title: "Set", artist: "DJ", genre: "", description: "" }, row()), { body: null, cleared: [] });
  same(metadataPlan({ title: "", artist: "DJ", genre: "", description: "" }, row()), { body: null, cleared: ["title"] });
});

Deno.test("cleared fields are told once, in words", () => {
  same(clearedText([]), null);
  same(clearedText(["title"]), "The node can't clear title, only replace it.");
  same(clearedText(["title", "genre"]), "The node can't clear title, genre, only replace them.");
});

Deno.test("purge and empty answers say the node's words for what was freed", () => {
  const text = "freed 1.4 GB: 2 takes; 1 kept because other recordings use them";
  same(purgeText({ id: "x", freed: 1, takes_deleted: 2, takes_kept_shared: 1, freed_text: text }), "Purged: " + text);
  same(emptyText({ recordings: 2, freed: 1, takes_deleted: 2, takes_kept_shared: 1, freed_text: text }), "Bin emptied: 2 recordings purged, " + text);
});

Deno.test("export view: an idle node has no such export (lost, missing)", () => {
  same(exportView(render({ state: "idle" }), "share"), { kind: "lost", text: lostText("missing", "export") });
});

Deno.test("import view: an idle node has no such restore (lost, missing)", () => {
  same(importView(importing({ state: "idle" })), { kind: "lost", text: lostText("missing", "restore") });
});
