// The recordings pages' decisions and words: no page, no network, no timers.
import {
  REFUSALS,
  chooseLevel,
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
  BIN_REFUSALS,
  partLengths,
  locate,
  globalPosition,
  clock,
  progressText,
  PRELOAD_MS,
  HANDOFF_LEAD_MS,
  nextPart,
  preloadPart,
  handoffDelay,
  pendingRow,
  pendingVerdict,
  pendingResolved,
  pendingIds,
  expectSession,
} from "../static/js/recordingsLogic.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

// A capture start as the node sends it (UTC), made from a local clock time so the test holds in any zone.
const startedAt = (h, m) => new Date(2026, 11, 5, h, m).toISOString();

Deno.test("a saving row says when the capture began, in local time, and that it takes minutes", () => {
  same(pendingRow({ session: "s", state: "saving", started_at: startedAt(21, 4) }), {
    title: "Saving…",
    sub: "Saving recording from 21:04 — this can take several minutes",
  });
  same(pendingRow({ session: "s", state: "saving", started_at: startedAt(9, 5) }).sub, "Saving recording from 09:05 — this can take several minutes");
});

Deno.test("a waiting row is a saving row that has not begun, and a missing start is left out", () => {
  same(pendingRow({ session: "s", state: "waiting", started_at: startedAt(21, 4) }), {
    title: "Saving…",
    sub: "Waiting to save recording from 21:04 — this can take several minutes",
  });
  same(pendingRow({ session: "s", state: "saving", started_at: null }).sub, "Saving recording — this can take several minutes");
});

Deno.test("pending rows are watched for as long as there are any, never for a fixed time", () => {
  same(pendingVerdict([]), "done");
  same(pendingVerdict([{ session: "a" }]), "progress");
  same(pendingVerdict(Array(50).fill({ session: "a" })), "progress");
});

Deno.test("a row that failed says why and that it is tried again", () => {
  same(pendingRow({ session: "s", state: "failed", reason: "not enough space", started_at: startedAt(21, 4) }), {
    title: "Not saved yet",
    sub: "Couldn't save recording from 21:04: not enough space — it is tried again",
  });
  same(pendingRow({ session: "s", state: "failed", reason: "x", started_at: null }).sub, "Couldn't save recording: x — it is tried again");
});

const rows = (...ids) => ids.map((session) => ({ session, state: "saving", started_at: null }));

Deno.test("the list is read again when a session that was pending is not any more, whichever it was", () => {
  same(pendingResolved(new Set(["a"]), rows()), true);
  same(pendingResolved(new Set(["a", "b"]), rows("b")), true);
  // One finished while another came in the same poll: the count is the same, the set is not.
  same(pendingResolved(new Set(["a"]), rows("b")), true);
  same(pendingResolved(new Set(["a"]), rows("a")), false);
  same(pendingResolved(new Set(["a"]), rows("a", "b")), false);
  same(pendingResolved(new Set(), rows("a")), false);
  same(pendingResolved(new Set(), rows()), false);
});

Deno.test("a session that ended is expected: absent from the first answer it is already a recording", () => {
  // Seeded by the stop (`recordingEnded(session)`), then the first answer is empty: it resolved.
  const shown = expectSession(new Set(), "20261205T101500Z");
  same([...shown], ["20261205T101500Z"]);
  same(pendingResolved(shown, rows()), true);
  // Still being saved: still expected.
  same(pendingResolved(shown, rows("20261205T101500Z")), false);
  // No session given (a source that does not say): nothing more is expected.
  same([...expectSession(new Set(["a"]), undefined)], ["a"]);
});

Deno.test("what is shown after an answer is what the answer lists", () => {
  same([...pendingIds(rows("b", "c"))], ["b", "c"]);
  same([...pendingIds(rows())], []);
});

const apiError = (status, body) => Object.assign(new Error("api"), { status, body });
const preset = (key) => ({ key, label: key.toUpperCase(), format: {}, normalize: "peak:-1" });
const part = { name: "a.flac", duration: "1:02:06", format: "FLAC", size: "1.4 GB" };
const row = (o = {}) => ({ id: "abc", short_id: "ab", title: "Set", artist: "DJ", genre: null, description: null, recorded: "2026-03-14 23:11 (recorder clock)", length: "2h04m", parts: [part], device: "DR-40X", cut_short: false, state: "active", cover_url: null, ...o });
const render = (o = {}) => ({ state: "running", phase: null, percent: null, eta_seconds: null, text: null, finished: null, failed: null, download_name: null, preset: "share", normalize: "peak:-1", status_url: "/s", download_url: null, ...o });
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

Deno.test("the bin's refusals add the recordings source not running (503) to the 409 table", () => {
  same(BIN_REFUSALS(apiError(503, { error: "the node's recordings source cannot be reached" })), "The recordings source is not running on this node.");
  same(BIN_REFUSALS(apiError(409, { reason: "job_running" })), REFUSALS(apiError(409, { reason: "job_running" })));
  same(BIN_REFUSALS(apiError(500, {})), null);
});

Deno.test("export start: a busy node is explained, anything else is the standard failure", () => {
  same(exportStartText(apiError(409, { reason: "job_running", error: "busy" })).includes("busy with"), true);
  same(exportStartText(apiError(422, { error: "unknown preset" })), "Couldn't start the export: unknown preset");
});

const asked = { preset: "share", normalize: "peak:-1" };

Deno.test("level: the preset's own while the user has not picked one, else the picked", () => {
  const offered = [{ ...preset("share"), normalize: "peak:-1" }, { ...preset("mp3"), normalize: "none" }];
  same(chooseLevel(offered, "share", null), "peak:-1");
  same(chooseLevel(offered, "mp3", null), "none");
  same(chooseLevel(offered, "mp3", "peak:-0.5"), "peak:-0.5");
  same(chooseLevel(offered, "gone", null), "");
});

Deno.test("export view: running shows the node's line", () => {
  same(exportView(render({ text: "mastering 41%" }), asked), { kind: "progress", text: "mastering 41%" });
  same(exportView(render(), asked).text, "Exporting…");
});

Deno.test("export view: finished with the asked preset and level offers the download", () => {
  const v = exportView(render({ state: "finished", finished: "Done", download_url: "/d", download_name: "set.flac" }), asked);
  same(v, { kind: "done", text: "Done", download: { href: "/d", name: "set.flac" } });
});

Deno.test("export view: a custom level that is the one asked for is done, not lost", () => {
  for (const normalize of ["none", "peak:-0.5"]) {
    const v = exportView(render({ state: "finished", normalize, finished: "Done", download_url: "/d", download_name: "set.flac" }), { preset: "share", normalize });
    same(v.kind, "done");
    same(v.download, { href: "/d", name: "set.flac" });
  }
});

Deno.test("export view: finished of another preset says the slot was taken and offers nothing", () => {
  const v = exportView(render({ state: "finished", preset: "mp3", download_url: "/d", download_name: "set.mp3" }), asked);
  same(v.kind, "lost");
  same(v.download, undefined);
  same(v.text.includes("Another export took the slot"), true);
});

Deno.test("export view: the same preset at another level than asked is not ours", () => {
  same(exportView(render({ state: "finished", normalize: "none", download_url: "/d" }), asked).kind, "lost");
  same(exportView(render({ state: "finished", normalize: "peak:-1", download_url: "/d" }), { preset: "share", normalize: "none" }).kind, "lost");
});

Deno.test("export view: a render the CLI asked for (no preset) is not ours", () => {
  same(exportView(render({ preset: null }), asked).kind, "lost");
  same(exportView(null, asked).kind, "lost");
});

Deno.test("export view: failed and stopped end it with the node's reason or ours", () => {
  same(exportView(render({ state: "failed", failed: "disk full" }), asked), { kind: "failed", text: "disk full" });
  same(exportView(render({ state: "stopped" }), asked), { kind: "failed", text: "The export was stopped." });
});

Deno.test("export view: finished without a download url is done with no link", () => {
  same(exportView(render({ state: "finished" }), asked), { kind: "done", text: "The export is ready." });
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

Deno.test("a purge answer says the node's words for what was freed", () => {
  const text = "freed 1.4 GB: 2 takes; 1 kept because other recordings use them";
  same(purgeText({ id: "x", freed: 1, takes_deleted: 2, takes_kept_shared: 1, freed_text: text }), "Purged: " + text);
});

Deno.test("export view: an idle node has no such export (lost, missing)", () => {
  same(exportView(render({ state: "idle" }), asked), { kind: "lost", text: lostText("missing", "export") });
});

Deno.test("import view: an idle node has no such restore (lost, missing)", () => {
  same(importView(importing({ state: "idle" })), { kind: "lost", text: lostText("missing", "restore") });
});

Deno.test("listen: part lengths count an unknown duration as 0", () => {
  same(partLengths([{ duration_ms: 1000 }, { duration_ms: null }, { duration_ms: 250 }]), [1000, 0, 250]);
});

Deno.test("listen: a global position falls in the part that holds it, at the offset into it", () => {
  const lengths = [1000, 2500, 500];
  same(locate(lengths, 0), { index: 0, offset: 0 });
  same(locate(lengths, 999), { index: 0, offset: 999 });
  same(locate(lengths, 1000), { index: 1, offset: 0 });
  same(locate(lengths, 3499), { index: 1, offset: 2499 });
  same(locate(lengths, 3500), { index: 2, offset: 0 });
});

Deno.test("listen: a position before the start or past the end is clamped", () => {
  const lengths = [1000, 2500];
  same(locate(lengths, -50), { index: 0, offset: 0 });
  same(locate(lengths, 99999), { index: 1, offset: 2500 });
  same(locate([], 5), { index: 0, offset: 0 });
});

Deno.test("listen: a part of unknown length is skipped over by a seek", () => {
  same(locate([0, 2000], 0), { index: 1, offset: 0 });
  same(locate([1000, 0, 2000], 1000), { index: 2, offset: 0 });
});

Deno.test("listen: the global position is the parts before plus the offset", () => {
  const lengths = [1000, 2500, 500];
  same(globalPosition(lengths, 0, 300), 300);
  same(globalPosition(lengths, 2, 100), 3600);
  same(globalPosition(lengths, 1, 0), locate(lengths, 1000).offset + 1000);
});

Deno.test("listen: the clock reads m:ss, and h:mm:ss from an hour, rounding down", () => {
  same(clock(0), "0:00");
  same(clock(999), "0:00");
  same(clock(187_000), "3:07");
  same(clock(3_726_000), "1:02:06");
  same(clock(-5), "0:00");
});

Deno.test("gapless: the next part is the one after, and none after the last", () => {
  same(nextPart(3, 0), 1);
  same(nextPart(3, 1), 2);
  same(nextPart(3, 2), null);
  same(nextPart(1, 0), null);
});

Deno.test("gapless: the next part is loaded once the current one is near its end, and only once", () => {
  same(preloadPart(3, 0, null, PRELOAD_MS + 1), null);
  same(preloadPart(3, 0, null, PRELOAD_MS), 1);
  same(preloadPart(3, 0, null, 0), 1);
  same(preloadPart(3, 0, 1, 100), null);
  same(preloadPart(3, 1, 1, 100), 2); // what the spare holds is the part just played, not the next
  same(preloadPart(3, 2, null, 100), null);
});

Deno.test("gapless: the hand-off is timed to start the next part a lead before the end, never in the past", () => {
  same(handoffDelay(5000), 5000 - HANDOFF_LEAD_MS);
  same(handoffDelay(HANDOFF_LEAD_MS), 0);
  same(handoffDelay(3), 0);
  same(handoffDelay(-20), 0);
});

Deno.test("gapless: the lead is short, so the overlap at a join stays small and the tail is not cut", () => {
  same(HANDOFF_LEAD_MS, 20);
  const lengths = [1000, 2500];
  same(globalPosition(lengths, 1, 0), lengths[0]); // the next part starts where the last one ended
});

Deno.test("listen: the progress line is elapsed over the sum of the parts", () => {
  same(progressText([60_000, 3_666_000], 62_000), "1:02 / 1:02:06");
});
