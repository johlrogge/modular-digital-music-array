// The pure part of the rekordbox stick import on the Drives page, over the usb_protocol fixtures: the
// card's states, the summary's words, paging, the selection and the refusals (ADR-057).
import {
  BUCKETS,
  CHANGE_ACTIONS,
  MISSING_REASONS,
  REMOVE_NOW,
  failuresOf,
  buildSelection,
  setVerifyProbable,
  cannotStart,
  changeView,
  draftLine,
  initialDraft,
  isChosen,
  isExcluded,
  missingReason,
  pageRows,
  pager,
  playlistView,
  readSummary,
  rekordboxRefusal,
  runningView,
  sectionKey,
  setKind,
  setMode,
  setOrphaned,
  summaryLines,
  toggleChosen,
  toggleExcluded,
  toggleFirst,
  trackView,
} from "../rekordboxLogic.js";
import { driveStates, drivesNavStatus, pageModel } from "../drivesLogic.js";
import { formatBytes } from "../../../mdma-console/static/js/format.js";
import { refusal } from "../../../mdma-console/tests-js/fixtures/fakeHost.js";
import {
  entry,
  pageBucket,
  pageChanges,
  pageChangesMetadata,
  pageChangesCues,
  pageOrphaned,
  pagePastTheEnd,
  pagePlaylistTracks,
  pagePlaylists,
  pageUnlisted,
  planPageRequest,
  refusalDetail,
  refusalNewer,
  refusalNotRekordbox,
  refusalUnknownPlaylist,
  refusalUnsupported,
  rekordboxPlanned,
  rekordboxRunning,
  rekordboxSent,
  startRequestRekordbox,
  startRequestRekordboxAll,
  startRequestRekordboxExclude,
  startRequestRekordboxVerify,
  statusNotAStickJson,
  statusRekordboxJson,
  wordsChangeAction,
  wordsMissingReason,
  stick,
} from "./fixtures.js";
import { same } from "./pageKit.js";

const summary = () => readSummary(statusRekordboxJson.status.rekordbox);
const fmt = (n) => n + " B";

// ---- the summary ------------------------------------------------------------------------------------

Deno.test("summary: the plan in numbers, read from the status the node writes", () => {
  const s = summary();
  same(s.exported, "2026-12-01");
  // this node leaves tracks out; one that does not say so does not
  same(s.takesExclude, true);
  const { takes_exclude: _, ...older } = statusRekordboxJson.status.rekordbox;
  same(readSummary(older).takesExclude, false);
  // it skips probable tracks and checks them when asked; one that does not say so does not
  same(s.takesVerify, true);
  const { takes_verify: __, ...before } = statusRekordboxJson.status.rekordbox;
  same(readSummary(before).takesVerify, false);
  same([s.playlists, s.orphaned, s.tracks], [120, 1, 46]);
  same(s.buckets, [
    { key: "same_file", label: "same file", count: 40 },
    { key: "new", label: "new", count: 5 },
    { key: "skipped", label: "skipped", count: 1 },
  ]);
  same(s.bucketSections.map((b) => [b.label, b.section, b.count]), [
    ["Same file", { bucket: "same_file" }, 40],
    ["New", { bucket: "new" }, 5],
    ["Skipped: deleted on the node", { bucket: { skipped: "deleted" } }, 1],
  ]);
  same(s.changes.map((c) => [c.kind, c.count, c.optional]), [["bpm", 12, null], ["key", 10, null], ["beat_grid", 30, null], ["cue", 25, "cues"], ["energy", 8, "energy"], ["metadata", 19, "metadata"]]);
  same(s.defaultKinds, { playlists: true, cues: true, energy: true, metadata: true, audio: true });
  same([s.bringIn, s.bytes, s.unlistedAudio], [5, 52428800, 1]);
});

Deno.test("summary: the card's words, export date first; a stick that does not say its date says so", () => {
  same(summaryLines(summary(), fmt), [
    "Exported by rekordbox on 2026-12-01",
    "120 playlists, 46 tracks (1 in no playlist)",
    "Tracks: 40 same file, 5 new, 1 skipped",
    "Audio to bring in: 5 tracks, 52428800 B",
    "Changes: 12 BPM, 10 key, 30 beat grid, 25 cues, 8 energy, 19 metadata",
    "1 audio file on the stick not in rekordbox's list: not imported",
  ]);
  const bare = readSummary({ ...statusRekordboxJson.status.rekordbox, exported: null, changes: [], unlisted_audio: 0, buckets: { total: 2, same_file: 2 }, bytes_not_in_library: 0 });
  same(summaryLines(bare, fmt), ["Export date not on the stick", "120 playlists, 2 tracks (1 in no playlist)", "Tracks: 2 same file", "No audio to bring in: the library has every track", "No changes to BPM, key, grid, cues, energy or metadata"]);
});

Deno.test("summary: every bucket of the protocol has a place, and buckets of a newer node are counted, not paged", () => {
  const all = { total: 12, same_file: 1, same_audio: 1, different_file: 1, deleted: 1, purged: 1, not_in_library: 1, restore: 1, ambiguous: 1, broken: 1, unknown: 3 };
  const s = readSummary({ ...statusRekordboxJson.status.rekordbox, buckets: all });
  same(s.buckets.map((b) => [b.key, b.count]), [["same_file", 1], ["same_audio", 1], ["same_track", 1], ["new", 1], ["restore", 1], ["skipped", 2], ["ambiguous", 1], ["broken", 1]]);
  same(s.bucketSections.length, 9);
  same(s.unknownBuckets, 3);
  same(s.bringIn, 2); // new and restore bring their audio
  same(BUCKETS.flatMap((b) => b.fields).sort(), ["ambiguous", "broken", "deleted", "different_file", "not_in_library", "purged", "restore", "same_audio", "same_file"]);
  same(readSummary(null), null);
});

// ---- the card ---------------------------------------------------------------------------------------

Deno.test("card: a rekordbox stick offers its import first, and the music import for the rest", () => {
  const { drives } = pageModel([stick()], null);
  same(drives[0].stick, true);
  same(drives[0].buttons.map((b) => [b.id, b.label, !!b.primary]), [["plan_rekordbox", "Import from rekordbox stick", true], ["plan", "Import files into inbox", false], ["eject", "Eject", false]]);
  // a plain drive is as before
  same(pageModel([entry("sda1")], null).drives[0].buttons.map((b) => b.id), ["plan", "plan_rekordbox", "eject"]);
});

Deno.test("card: planning is worded for the stick and polled fast", () => {
  const planning = rekordboxPlanned({ phase: "hashing", rekordbox: undefined });
  const [d] = driveStates([stick()], planning);
  same([d.detail, d.activity, d.running, d.kind], ["Reading the rekordbox stick", "busy", true, "rekordbox"]);
  same(drivesNavStatus([stick()], planning).poll_s, 2);
  const counted = rekordboxPlanned({ phase: "hashing", rekordbox: undefined, progress: { ...planning.progress, files_done: 10, files_total: 40 } });
  const [c] = driveStates([stick()], counted);
  same([c.detail, c.progress], ["Reading the rekordbox stick, 10 of 40", 0.25]);
});

Deno.test("card: a plan that waits shows its summary and offers review; a plan without a summary offers to plan again", () => {
  const { drives } = pageModel([stick()], rekordboxPlanned(), { formatBytes: fmt, lines: statusRekordboxJson.lines });
  const d = drives[0];
  same([d.detail, d.activity, d.planId], ["Rekordbox plan ready, waiting for OK", "waiting", 7]);
  same(d.summaryLines[0], "Exported by rekordbox on 2026-12-01");
  same(d.buttons.map((b) => b.label), ["Review and import", "Not now", "Eject"]);
  const noSummary = pageModel([stick()], rekordboxPlanned({ rekordbox: undefined })).drives[0];
  same(noSummary.buttons.map((b) => b.label), ["Plan again", "Not now", "Eject"]);
});

Deno.test("card: importing shows tracks settled and the broken tracks; all audio sent is the status's field, not its words", () => {
  const lines = ["12/46 tracks: 2 converting, 10 applied, 1 broken; audio 20 B of 50 B"];
  const [d] = driveStates([stick()], rekordboxRunning(), { formatBytes: fmt, lines });
  same([d.detail, d.progress, d.allSent], ["Importing 12 of 46", 12 / 46, false]);
  same(d.failures, ["Gone - Away: unreadable"]);
  same(driveStates([stick()], rekordboxSent())[0].allSent, true);
  // the node's line alone does not say it (a node from before the field: not sent)
  const said = [...lines, "All audio is sent: the stick may be removed; conversions and facts go on"];
  same(driveStates([stick()], rekordboxRunning(), { lines: said })[0].allSent, false);
  // over: an eject asks nothing anyway, so the card says nothing more of it
  same(driveStates([stick()], rekordboxSent({ phase: "done" }))[0].allSent, false);
  same(REMOVE_NOW.startsWith("You can remove the stick now"), true);
});

Deno.test("card: a drive the plug-in did not mark as a stick may be imported as one; a recorder card may not", () => {
  const plain = pageModel([entry("sda1")], null).drives[0];
  same(plain.buttons.map((b) => [b.id, b.label, !!b.primary]), [["plan", "Import into inbox", true], ["plan_rekordbox", "Import as rekordbox stick", false], ["eject", "Eject", false]]);
  const recorder = { ...entry("sdc1"), state: { state: "registered", id: "6f1c0b5e-58d9-4a46-a4a2-5bb7c1d0e8a1", role: { role: "recorder" } } };
  same(pageModel([recorder], null).drives[0].buttons.map((b) => b.id), ["eject"]);
  // the node's plan of a drive that is not a stick fails, and the card says it in the node's words
  const notAStick = rekordboxPlanned({ phase: "failed", rekordbox: undefined, error: "not a rekordbox stick: MUSIC has no PIONEER/rekordbox/export.pdb", job: 5 });
  const failed = pageModel([entry("sda1")], notAStick).drives[0];
  same([failed.detail, failed.error], ["Import failed", "not a rekordbox stick: MUSIC has no PIONEER/rekordbox/export.pdb"]);
  same(failed.buttons.map((b) => b.id), ["plan", "plan_rekordbox", "dismiss", "eject"]);
});

Deno.test("card: the running numbers, from the progress the node fills, and the broken tracks", () => {
  same(runningView(rekordboxRunning()), { detail: "Importing 12 of 46", progress: 12 / 46 });
  same(runningView(rekordboxPlanned({ phase: "copying" })), { detail: "Importing", progress: undefined });
  same(failuresOf(rekordboxRunning()), ["Gone - Away: unreadable"]);
  same(failuresOf({ failures: [null, "x", { name: "A", reason: "empty" }] }), ["A: empty"]);
});

Deno.test("card: a drive the node found is no rekordbox stick offers only its music import, as a first import", () => {
  const notAStick = statusNotAStickJson.status;
  const [d] = pageModel([entry("sda1", "CDJ_RB_HW1")], notAStick).drives;
  same([d.detail, d.activity, d.notStick, d.error], ["Not a rekordbox stick", "attention", true, notAStick.error]);
  same(d.buttons.map((b) => [b.id, b.label]), [["plan", "Import into inbox"], ["dismiss", "Dismiss"], ["eject", "Eject"]]);
  const seen = pageModel([entry("sda1", "CDJ_RB_HW1")], { ...notAStick, acknowledged: true }).drives[0];
  same([seen.detail, seen.buttons.map((b) => b.id)], ["Ready", ["plan", "eject"]]);
  // a failure of a kind this console does not know is a failure like any other
  same(pageModel([entry("sda1")], { ...notAStick, failure: "unknown" }).drives[0].buttons.map((b) => b.id), ["plan", "plan_rekordbox", "dismiss", "eject"]);
});

Deno.test("card: done, with broken tracks, asks for attention until dismissed, then offers the import again", () => {
  const done = rekordboxRunning({ phase: "done" });
  const d = pageModel([stick()], done).drives[0];
  same([d.detail, d.activity], ["Imported 10, 1 broken", "attention"]);
  same(d.buttons.map((b) => b.label), ["Import from rekordbox stick", "Import files into inbox", "Dismiss", "Eject"]);
  const seen = pageModel([stick()], { ...done, acknowledged: true }).drives[0];
  same([seen.detail, seen.activity, seen.failures], ["Imported 10 from rekordbox", "ok", []]);
  same(pageModel([stick()], rekordboxRunning({ phase: "cancelled" })).drives[0].detail, "Import cancelled");
});

// ---- paging -----------------------------------------------------------------------------------------

Deno.test("paging: where a page is, and where the ones around it start", () => {
  same(pager(120, 0, 50), { text: "1–50 of 120", prev: null, next: 50 });
  same(pager(120, 50, 50), { text: "51–100 of 120", prev: 0, next: 100 });
  same(pager(120, 100, 20), { text: "101–120 of 120", prev: 50, next: null });
  same(pager(0, 0, 0), { text: "None", prev: null, next: null });
  same(pager(4, 0, 4), { text: "1–4 of 4", prev: null, next: null });
});

Deno.test("paging: an answer is the page asked for only when plan, section and offset match", () => {
  same(pageRows(pagePlaylists, 7, "playlists", 0).total, 120);
  same(pageRows(pagePlaylistTracks, 7, { playlist_tracks: ["Sets", "2026", "Warm"] }, 0).items.length, 3);
  same(pageRows(pageBucket, 7, { bucket: { skipped: "purged" } }, 0).total, 1);
  same(pageRows(pageChanges, 7, { changes: "beat_grid" }, 0).total, 30);
  same(pageRows(pagePastTheEnd, 7, "orphaned", 1000), { total: 1, items: [] });
  same(pageRows(pagePlaylists, 8, "playlists", 0), null);
  same(pageRows(pagePlaylists, 7, "orphaned", 0), null);
  same(pageRows(pagePlaylists, 7, "playlists", 50), null);
  same(pageRows({ op: "Status" }, 7, "playlists", 0), null);
  // the section a request names is the one the answer echoes
  same(sectionKey(planPageRequest.section), sectionKey(pagePlaylistTracks.section));
});

// ---- rows -------------------------------------------------------------------------------------------

Deno.test("rows: playlists with their counts and the replaces badge", () => {
  const [warm, peak] = pagePlaylists.rows.items.map(playlistView);
  same(warm, { id: ["Sets", "2026", "Warm"], name: "Sets / 2026 / Warm", sub: "2 in library, 1 new, 1 missing", replaces: true, tracks: 4 });
  same([peak.name, peak.sub, peak.replaces], ["Peak", "2 in library", false]);
  same(playlistView({ id: ["A"], mdma_name: "A_", in_library: 0 }).sub, "becomes A_; 0 in library");
});

Deno.test("rows: tracks in the node's words for how they stand", () => {
  same(pagePlaylistTracks.rows.items.map(trackView).map((t) => [t.who, t.state]), [
    ["Artist - Title", "in library (same file)"],
    ["Untitled", "new: audio to bring in"],
    ["Gone - Away", "missing: deleted on the node"],
  ]);
  same(pagePlaylistTracks.rows.items.map(trackView).map((t) => [t.id, t.location]), [
    [11, "/Contents/Artist/title.flac"],
    [12, "/Contents/untitled.mp3"],
    [13, "/Contents/Gone/away.mp3"],
  ]);
  // a row without an id cannot be left out
  same([trackView({ track: { who: "X" } }).id, trackView({ track: { who: "X" } }).location], [null, ""]);
  same(trackView(pageOrphaned.rows.items[0]).state, "in library (same track, other file)");
  same(trackView(pageBucket.rows.items[0]).state, "missing: purged on the node");
  same([missingReason("absent"), missingReason({ refused: "undecodable" }), missingReason({ newer: 1 }), missingReason("hash_mismatch")], ["file not on stick", "refused: undecodable", "unknown", "hash mismatch"]);
});

Deno.test("rows: changes old → new, with the action and a conflict's copies", () => {
  same(changeView(pageChanges.rows.items[0]), { who: "Artist - Title", detail: "grid: first beat 156 ms, 128.00 bpm, 4/bar → first beat 0 ms, 128.00 bpm, 4/bar" });
  same(pageChangesMetadata.rows.items.map(changeView).map((c) => c.detail), ["album artist: none → Various", "comment: Nice → none (conflict: nothing written) (2 copies disagree)"]);
  same(pageUnlisted.rows.items[0], { path: "Contents/Stray/loose.mp3", bytes: 7340032 });
});

Deno.test("rows: a track whose adopted cues the import keeps says so, not none → none", () => {
  same(pageChangesCues.rows.items.map(changeView).map((c) => c.detail), ["cue: none → Cue Memory @1000ms", "kept MDMA's cues (adopted)"]);
});

// ---- the selection ------------------------------------------------------------------------------------

const warm = ["Sets", "2026", "Warm"];
const peak = ["Peak"];

Deno.test("selection: starts from every playlist, the orphans and the plan's kinds", () => {
  const d = initialDraft(7, summary());
  same(buildSelection(d), { playlists: { all: { first: [] } }, orphaned: "all", kinds: { playlists: true, cues: true, energy: true, metadata: true, audio: true } });
  // audio follows the plan: off when the library has every track
  const none = readSummary({ ...statusRekordboxJson.status.rekordbox, default_kinds: { ...statusRekordboxJson.status.rekordbox.default_kinds, audio: false } });
  same(initialDraft(7, none).kinds.audio, false);
});

Deno.test("selection: all playlists with a fast lane, in the order they were marked; the wire shape of the fixture", () => {
  let d = initialDraft(7, summary());
  d = toggleFirst(d, peak);
  d = toggleFirst(d, warm);
  d = setKind(setKind(d, "energy", false), "audio", false);
  same(buildSelection(d), startRequestRekordboxAll.selection);
  // in "all" the fast lane chooses nothing (every playlist is), so nothing stale is left behind
  same(d.chosen, []);
  d = toggleFirst(d, peak);
  same([buildSelection(d).playlists, d.chosen], [{ all: { first: [warm] } }, []]);
  same(isChosen(d, peak), true);
});

Deno.test("selection: only the chosen playlists, the first ones first; the wire shape of the fixture", () => {
  let d = setMode(initialDraft(7, summary()), "only");
  same(isChosen(d, warm), false);
  d = toggleChosen(d, peak);
  d = toggleFirst(d, warm); // first means chosen
  d = setKind(d, "cues", false);
  d = setOrphaned(d, "none");
  const selection = buildSelection(d);
  same(selection.playlists, startRequestRekordbox.selection.playlists);
  same(selection.kinds, startRequestRekordbox.selection.kinds);
  same(selection.orphaned, "none");
  // taking a playlist out takes it out of the fast lane too
  d = toggleChosen(d, warm);
  same([buildSelection(d).playlists, d.first], [{ only: [peak] }, []]);
});

Deno.test("selection: start needs something to import, and the draft is said in a line", () => {
  const s = summary();
  let d = setMode(initialDraft(7, s), "only");
  same(cannotStart(d, s), null); // the orphaned track is still in
  d = setOrphaned(d, "none");
  same(cannotStart(d, s), "Choose a playlist, or the tracks in no playlist.");
  same(cannotStart(toggleChosen(d, peak), s), null);
  same(draftLine(toggleFirst(initialDraft(7, s), warm), s), "All 120 playlists, Sets / 2026 / Warm first; 1 track in no playlist. BPM, key and grid, playlists, cues, energy, metadata, audio.");
  same(draftLine(setKind(d, "audio", false), s), "0 chosen playlists; not the tracks in no playlist. BPM, key and grid, playlists, cues, energy, metadata.");
});

Deno.test("selection: tracks left out are kept across pages, sent as exclude, and said in the line", () => {
  const s = summary();
  let d = initialDraft(7, s);
  same([d.exclude, "exclude" in buildSelection(d)], [[], false]); // none: written as before
  // unticked on one page (a playlist's tracks), then on another (the orphans): the draft keeps both
  d = toggleExcluded(d, 42);
  d = toggleExcluded(d, 7);
  same([isExcluded(d, 42), isExcluded(d, 7), isExcluded(d, 11)], [true, true, false]);
  same(buildSelection(d), startRequestRekordboxExclude.selection);
  same(draftLine(d, s), "All 120 playlists; 1 track in no playlist; 2 excluded. BPM, key and grid, playlists, cues, energy, metadata, audio.");
  // ticked again, it is imported again
  d = toggleExcluded(d, 42);
  same([buildSelection(d).exclude, draftLine(d, s).includes("; 1 excluded.")], [[7], true]);
  // a new plan starts a new draft: nothing remembered
  same(initialDraft(8, s).exclude, []);
});

Deno.test("selection: the probable tracks are skipped unless asked, then sent as verify_probable and said", () => {
  const s = summary();
  let d = initialDraft(7, s);
  same([d.verifyProbable, "verify_probable" in buildSelection(d)], [false, false]); // off: written as before
  d = setVerifyProbable(d, true);
  same(buildSelection(d), startRequestRekordboxVerify.selection);
  same(draftLine(d, s), "All 120 playlists; 1 track in no playlist; tracks probably in the library checked too. BPM, key and grid, playlists, cues, energy, metadata, audio.");
  same("verify_probable" in buildSelection(setVerifyProbable(d, false)), false);
});

// ---- refusals -----------------------------------------------------------------------------------------

Deno.test("refusals: a plan that is gone or stale offers to plan again; the rest are typed messages", () => {
  // as the console forwards them: kind from source_protocol's import_kind, detail the ImportRefusal
  same(rekordboxRefusal(refusal("conflict", { detail: { error: "no_plan" } })).kind, "replan");
  const stale = rekordboxRefusal(refusal("conflict", { detail: { error: "stale", message: "plan 6 is not the plan that was made (7)" } }));
  same(stale, { kind: "replan", text: "This plan is out of date (plan 6 is not the plan that was made (7)). Plan again." });
  same(rekordboxRefusal(refusal("conflict", { detail: refusalDetail(refusalNotRekordbox) })).kind, "replan");
  same(rekordboxRefusal(refusal("not_found", { detail: refusalDetail(refusalUnknownPlaylist) })), { kind: "message", text: "The plan has no playlist Sets / Nope. Take it out of the selection." });
  same(rekordboxRefusal(refusal("unavailable", { detail: refusalDetail(refusalUnsupported) })), { kind: "message", text: "This node cannot import a rekordbox stick yet. Update the node." });
  same(rekordboxRefusal(refusal("busy", { detail: { error: "not_ready" } })).kind, "message");
  // busy, unreachable and a refusal of a newer node are the page's usual handling
  same(rekordboxRefusal(refusal("busy", { detail: { error: "busy", running: "x" } })).kind, "other");
  same(rekordboxRefusal(refusal("unreachable")).kind, "other");
  same(rekordboxRefusal(refusal("unknown", { detail: refusalDetail(refusalNewer) })).kind, "other");
});

Deno.test("words: the reasons and actions are the node's, as usb_protocol's word fixtures say them", () => {
  // the fixtures are built from rekordbox_import::words by rekordbox_import/tests/words_fixtures.rs
  same(MISSING_REASONS.absent, wordsMissingReason.absent);
  for (const { reason, words } of wordsMissingReason.reasons) same([reason, missingReason(reason)], [reason, words]);
  same(missingReason("from_a_newer_node"), wordsMissingReason.unknown);
  const plain = wordsMissingReason.reasons.filter((r) => typeof r.reason === "string").map((r) => r.reason);
  same(Object.keys(MISSING_REASONS).sort(), [...plain].sort());
  same(Object.entries(CHANGE_ACTIONS), wordsChangeAction.map((a) => [a.action, a.words]));
});

Deno.test("the real formatBytes words the bytes to bring in", () => {
  same(summaryLines(summary(), formatBytes)[3].startsWith("Audio to bring in: 5 tracks, "), true);
});
