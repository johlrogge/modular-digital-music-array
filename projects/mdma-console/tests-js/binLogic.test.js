// The bin's decisions and words (ADR-055): confirm texts, the empty summary, the refusals of the track
// bin in words, and the set operations. No page, no network, no timers.
import {
  trackLabel,
  trackPurgeTitle,
  trackPurgeText,
  trackBinSub,
  binCounts,
  emptyConfirm,
  emptyPlan,
  emptyKinds,
  emptySummary,
  trackBinWhy,
  TRACK_REFUSALS,
  recordingsAbsent,
  sourceAbsent,
  recordingsSource,
  NO_SOURCE_ANSWER,
  movingText,
  binMany,
  restoreMany,
  movedText,
  restoredText,
  PURGED_HINT,
} from "../static/js/binLogic.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const apiError = (status, body) => Object.assign(new Error("api"), { status, body });
const HASH = "sha256:" + "ab".repeat(32);
const row = (extra = {}) => ({ hash: HASH, artist: "Artist", title: "Title", binned_at: "2026-12-08T10:00:00+00:00", bytes: 48_200_000, playlist_refs: 3, ...extra });

Deno.test("a track is named by title and artist, whichever it has", () => {
  same(trackLabel(row()), "Title – Artist");
  same(trackLabel(row({ artist: null })), "Title");
  same(trackLabel(row({ title: null })), "Artist");
  same(trackLabel(row({ title: null, artist: null })), "Untitled track");
});

Deno.test("the purge question says what is deleted, its size and the playlists that will miss it", () => {
  same(trackPurgeTitle(row()), "Purge “Title – Artist”?");
  same(trackPurgeText(row()), "The audio file (48.2 MB) is deleted for good and cannot be undone. It is in 3 playlists; those lines will show as unavailable.");
  same(trackPurgeText(row({ playlist_refs: 1 })), "The audio file (48.2 MB) is deleted for good and cannot be undone. It is in 1 playlist; that line will show as unavailable.");
  same(trackPurgeText(row({ playlist_refs: 0 })), "The audio file (48.2 MB) is deleted for good and cannot be undone.");
});

Deno.test("a binned track's line: artist, when, size and the playlists it is in", () => {
  const now = Date.parse("2026-12-08T12:00:00+00:00");
  same(trackBinSub(row(), now), "Artist · 2 h ago · 48.2 MB · in 3 playlists");
  same(trackBinSub(row({ artist: null, playlist_refs: 0 }), now), "2 h ago · 48.2 MB");
  same(trackBinSub(row({ playlist_refs: 1 }), now), "Artist · 2 h ago · 48.2 MB · in 1 playlist");
  same(trackBinSub(row({ binned_at: "not a time" }), now), "Artist · 48.2 MB · in 3 playlists");
});

Deno.test("the counts of the bin: tracks with their bytes, playlists, binned recordings (purged ones and a source not running count none)", () => {
  const recordings = [{ state: "binned" }, { state: "purged" }, { state: "binned" }, { state: "unknown" }];
  same(binCounts({ tracks: [row(), row({ bytes: 1_800_000 })], playlists: [{}], recordings }), { tracks: 2, trackBytes: 50_000_000, playlists: 1, recordings: 2 });
  same(binCounts({ tracks: [], playlists: [], recordings: null }), { tracks: 0, trackBytes: 0, playlists: 0, recordings: 0 });
});

Deno.test("the empty question lists each kind that has something, with sizes, singular and plural", () => {
  same(emptyConfirm({ tracks: 3, trackBytes: 48_200_000, playlists: 2, recordings: 1 }), {
    title: "Empty the bin?",
    text: "Deletes for good: 3 tracks (48.2 MB), 2 playlists, 1 recording. This cannot be undone.",
  });
  same(emptyConfirm({ tracks: 1, trackBytes: 900, playlists: 0, recordings: 0 }).text, "Deletes for good: 1 track (900 B). This cannot be undone.");
  same(emptyConfirm({ tracks: 0, trackBytes: 0, playlists: 1, recordings: 0 }).text, "Deletes for good: 1 playlist. This cannot be undone.");
});

Deno.test("the empty question names the archived duplicate copies that are kept, only when there are some", () => {
  const counts = { tracks: 1, trackBytes: 900, playlists: 0, recordings: 0 };
  same(emptyConfirm({ ...counts, archived: 4 }).text, "Deletes for good: 1 track (900 B). This cannot be undone. 4 archived duplicate copies are kept.");
  same(emptyConfirm({ ...counts, archived: 1 }).text, "Deletes for good: 1 track (900 B). This cannot be undone. 1 archived duplicate copy is kept.");
  same(emptyConfirm({ ...counts, archived: 0 }).text, "Deletes for good: 1 track (900 B). This cannot be undone.");
});

Deno.test("the empty summary says what each kind did; a failed kind does not hide the others", () => {
  const tracks = { kind: "tracks", answer: { tracks: 3, freed: 48_200_000, deleted: 3, kept_shared: 0 } };
  const playlists = { kind: "playlists", answer: { deleted: true } };
  const recordings = { kind: "recordings", answer: { recordings: 1, freed_text: "freed 1.4 GB" } };
  same(emptySummary([tracks, playlists, recordings]), { ok: true, text: "Bin emptied: 3 tracks (48.2 MB freed), all playlists, 1 recording, freed 1.4 GB" });
  const busy = apiError(409, { error: "x", reason: "busy" });
  same(emptySummary([{ kind: "tracks", error: busy }, playlists]), {
    ok: false,
    text: "Bin emptied: all playlists. Couldn't empty tracks: The library is busy; try again in a moment.",
  });
  same(emptySummary([{ kind: "recordings", error: apiError(503, { error: "x" }) }]).text, "Couldn't empty recordings: The recordings source is not running on this node.");
  same(emptySummary([{ kind: "tracks", error: busy }]), { ok: false, text: "Couldn't empty tracks: The library is busy; try again in a moment." });
  same(emptySummary([]), { ok: true, text: "The bin is empty" });
});

Deno.test("a purge that stopped says what it did and that a repeat finishes it", () => {
  const e = apiError(500, { error: "x", reason: "purge_failed", message: "disk", done: { deleted: 2, freed: 2000 } });
  same(emptySummary([{ kind: "tracks", error: e }]).text, "Couldn't empty tracks: The purge stopped after 2 tracks (2.0 kB): disk. Run it again to finish.");
});

Deno.test("the track bin's refusals in words", () => {
  same(TRACK_REFUSALS(apiError(409, { error: "x", reason: "purged" })), PURGED_HINT);
  same(PURGED_HINT, "Its audio was purged; add the file again to bring it back.");
  same(TRACK_REFUSALS(apiError(409, { error: "x", reason: "busy" })), "The library is busy; try again in a moment.");
  same(TRACK_REFUSALS(apiError(409, { error: "x", reason: "not_binned" })), "That track is not in the bin.");
  same(TRACK_REFUSALS(apiError(409, {})), null);
  same(trackBinWhy(apiError(409, { error: "x", reason: "busy" })), "The library is busy; try again in a moment.");
  same(trackBinWhy(apiError(404, { error: "no such track" })), "That track is no longer in the library.");
  same(trackBinWhy(apiError(422, { error: "abc is not a full track hash" })), "abc is not a full track hash");
  same(trackBinWhy(apiError(0, { error: "offline" })), "The node did not answer. Try again in a moment.");
});

Deno.test("the recordings section is not running only when the node's sources say so; a failed read is a failure", () => {
  same(recordingsAbsent(sourceAbsent()), ["Not running", "The recordings source is not running on this node."]);
  same(recordingsAbsent(apiError(503, { error: "no gateway" })), null);
  same(recordingsAbsent(apiError(500, { error: "x" })), null);
  same(recordingsAbsent(null), null);
  const described = (...capabilities) => ({ type: "described", data: { name: "n", capabilities } });
  const undescribed = { type: "undescribed", data: { name: "x", cause: "timed out" } };
  same(recordingsSource([described("devices"), described("recordings", "capture")]), "present");
  same(recordingsSource([undescribed, described("recordings")]), "present");
  same(recordingsSource([described("devices")]), "absent");
  same(recordingsSource([]), "absent");
  same(recordingsSource(null), "absent");
  // a source that did not describe itself may be the recordings source: unknown, not "not running"
  same(recordingsSource([described("devices"), undescribed]), "unknown");
  same(NO_SOURCE_ANSWER, "No answer from the recordings source");
});

Deno.test("the empty plan waits for every kind, treats a source that is not running as nothing, and is blocked by a kind that failed to list", () => {
  const tracks = { list: [row()] };
  const playlists = { list: [] };
  same(emptyPlan({ tracks, playlists }).ready, false); // recordings not answered yet
  same(emptyPlan({ tracks, playlists, recordings: { failed: true } }).ready, false);
  same(emptyPlan({ tracks, playlists: { failed: true }, recordings: { absent: true } }).ready, false);
  const plan = emptyPlan({ tracks, playlists, recordings: { absent: true } });
  same(plan, { ready: true, counts: { tracks: 1, trackBytes: 48_200_000, playlists: 0, recordings: 0 }, kinds: ["tracks"] });
  same(emptyPlan({ tracks: { list: [] }, playlists, recordings: { list: [] } }).kinds, []);
  same(emptyPlan({ tracks, playlists: { list: [{}] }, recordings: { list: [{ state: "binned" }] } }).kinds, ["tracks", "playlists", "recordings"]);
  same(emptyPlan({ tracks: { list: [] }, playlists, recordings: { list: [{ state: "purged" }] } }).kinds, []); // a purged recording has no audio left to delete
});

Deno.test("emptying each kind in turn: a failure in one does not stop or hide the others", async () => {
  const boom = apiError(409, { error: "x", reason: "busy" });
  const order = [];
  const results = await emptyKinds(["tracks", "playlists", "recordings"], {
    tracks: async () => (order.push("tracks"), Promise.reject(boom)),
    playlists: async () => (order.push("playlists"), { deleted: true }),
    recordings: async () => (order.push("recordings"), { recordings: 1, freed_text: "" }),
  });
  same(order, ["tracks", "playlists", "recordings"]);
  same(results.map((r) => [r.kind, r.error ? "failed" : "ok"]), [["tracks", "failed"], ["playlists", "ok"], ["recordings", "ok"]]);
  same(emptySummary(results).ok, false);
});

Deno.test("the toast while a set moves says how many", () => {
  same(movingText(3), "Moving 3 songs to bin…");
  same(movingText(1), "Moving 1 song to bin…");
});

Deno.test("moving a set to the bin: every track is tried and the failures are kept", async () => {
  const boom = apiError(409, { error: "x", reason: "busy" });
  const tried = [];
  const out = await binMany(["a", "b", "c"], async (hash) => {
    tried.push(hash);
    if (hash === "b") throw boom;
  });
  same(tried, ["a", "b", "c"]);
  same(out.binned, ["a", "c"]);
  same(out.failed.map((f) => f.hash), ["b"]);
  same(out.failed[0].error === boom, true);
});

Deno.test("restoring a set: the same shape, in the order given", async () => {
  const out = await restoreMany(["a", "b"], async () => {});
  same(out, { done: ["a", "b"], failed: [] });
  const bin = await binMany(["a"], async () => {});
  same(bin, { binned: ["a"], failed: [] });
});

Deno.test("what moving to the bin says: all, some, none", () => {
  const busy = { hash: "b", error: apiError(409, { error: "x", reason: "busy" }) };
  same(movedText(3, { binned: ["a", "b", "c"], failed: [] }), "Moved 3 songs to bin");
  same(movedText(1, { binned: ["a"], failed: [] }), "Moved 1 song to bin");
  same(movedText(3, { binned: ["a", "c"], failed: [busy] }), "Moved 2 of 3 songs to bin; 1 failed: The library is busy; try again in a moment.");
  same(movedText(2, { binned: [], failed: [busy, busy] }), "Couldn't move to bin: The library is busy; try again in a moment.");
});

Deno.test("what undoing it says: all, some", () => {
  const purged = { hash: "b", error: apiError(409, { error: "x", reason: "purged" }) };
  same(restoredText(2, { done: ["a", "b"], failed: [] }), "Restored 2 songs");
  same(restoredText(1, { done: ["a"], failed: [] }), "Restored 1 song");
  same(restoredText(2, { done: ["a"], failed: [purged] }), "Restored 1 of 2 songs; 1 failed: " + PURGED_HINT);
  same(restoredText(1, { done: [], failed: [purged] }), "Couldn't restore: " + PURGED_HINT);
});
