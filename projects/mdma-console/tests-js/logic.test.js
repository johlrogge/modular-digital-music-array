// Run with `just console-js-test`. Kept out of static/, which is all served.
import { markTarget, ON_MARK_MS, appendOps, editOutcome, insertedCount, addedAndSkipped, speakerRows, muteButton, previousAction, PREVIOUS_RESTARTS_AFTER_MS, outputWarning, metaLine, bandcampSummary, bandcampLine, uploadName, uploadPath, uploadRow, tooLarge, ingestSummary, inboxFiles, isConverting, fileNote, canActOn, ingestedOne, doneRows, packageRows, packageBadge, consoleChanged, pluginRows, updatesSummary, updateProgress, UPDATE_JOB, installJob, jobName, jobBusy, pendingFor, shown, ownedLogEvent, itemKey, isRecordingRef, isPreviewOf } from "../static/js/logic.js";
import { trackComparator, sortTracks, albumOrder, groupAlbums, groupArtists, visiblePlaylists, removeAt, moveToNext, reorder, filterGroups, isNarrowedBy, rangeOn, RANGES, bpmParam, bpmChip, BPM_PRESETS, migrateBpmRange,playlistRows, unavailableReason, albumCovers, outputDown, isIdle, trackTitle, markLabel, likeView, fnv, initials, placeholderTrack, coverOf, coverUrlOf, artKey, recentAlbums, cardTracks, playlistTracksIn } from "../static/js/logic.js";

import { fill } from "../static/js/dom.js";

import golden from "./fixtures/bpm_params.json" with { type: "json" }; // shared with the Rust test in src/api/library.rs

function eq(actual, expected) {
  if (actual !== expected) throw new Error("expected " + expected + ", got " + actual);
}

Deno.test("likeView: a heart says what a press does, and its key", () => {
  eq(JSON.stringify(likeView(false, "Song")), JSON.stringify({ pressed: false, icon: "heart", label: "Like Song", title: "Like (M)", keys: "M" }));
  eq(JSON.stringify(likeView(true, "Song")), JSON.stringify({ pressed: true, icon: "heart-fill", label: "Unlike Song", title: "Unlike (M)", keys: "M" }));
});

Deno.test("ownedLogEvent: an event with no log or the library log is the catalogue's; another log's is not", () => {
  eq(ownedLogEvent({ type: "FactsAsserted" }), true);
  eq(ownedLogEvent({ type: "FactsAsserted", log: "library" }), true);
  eq(ownedLogEvent({ type: "FactsAsserted", log: "recordings" }), false);
});

Deno.test("itemKey: a track is its hash, a recording 'recording:<uuid>', nothing stays null", () => {
  const hash = "sha256:" + "a".repeat(64);
  const uuid = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";
  eq(itemKey(hash), hash);
  eq(itemKey({ recording: uuid }), "recording:" + uuid);
  eq(itemKey(null), null);
  eq(itemKey(undefined), null);
  eq([isRecordingRef({ recording: uuid }), isRecordingRef(hash), isRecordingRef(null), isRecordingRef({ track: hash })].join(), "true,false,false,false");
  // One key per item, so the comparisons on store.player.now keep working: the same recording is equal,
  // and a recording is never a track (not even one whose hash were the uuid).
  eq(itemKey({ recording: uuid }) === itemKey({ recording: uuid }), true);
  eq(itemKey({ recording: uuid }) === itemKey(uuid), false);
  eq(isPreviewOf(hash, { now: itemKey({ recording: uuid }), preview: { back_to: hash } }), false);
});

Deno.test("shown: null, undefined and false are dropped; 0 and the empty string stay", () => {
  eq(JSON.stringify(shown(["a", null, undefined, false, 0, "", "b"])), JSON.stringify(["a", 0, "", "b"]));
  eq(shown(undefined).length, 0);
});

Deno.test("fill: an absent child is skipped, not rendered as the text \"null\" (the Updates page hint)", () => {
  let got;
  fill({ replaceChildren: (...kids) => (got = kids) }, "list", null, undefined, false);
  eq(JSON.stringify(got), JSON.stringify(["list"]));
});

Deno.test("package rows: a null update stays null, and the order is the node's", () => {
  const rows = packageRows([{ name: "mdma-console", version: "1", update_version: "2" }, { name: "mdma-library", version: "1", update_version: null }]);
  eq(JSON.stringify(rows), JSON.stringify([{ name: "mdma-console", version: "1", update: "2", optional: false }, { name: "mdma-library", version: "1", update: null, optional: false }]));
});

Deno.test("package badge: only an optional package says Optional", () => {
  const rows = packageRows([{ name: "mdma-usb", version: "1", optional: true }, { name: "mdma-library", version: "1", optional: false }, { name: "old", version: "1" }, { name: "odd", version: "1", optional: "yes" }]);
  eq(rows.map(packageBadge).join("|"), "Optional|||");
});

Deno.test("console changed: the package's version without its revision against the console the page came from", () => {
  const rows = (v) => [{ name: "mdma-library", version: "9" }, { name: "mdma-console", version: v }];
  eq(consoleChanged(rows("0.55.0_1"), "0.55.0"), false);
  eq(consoleChanged(rows("0.55.0"), "0.55.0"), false);
  eq(consoleChanged(rows("0.56.0_1"), "0.55.0"), true);
  eq(consoleChanged([{ name: "mdma-library", version: "9" }], "0.55.0"), false); // not listed: cannot tell, no reload
  eq(consoleChanged([], "0.55.0"), false);
});

Deno.test("plugin rows: the note is the version and what the plugin is; a missing part leaves no dangling dot", () => {
  const rows = pluginRows([{ name: "mdma-usb", version: "0.44.0_1", description: "USB sources" }, { name: "mdma-x", version: "1", description: "" }]);
  eq(JSON.stringify(rows), JSON.stringify([{ name: "mdma-usb", note: "0.44.0_1 · USB sources" }, { name: "mdma-x", note: "1" }]));
});

Deno.test("plugin rows: anything but a list is no plugins", () => {
  eq(pluginRows(null).length, 0);
  eq(pluginRows({ error: "boom" }).length, 0);
});

Deno.test("update progress: nothing yet, or running, goes on waiting (null)", () => {
  const pending = [{ name: "a", version: "1", update: "2" }];
  eq(updateProgress(pending, [{ name: "a", version: "1" }], null), null);
  eq(updateProgress(pending, [{ name: "a", version: "1" }], { state: "running", code: null }), null);
});

Deno.test("update progress: a failed update says it failed, with the exit code, or that it was interrupted", () => {
  eq(updateProgress([], [], { state: "failed", code: 1 }), "xbps-install failed with exit code 1");
  eq(updateProgress([], [], { state: "failed", code: null }), "interrupted (reboot or crash)");
});

Deno.test("update progress: ok with every pending package off its old version is done (empty string)", () => {
  const pending = [{ name: "a", version: "1", update: "2" }, { name: "b", version: "1", update: "3" }];
  eq(updateProgress(pending, [{ name: "a", version: "2" }, { name: "b", version: "3" }], { state: "ok", code: 0 }), "");
  eq(updateProgress([], [], { state: "ok", code: 0 }), "");
});

Deno.test("update progress: ok but a version unchanged is an error naming the package", () => {
  const pending = [{ name: "a", version: "1", update: "2" }, { name: "b", version: "1", update: "3" }];
  eq(updateProgress(pending, [{ name: "a", version: "2" }, { name: "b", version: "1" }], { state: "ok", code: 0 }), "the update finished, but b did not change");
});

Deno.test("jobs: an update and an install of one plugin are named and worded apart", () => {
  eq(jobName(UPDATE_JOB), "update");
  eq(jobName(installJob("mdma-usb")), "install mdma-usb");
  eq(jobName(undefined), "update");
  eq(jobBusy(UPDATE_JOB), "Updating…");
  eq(jobBusy(installJob("mdma-usb")), "Installing mdma-usb…");
});

Deno.test("jobs: an update waits on the packages with an update, an install on none", () => {
  const rows = [{ name: "a", version: "1", update: "2" }, { name: "b", version: "1", update: null }];
  eq(JSON.stringify(pendingFor(UPDATE_JOB, rows)), JSON.stringify([rows[0]]));
  eq(pendingFor(installJob("mdma-usb"), rows).length, 0);
});

Deno.test("update progress: a finished install is done when the package is installed, else an error naming it", () => {
  const last = { state: "ok", code: 0, job: installJob("mdma-usb") };
  eq(updateProgress([], [{ name: "mdma-library", version: "1" }, { name: "mdma-usb", version: "1" }], last), "");
  eq(updateProgress([], [{ name: "mdma-library", version: "1" }], last), "the install finished, but mdma-usb is not installed");
});

Deno.test("update progress: an install that is still going on, or failed, is told as any job is", () => {
  const job = installJob("mdma-usb");
  eq(updateProgress([], [], { state: "running", code: null, job }), null);
  eq(updateProgress([], [], { state: "failed", code: 1, job }), "xbps-install failed with exit code 1");
});

Deno.test("update progress: an install does not wait on the updates that were pending", () => {
  const stale = [{ name: "a", version: "1", update: "2" }];
  eq(updateProgress(stale, [{ name: "a", version: "1" }, { name: "mdma-usb", version: "1" }], { state: "ok", code: 0, job: installJob("mdma-usb") }), "");
});

Deno.test("package rows: anything but a list is no packages", () => {
  eq(packageRows(null).length, 0);
  eq(packageRows({}).length, 0);
});

Deno.test("updates summary: counts the updates, plural-aware, or says no updates were found", () => {
  eq(updatesSummary(packageRows([{ name: "a", version: "1", update_version: null }])), "No updates found. Check for newer versions.");
  eq(updatesSummary(packageRows([{ name: "a", version: "1", update_version: "2" }])), "1 update available");
  eq(updatesSummary(packageRows([{ name: "a", version: "1", update_version: "2" }, { name: "b", version: "1", update_version: "3" }])), "2 updates available");
  eq(updatesSummary([]), "No updates found. Check for newer versions.");
});

Deno.test("speakers: the current device is marked, labels fall back to the name", () => {
  const rows = speakerRows([{ name: "a", description: "Desk" }, { name: "b", description: null }], { device_name: "b" });
  eq(JSON.stringify(rows), JSON.stringify([{ name: "a", label: "Desk", current: false }, { name: "b", label: "b", current: true }]));
});

Deno.test("speakers: no current device (auto) marks nothing", () => {
  const rows = speakerRows([{ name: "a" }], { device_name: null });
  eq(rows[0].current, false);
  eq(speakerRows([{ name: "a" }], null)[0].current, false);
});

Deno.test("mute button: named Mute, pressed while muted, the crossed speaker and its tooltip say what a press does", () => {
  const on = muteButton({ state: "playing", now: "x", queue: [], output: "running", muted: false });
  eq(JSON.stringify(on), JSON.stringify({ icon: "speaker", label: "Mute", title: "Mute speaker", pressed: false, disabled: false }));
  const off = muteButton({ state: "playing", now: "x", queue: [], output: "running", muted: true });
  eq(JSON.stringify(off), JSON.stringify({ icon: "speaker-off", label: "Mute", title: "Unmute speaker", pressed: true, disabled: false }));
});

Deno.test("previous: more than 3 s in goes back to the start; at 3 s or before, to the previous track", () => {
  eq(JSON.stringify([0, 2999, PREVIOUS_RESTARTS_AFTER_MS, 3001, 200000].map(previousAction)), JSON.stringify(["previous", "previous", "previous", "restart", "restart"]));
  eq(previousAction(null), "restart"); // where it is not known yet: restarting is the harmless choice (#250)
});

Deno.test("output warning: a down output links to the speakers; offline, idle or a running output does not", () => {
  const down = { state: "playing", now: "x", queue: [], output: "stalled" };
  eq(JSON.stringify(outputWarning(down)), JSON.stringify({ text: "No audio output · choose a speaker", href: "#/settings/speakers" }));
  eq(outputWarning({ ...down, offline: true }), null);
  eq(outputWarning({ ...down, output: "running" }), null);
  eq(outputWarning({ ...down, state: "idle", now: null }), null);
  eq(outputWarning(null), null);
});

Deno.test("mute button: works while idle (the node is muted, not a track)", () => {
  eq(muteButton({ state: "idle", now: null, queue: [], output: "running", muted: false }).disabled, false);
});

Deno.test("mute button: an old node (no mute) or an offline browser disables it", () => {
  eq(muteButton({ state: "playing", now: "x", queue: [], output: "running", muted: null }).disabled, true);
  eq(muteButton({ state: "playing", now: "x", queue: [], output: "running" }).disabled, true);
  eq(muteButton(null).disabled, true);
  eq(muteButton({ state: "playing", now: "x", queue: [], output: "running", muted: true, offline: true }).disabled, true);
});

Deno.test("bandcamp: a connected, signed in, running source", () => {
  const s = bandcampSummary({ connected: true, authenticated: true, downloads_active: 2, downloads_queued: 1, downloads_completed: 5, downloads_failed: 0, paused: false });
  eq(s.auth, "Signed in");
  eq(s.counts, "2 active · 1 queued · 5 completed · 0 failed");
  eq(s.paused, false);
  eq(s.pauseLabel, "Pause downloads");
});

Deno.test("bandcamp: paused offers resume; not signed in says so", () => {
  const s = bandcampSummary({ connected: true, authenticated: false, paused: true });
  eq(s.auth, "Not signed in");
  eq(s.paused, true);
  eq(s.pauseLabel, "Resume downloads");
  eq(s.counts, "0 active · 0 queued · 0 completed · 0 failed");
});

Deno.test("bandcamp: a source that is not connected has no counts", () => {
  for (const s of [null, { connected: false }]) {
    const r = bandcampSummary(s);
    eq(r.auth, "Bandcamp is not running");
    eq(r.counts, "");
    eq(r.connected, false);
  }
});

Deno.test("bandcamp: invalid cookies are reported, connected or not", () => {
  eq(bandcampSummary({ connected: true, authenticated: false, cookies_valid: false }).cookies, "Cookie file expired or invalid");
  eq(bandcampSummary({ connected: false, cookies_valid: false }).cookies, "Cookie file expired or invalid");
  eq(bandcampSummary({ connected: true, authenticated: true, cookies_valid: true }).cookies, "");
  eq(bandcampSummary({ connected: true, authenticated: true }).cookies, "");
  // Unknown (the console could not reach the source) is not "expired".
  eq(bandcampSummary({ connected: false, cookies_valid: null }).cookies, "");
  eq(bandcampSummary(null).cookies, "");
});

Deno.test("bandcamp line: the status's own words when the status came", () => {
  eq(bandcampLine({ connected: true, authenticated: true }, null), "Signed in");
  eq(bandcampLine({ connected: true, authenticated: false }, null), "Not signed in");
  eq(bandcampLine({ connected: false }, null), "Bandcamp is not running");
});

Deno.test("bandcamp line: an unavailable source is not running, nor one the console gave up waiting for", () => {
  eq(bandcampLine(null, { status: 503, body: null, message: "HTTP 503" }), "Bandcamp is not running");
  eq(bandcampLine(null, { status: 504, body: null, message: "HTTP 504" }), "Bandcamp is not running");
});

Deno.test("bandcamp line: any other failure says why, as every view does", () => {
  eq(bandcampLine(null, { status: 0, body: { error: "offline" }, message: "offline" }), "The node did not answer. Try again in a moment.");
  eq(bandcampLine(null, { status: 502, body: null, message: "HTTP 502" }), "The node hit a problem.");
  eq(bandcampLine(null, { status: 404, body: null, message: "HTTP 404" }), "That is no longer there.");
});

Deno.test("meta line: album, BPM, key and duration joined", () => {
  eq(metaLine({ album: "Alb", bpm: 127.6 }, "8A", "4:05"), "Alb · 128 BPM · 8A · 4:05");
});

Deno.test("meta line: missing fields leave no gaps or separators", () => {
  eq(metaLine({ album: null, bpm: null }, "", "1:00"), "1:00");
  eq(metaLine({ album: "Alb", bpm: 0 }, "", ""), "Alb · 0 BPM");
  eq(metaLine({}, "", ""), "");
  eq(metaLine(null, "", "1:00"), "");
});

Deno.test("upload path: the file's name, or its folder path, below the inbox route, each part encoded", () => {
  eq(uploadPath({ name: "a b.flac" }), "/api/inbox/files/a%20b.flac");
  eq(uploadPath({ name: "01.flac", webkitRelativePath: "" }), "/api/inbox/files/01.flac");
  eq(uploadPath({ name: "01 T#.flac", webkitRelativePath: "Friday/Disc 1/01 T#.flac" }), "/api/inbox/files/Friday/Disc%201/01%20T%23.flac");
});

Deno.test("upload row: an audio file is added to the inbox", () => {
  eq(JSON.stringify(uploadRow("a.flac", { body: { path: "a.flac" } })), JSON.stringify({ name: "a.flac", ok: true, text: "Added to the inbox" }));
});

Deno.test("upload row: a ZIP says how many files it added", () => {
  eq(uploadRow("A.zip", { body: { path: "A", files: ["A/1.flac", "A/2.flac"] } }).text, "Added 2 files to the inbox");
});

Deno.test("upload name: the folder path of a dropped file, else its name", () => {
  eq(uploadName({ name: "a.flac" }), "a.flac");
  eq(uploadName({ name: "a.flac", webkitRelativePath: "" }), "a.flac");
  eq(uploadName({ name: "a.flac", webkitRelativePath: "F/a.flac" }), "F/a.flac");
});

Deno.test("too large: said in the node's words before sending, only when the node said its limit", () => {
  eq(tooLarge({ size: 5 }, 4), "a file may have at most 4 bytes, this one has 5");
  eq(tooLarge({ size: 4 }, 4), null);
  eq(tooLarge({ size: 5 }, undefined), null);
  eq(tooLarge({ size: 5 }, null), null);
});

Deno.test("upload row: a refusal carries the node's reason, not a transport error", () => {
  const row = uploadRow("b.txt", { error: { status: 415, body: { error: "the name is not that of an audio file the library takes" } } });
  eq(JSON.stringify(row), JSON.stringify({ name: "b.txt", ok: false, text: "the name is not that of an audio file the library takes" }));
  eq(uploadRow("big.flac", { error: { status: 413, body: { error: "a file may have at most 4294967296 bytes" } } }).text, "a file may have at most 4294967296 bytes");
  eq(uploadRow("a.flac", { error: { status: 0, body: { error: "offline" } } }).text, "The node did not answer. Try again in a moment.");
});

Deno.test("ingest summary: counts ingested and failed, plural-aware", () => {
  eq(ingestSummary([{ success: true }, { success: true }, { success: false }]), "Ingested 2 files, 1 failed");
  eq(ingestSummary([{ success: true }]), "Ingested 1 file");
  eq(ingestSummary([]), "Nothing to ingest");
  eq(ingestSummary(null), "Nothing to ingest");
});

Deno.test("ingest summary: files still being ingested are counted apart from the ingested and the failed", () => {
  const ok = { success: true, pending: false };
  const converting = { success: true, pending: true };
  eq(ingestSummary([ok, ok, converting, converting, converting, { success: false }]), "Ingested 2 files, ingesting 3, 1 failed");
  eq(ingestSummary([converting]), "Ingested 0 files, ingesting 1");
  eq(ingestSummary([ok, ok]), "Ingested 2 files");
});

Deno.test("inbox: the files are the answer's list, and anything else is none", () => {
  eq(inboxFiles({ files: [{ path: "a.flac" }], done: [] }).length, 1);
  eq(inboxFiles(null).length, 0);
  eq(inboxFiles({}).length, 0);
});

Deno.test("inbox: the page polls only while a file is queued, converting or retrying", () => {
  const files = (...states) => ({ files: states.map((state) => ({ path: "a", state })), done: [] });
  for (const s of ["queued", "converting", "retrying"]) eq(isConverting(files("idle", s)), true);
  eq(isConverting(files("idle", "failed")), false);
  eq(isConverting(files()), false);
  eq(isConverting(null), false);
});

Deno.test("inbox: a row says where the conversion of its file is, and nothing for a file the converter does not hold", () => {
  eq(fileNote({ state: "queued" }), "Waiting to be ingested");
  eq(fileNote({ state: "converting" }), "Ingesting…");
  eq(fileNote({ state: "retrying", attempt: 2, error: "no flac" }), "Retrying after attempt 2: no flac");
  eq(fileNote({ state: "failed", error: "gave up" }), "Failed: gave up");
  eq(fileNote({ state: "idle" }), "");
});

Deno.test("inbox: a file can be ingested or removed unless the converter holds it", () => {
  for (const s of ["idle", "failed"]) eq(canActOn({ path: "a", state: s }), true);
  for (const s of ["queued", "converting", "retrying", "unknown"]) eq(canActOn({ path: "a", state: s }), false);
});

Deno.test("inbox: ingesting one file says whether it is stored or converting", () => {
  eq(ingestedOne({ path: "a.flac", success: true, pending: false }), "Ingested a.flac");
  eq(ingestedOne({ path: "a.flac", success: true, pending: false, message: "File ingested successfully" }), "Ingested a.flac");
  eq(ingestedOne({ path: "a.flac", success: true, pending: false, message: "File ingested with warnings: tags unreadable" }), "File ingested with warnings: tags unreadable");
  eq(ingestedOne({ path: "a.aiff", success: true, pending: true }), "Ingesting a.aiff");
  eq(ingestedOne({ path: "a.flac", success: true, pending: true }), "Ingesting a.flac");
});

Deno.test("inbox: recent outcomes show their warnings, or that the file was added", () => {
  const rows = doneRows({ files: [], done: [{ path: "a.aiff", warnings: ["not converted to FLAC, stored as AIFF (r)", "tags unreadable"] }, { path: "b.aiff", warnings: [] }] });
  eq(JSON.stringify(rows), JSON.stringify([{ name: "a.aiff", text: "not converted to FLAC, stored as AIFF (r); tags unreadable" }, { name: "b.aiff", text: "Added to the library" }]));
  // The row of a file stored as an AIFF says so, as the server words it.
  const aiff = doneRows({ done: [{ path: "c.aiff", hash: "sha256:abc", warnings: ["not converted to FLAC, stored as AIFF (float or compressed)"] }] });
  eq(aiff[0].text, "not converted to FLAC, stored as AIFF (float or compressed)");
  // A file the library had already says so (and that its inbox copy went), not that it was added.
  eq(doneRows({ done: [{ path: "d.flac", hash: "sha256:abc", warnings: [], already_in_library: true }] })[0].text, "Already in the library, removed from the inbox");
  eq(doneRows(null).length, 0);
  eq(doneRows({ files: [] }).length, 0);
});

Deno.test("inbox: a file in a subfolder is shown and named by its relative path, whole", () => {
  const nested = "Artist/Album/01 Track & more.flac";
  eq(inboxFiles({ files: [{ path: nested, state: "idle" }] })[0].path, nested);
  eq(ingestedOne({ path: nested, success: true, pending: false }), "Ingested " + nested);
  eq(ingestedOne({ path: "A/b.aiff", success: true, pending: true }), "Ingesting A/b.aiff");
  eq(doneRows({ done: [{ path: "A/b.aiff", warnings: [] }] })[0].name, "A/b.aiff");
  // The request carries the path in a JSON body, where "/" needs no encoding.
  eq(JSON.parse(JSON.stringify({ path: nested })).path, nested);
});

Deno.test("speakers: anything but a list is no devices", () => {
  eq(speakerRows(null, null).length, 0);
});

Deno.test("appending inserts all hashes in one op at the end, with the duplicates rule", () => {
  const ops = appendOps({ entries: [{}, {}, {}] }, ["h1", "h2"], "Keep");
  eq(JSON.stringify(ops), '[{"op":"Insert","at":3,"hashes":["h1","h2"],"duplicates":"Keep"}]');
  eq(appendOps({ entries: [] }, ["h"], "Skip")[0].at, 0);
});

Deno.test("the inserted count adds the hashes of the Insert ops only", () => {
  const ops = [{ op: "Insert", at: 0, hashes: ["a", "b"] }, { op: "Remove", at: 1 }, { op: "Insert", at: 0, hashes: ["c"] }];
  eq(insertedCount(ops), 3);
  eq(insertedCount([{ op: "Move", from: 0, to: 1 }]), 0);
});

Deno.test("the mixed add toast says how many were added and how many were already there", () => {
  eq(addedAndSkipped(2, 1, "Friday"), "Added 2 · 1 already in Friday");
});

const bars = [100, 2100, 4100];

Deno.test("next bar is the first start after the bar the position is in", () => {
  eq(markTarget(bars, 0, 1), 100);
  eq(markTarget(bars, 100, 1), 2100);
  eq(markTarget(bars, 2000, 1), 2100);
});

Deno.test("a position up to ON_MARK_MS short of a bar start is on it, as a seek lands a sample short: forward goes on to the next one", () => {
  eq(markTarget(bars, 2100 - 1, 1), 4100);
  eq(markTarget(bars, 2100 - ON_MARK_MS, 1), 4100);
  eq(markTarget(bars, 2100 - ON_MARK_MS - 1, 1), 2100);
  eq(markTarget(bars, 2100 - 1, -1), 100);
  eq(markTarget(bars, 2100 - ON_MARK_MS - 1, -1), 0);
});

Deno.test("next bar after the last is nothing", () => {
  eq(markTarget(bars, 4100, 1), null);
  eq(markTarget(bars, 4100 - 1, 1), null);
  eq(markTarget([], 0, 1), null);
});

Deno.test("previous bar is the start before the bar the position is in, never a restart of that bar (Joakim, Ludwig 1688)", () => {
  eq(markTarget(bars, 2100, -1), 100);
  eq(markTarget(bars, 2100 + 1, -1), 100);
  eq(markTarget(bars, 3000, -1), 100);
  eq(markTarget(bars, 5000, -1), 2100);
});

Deno.test("previous bar with none before is the track start", () => {
  eq(markTarget(bars, 150, -1), 0);
  eq(markTarget(bars, 50, -1), 0);
  eq(markTarget([], 900, -1), 0);
  eq(markTarget(bars, 0, -1), 0); // at the start already: it stays there
  eq(markTarget([0, 2000], 1000, -1), 0); // in a first bar at 0: back is the start
});

const phrases = [100, 32100, 64100];

Deno.test("phrase steps move between phrase starts the same way: back from mid-phrase goes to the phrase start before it", () => {
  eq(markTarget(phrases, 5000, 1), 32100);
  eq(markTarget(phrases, 64100, 1), null);
  eq(markTarget(phrases, 40000, -1), 100);
  eq(markTarget(phrases, 32100 + 100, -1), 100);
  eq(markTarget(phrases, 64100 - 1, -1), 32100);
  eq(markTarget(phrases, 50, -1), 0);
  eq(markTarget([], 50, 1), null);
});

Deno.test("an edit that wrote has a previous and nothing skipped", () => {
  const out = editOutcome({ previous: "a\nb\n", skipped: [] });
  eq(out.wrote, true);
  eq(JSON.stringify(out.skipped), "[]");
});

Deno.test("an edit with no previous wrote nothing", () => {
  eq(editOutcome({ previous: null, skipped: [] }).wrote, false);
  eq(editOutcome({ skipped: [] }).wrote, false);
});

Deno.test("an empty previous still counts as written", () => {
  eq(editOutcome({ previous: "", skipped: [] }).wrote, true);
});

Deno.test("skipped duplicates come out as hashes", () => {
  const out = editOutcome({ previous: "x", skipped: [{ hash: "h1", at: 0 }, { hash: "h2", at: 1 }] });
  eq(out.wrote, true);
  eq(JSON.stringify(out.skipped), '["h1","h2"]');
});

// ---- Sorting: the console's collation semantics (ADR-040: the spec for the order shared with the CLI) ----

/** A catalogue track: every ApiTrack key null except `hash` and the given fields. */
const tr = (hash, fields = {}) => ({ ...placeholderTrack(hash), ...fields });
/** The cover fields of a track with a legacy cover, as the server builds them. */
const legacyCover = (hash) => ({ cover_url: "/cover/" + hash });
/** The hashes of `tracks`, in order, comma-joined. */
const order = (tracks) => tracks.map((t) => t.hash).join(",");

Deno.test("sort: titles ascending and descending, case-insensitive", () => {
  const ts = [tr("h1", { title: "banana" }), tr("h2", { title: "Apple" }), tr("h3", { title: "cherry" })];
  eq(order(sortTracks(ts, "title", "asc")), "h2,h1,h3");
  eq(order(sortTracks(ts, "title", "desc")), "h3,h1,h2");
});

Deno.test("sort: a track missing the value sorts last in both directions", () => {
  const ts = [tr("h1", { artist: null }), tr("h2", { artist: "B" }), tr("h3", { artist: "A" })];
  eq(order(sortTracks(ts, "artist", "asc")), "h3,h2,h1");
  eq(order(sortTracks(ts, "artist", "desc")), "h2,h3,h1");
  const nums = [tr("h1", { bpm: null }), tr("h2", { bpm: 120 }), tr("h3", { bpm: 90 })];
  eq(order(sortTracks(nums, "bpm", "asc")), "h3,h2,h1");
  eq(order(sortTracks(nums, "bpm", "desc")), "h2,h3,h1");
  const added = [tr("h1"), tr("h2", { added: "2026-01-02T00:00:00Z" }), tr("h3", { added: "2025-12-31T00:00:00Z" })];
  eq(order(sortTracks(added, "added", "asc")), "h3,h2,h1");
  eq(order(sortTracks(added, "added", "desc")), "h2,h3,h1");
});

Deno.test("sort: numbers compare as numbers, not as text", () => {
  const ts = [tr("h1", { bpm: 100 }), tr("h2", { bpm: 99.5 }), tr("h3", { bpm: 9 })];
  eq(order(sortTracks(ts, "bpm", "asc")), "h3,h2,h1");
  const es = [tr("h1", { energy: 10 }), tr("h2", { energy: 2 }), tr("h3", { energy: 0 })];
  eq(order(sortTracks(es, "energy", "asc")), "h3,h2,h1");
  eq(order(sortTracks(es, "energy", "desc")), "h1,h2,h3");
  // Fractions: as text 120.5 would sort before 120.25 (digit run 5 < 25).
  eq(order(sortTracks([tr("h1", { bpm: 120.5 }), tr("h2", { bpm: 120.25 })], "bpm", "asc")), "h2,h1");
});

Deno.test("sort: equal values break the tie on hash, ascending whatever the direction", () => {
  const ts = [tr("sha256:c", { bpm: 120 }), tr("sha256:a", { bpm: 120 }), tr("sha256:b", { bpm: 120 })];
  eq(order(sortTracks(ts, "bpm", "asc")), "sha256:a,sha256:b,sha256:c");
  eq(order(sortTracks(ts, "bpm", "desc")), "sha256:a,sha256:b,sha256:c");
  // Two missing values tie too, and go by hash.
  const blanks = [tr("sha256:z", { title: "T" }), tr("sha256:y"), tr("sha256:x")];
  eq(order(sortTracks(blanks, "title", "desc")), "sha256:z,sha256:x,sha256:y");
});

Deno.test("sort: accents do not count, É sorts with E", () => {
  const ts = [tr("h1", { title: "Fog" }), tr("h2", { title: "Éclair" }), tr("h3", { title: "Dance" }), tr("h4", { title: "Ezra" })];
  eq(order(sortTracks(ts, "title", "asc")), "h3,h2,h4,h1");
  eq(order(sortTracks(ts, "title", "desc")), "h1,h4,h2,h3");
  // "Éclair" and "Eclair" are the same string to the sort: the hash decides, in both directions and either way round.
  eq(order(sortTracks([tr("a", { title: "Éclair" }), tr("b", { title: "Eclair" })], "title", "asc")), "a,b");
  eq(order(sortTracks([tr("a", { title: "Eclair" }), tr("b", { title: "Éclair" })], "title", "asc")), "a,b");
  eq(order(sortTracks([tr("b", { title: "Éclair" }), tr("a", { title: "eclair" })], "title", "desc")), "a,b");
});

Deno.test("sort: numbers inside text are in natural order, Track 2 before Track 10", () => {
  const ts = [tr("h1", { title: "Track 10" }), tr("h2", { title: "Track 2" }), tr("h3", { title: "Track 1" })];
  eq(order(sortTracks(ts, "title", "asc")), "h3,h2,h1");
  eq(order(sortTracks(ts, "title", "desc")), "h1,h2,h3");
  // Leading zeros do not count: "Track 02" and "Track 2" tie, and the hash decides.
  eq(order(sortTracks([tr("b", { title: "Track 02" }), tr("a", { title: "Track 2" })], "title", "asc")), "a,b");
});

Deno.test("sort: an unknown key sorts by added, and any direction but asc is descending", () => {
  const ts = [tr("h1", { added: "2026-01-01" }), tr("h2", { added: "2026-03-01" }), tr("h3", { added: "2026-02-01" })];
  eq(order(sortTracks(ts, "nonsense", "asc")), "h1,h3,h2");
  eq(order(sortTracks(ts, "added", undefined)), "h2,h3,h1");
  eq(trackComparator("added", "up")(ts[0], ts[1]) > 0, true);
});

Deno.test("sort: an empty string is a value, not a missing one (documents current behaviour)", () => {
  // NOTE: current behaviour, not necessarily intended. Only null/undefined count as missing, so ""
  // sorts first ascending but last descending, unlike null. ApiTrack sends null for absent facts.
  const ts = [tr("h1", { title: "A" }), tr("h2", { title: "" }), tr("h3", { title: null })];
  eq(order(sortTracks(ts, "title", "asc")), "h2,h1,h3");
  eq(order(sortTracks(ts, "title", "desc")), "h1,h2,h3");
});

Deno.test("sort: a sorted copy, the input untouched", () => {
  const ts = [tr("h2", { title: "B" }), tr("h1", { title: "A" })];
  const out = sortTracks(ts, "title", "asc");
  eq(order(out), "h1,h2");
  eq(order(ts), "h2,h1");
  eq(out === ts, false);
});

// ---- Album order and grouping (ADR-040: the behaviour spec when grouping moves to the server) ----

Deno.test("album order: disc, then track number, then title", () => {
  const ts = [tr("h1", { disc: 2, track_number: 1 }), tr("h2", { disc: 1, track_number: 3 }), tr("h3", { disc: 1, track_number: 1, title: "B" }), tr("h4", { disc: 1, track_number: 1, title: "a" })];
  eq(order(ts.slice().sort(albumOrder)), "h4,h3,h2,h1");
});

Deno.test("album order: no disc is disc 1, no track number comes before track 1", () => {
  const ts = [tr("h1", { disc: 2, track_number: 1 }), tr("h2", { disc: null, track_number: 2 }), tr("h3", { disc: 1, track_number: null }), tr("h4", { disc: 1, track_number: 1 })];
  eq(order(ts.slice().sort(albumOrder)), "h3,h4,h2,h1");
});

Deno.test("group albums: by name, sorted by name, tracks in album order", () => {
  const ts = [
    tr("h1", { album: "Zed", artist: "X", track_number: 2 }),
    tr("h2", { album: "alpha", artist: "Y", track_number: 2 }),
    tr("h3", { album: "Zed", artist: "X", track_number: 1 }),
    tr("h4", { album: "alpha", artist: "Y", track_number: 1 }),
  ];
  const albums = groupAlbums(ts);
  eq(albums.map((a) => a.name).join(","), "alpha,Zed");
  eq(order(albums[0].tracks), "h4,h2");
  eq(order(albums[1].tracks), "h3,h1");
});

Deno.test("group albums: tracks without an album are left out", () => {
  const albums = groupAlbums([tr("h1", { album: null }), tr("h2", { album: "" }), tr("h3", { album: "A" })]);
  eq(albums.length, 1);
  eq(order(albums[0].tracks), "h3");
  eq(groupAlbums([]).length, 0);
});

Deno.test("group albums: same-named albums by different artists merge; the artist is the first track's in album order", () => {
  const albums = groupAlbums([tr("h1", { album: "Hits", artist: "Second", track_number: 2 }), tr("h2", { album: "Hits", artist: "First", track_number: 1 })]);
  eq(albums.length, 1);
  eq(albums[0].artist, "First");
  eq(order(albums[0].tracks), "h2,h1");
});

Deno.test("group albums: the cover is that of the smallest content hash that has one (the server's rule), or null", () => {
  const albums = groupAlbums([
    tr("h3", { album: "A", track_number: 1, ...legacyCover("h3") }),
    tr("h2", { album: "A", track_number: 2 }),
    tr("h1", { album: "A", track_number: 3, ...legacyCover("h1") }),
    tr("h4", { album: "B" }),
  ]);
  eq(albums[0].cover, "/cover/h1");
  eq(albums[1].cover, null);
});

Deno.test("recent albums: the album with the newest track first", () => {
  const albums = recentAlbums([tr("h1", { album: "Old", added: "2026-01-01" }), tr("h2", { album: "New", added: "2026-03-01" }), tr("h3", { album: "Old", added: "2026-02-01" })]);
  eq(albums.map((a) => a.name).join(","), "New,Old");
});

Deno.test("card tracks: an album's in album order, an artist's, a playlist's lines with placeholders; none once gone", () => {
  const tracks = [tr("h1", { album: "A", artist: "X", track_number: 2 }), tr("h2", { album: "B", artist: "Y" }), tr("h3", { album: "A", artist: "X", track_number: 1 })];
  const library = { tracks, byHash: new Map(tracks.map((t) => [t.hash, t])), playlists: [{ name: "P", hashes: ["h2", "gone", "h2"] }] };
  eq(order(cardTracks({ kind: "album", name: "A" }, library)), "h3,h1");
  eq(order(cardTracks({ kind: "artist", name: "X" }, library)), "h1,h3");
  eq(order(cardTracks({ kind: "playlist", name: "P" }, library)), "h2,gone,h2");
  eq(cardTracks({ kind: "playlist", name: "P" }, library)[1].title, null);
  eq(order(playlistTracksIn(library.playlists[0], library.byHash)), "h2,gone,h2");
  for (const kind of ["album", "artist", "playlist"]) eq(cardTracks({ kind, name: "Nope" }, library).length, 0);
});

Deno.test("group albums: names group by exact string, though they sort accent- and case-insensitively", () => {
  // Spec point for the server move: "Café" and "Cafe" are two albums (grouping is exact),
  // and since the sort calls them equal they keep their first-seen order.
  const albums = groupAlbums([tr("h1", { album: "Café" }), tr("h2", { album: "Cafe" }), tr("h3", { album: "cafe" })]);
  eq(albums.map((a) => a.name).join(","), "Café,Cafe,cafe");
});

Deno.test("group artists: by name, sorted, tracks in input order, distinct albums sorted", () => {
  const ts = [
    tr("h1", { artist: "bob", album: "Zed" }),
    tr("h2", { artist: "Alice", album: "One" }),
    tr("h3", { artist: "bob", album: "Album 10" }),
    tr("h4", { artist: "bob", album: "Album 2" }),
    tr("h5", { artist: "bob", album: "Zed" }),
    tr("h6", { artist: "bob", album: null }),
  ];
  const artists = groupArtists(ts);
  eq(artists.map((a) => a.name).join(","), "Alice,bob");
  eq(order(artists[1].tracks), "h1,h3,h4,h5,h6");
  eq(artists[1].albums.join(","), "Album 2,Album 10,Zed");
  eq(artists[0].albums.join(","), "One");
});

Deno.test("group artists: tracks without an artist are left out", () => {
  const artists = groupArtists([tr("h1", { artist: null, album: "A" }), tr("h2", { artist: "", album: "B" })]);
  eq(artists.length, 0);
});

// ---- Playlist visibility under narrowing ----

const pl = (name, ...hashes) => ({ name, hashes, unavailable: 0 });
const lists = [pl("Friday", "a", "b"), pl("Chill", "c"), pl("Empty")];
const names = (ps) => ps.map((p) => p.name).join(",");

Deno.test("playlists: nothing narrowed shows them all", () => {
  const out = visiblePlaylists(lists, { narrowed: false, matched: new Set(), names: null, filterOnly: null });
  eq(names(out), "Friday,Chill,Empty");
});

Deno.test("playlists: a playlist holding a matched track shows", () => {
  eq(names(visiblePlaylists(lists, { narrowed: true, matched: new Set(["c"]), names: null, filterOnly: null })), "Chill");
});

Deno.test("playlists: a name match alone is enough without filters", () => {
  eq(names(visiblePlaylists(lists, { narrowed: true, matched: new Set(), names: new Set(["Empty"]), filterOnly: null })), "Empty");
});

Deno.test("playlists: with filters on, a name match also needs a track passing the filters", () => {
  const out = visiblePlaylists(lists, { narrowed: true, matched: new Set(), names: new Set(["Friday", "Chill"]), filterOnly: new Set(["b"]) });
  eq(names(out), "Friday");
});

Deno.test("playlists: narrowed with no matches shows none", () => {
  eq(visiblePlaylists(lists, { narrowed: true, matched: new Set(), names: new Set(), filterOnly: null }).length, 0);
  eq(visiblePlaylists(lists, { narrowed: true, matched: new Set(["zz"]), names: null, filterOnly: null }).length, 0);
});

Deno.test("playlists: filters only (no text, no names) show the playlists holding a matched track", () => {
  const out = visiblePlaylists(lists, { narrowed: true, matched: new Set(["a", "c"]), names: null, filterOnly: null });
  eq(names(out), "Friday,Chill");
});

// ---- Queue edits by index ----

const q = ["a", "b", "c", "d"];
/** Exact contents, so an undefined slot cannot hide the way it does in join(""). */
const seq = (a) => JSON.stringify(a);

Deno.test("remove at: drops the item at the index, a new array", () => {
  const out = removeAt(q, 1);
  eq(seq(out), seq([..."acd"]));
  eq(seq(q), seq([..."abcd"]));
  eq(seq(removeAt(q, 0)), seq([..."bcd"]));
  eq(seq(removeAt(q, 3)), seq([..."abc"]));
});

Deno.test("remove at: an index out of range is an unchanged copy", () => {
  for (const i of [-1, 4, 99]) {
    const out = removeAt(q, i);
    eq(seq(out), seq([..."abcd"]));
    eq(out === q, false);
  }
});

Deno.test("move to next: the item goes to the front, the rest keep their order", () => {
  eq(seq(moveToNext(q, 2)), seq([..."cabd"]));
  eq(seq(moveToNext(q, 3)), seq([..."dabc"]));
  eq(seq(q), seq([..."abcd"]));
});

Deno.test("move to next: the front item, a negative or too large index is an unchanged copy", () => {
  for (const i of [0, -1, 4]) {
    const out = moveToNext(q, i);
    eq(seq(out), seq([..."abcd"]));
    eq(out === q, false);
  }
});

Deno.test("reorder: forward uses splice semantics, the item lands at `to` in the result", () => {
  eq(seq(reorder(q, 0, 2)), seq([..."bcad"]));
  eq(seq(reorder(q, 0, 3)), seq([..."bcda"]));
  eq(seq(reorder(q, 1, 2)), seq([..."acbd"]));
});

Deno.test("reorder: backward moves the item up", () => {
  eq(seq(reorder(q, 3, 0)), seq([..."dabc"]));
  eq(seq(reorder(q, 2, 1)), seq([..."acbd"]));
});

Deno.test("reorder: the input is never mutated", () => {
  const input = q.slice();
  const out = reorder(input, 0, 3);
  eq(seq(input), seq([..."abcd"]));
  eq(out === input, false);
});

Deno.test("reorder: equal indices are an unchanged copy", () => {
  const out = reorder(q, 2, 2);
  eq(seq(out), seq([..."abcd"]));
  eq(out === q, false);
});

Deno.test("reorder: out-of-range from or to is an unchanged copy", () => {
  for (const [from, to] of [[-1, 0], [4, 0], [0, -1], [0, 4]]) eq(seq(reorder(q, from, to)), seq([..."abcd"]));
  eq(reorder([], 0, 0).length, 0);
});

Deno.test("reorder: a single-item queue cannot move", () => {
  eq(seq(reorder(["a"], 0, 1)), seq([..."a"]));
});

// ---- Filters and narrowing ----

const noFilters = () => ({ bc: "", bt: "5", bu: "bpm", emin: "", emax: "", key: "", steps: "", shape: "", jump: "", added: "any", mark: "" });

Deno.test("range on: either end set turns the range on", () => {
  const [energy] = RANGES;
  eq(RANGES.length, 1);
  eq(rangeOn(noFilters(), energy), false);
  eq(rangeOn({ ...noFilters(), emin: "3" }, energy), true);
  eq(rangeOn({ ...noFilters(), emax: "5" }, energy), true);
});

Deno.test("bpmParam: centre and tolerance in BPM or percent; none without a centre", () => {
  eq(bpmParam(noFilters()), null);
  eq(bpmParam({ ...noFilters(), bt: "6" }), null);
  eq(bpmParam({ ...noFilters(), bc: "120", bt: "6" }), "120+-6");
  eq(bpmParam({ ...noFilters(), bc: "128", bt: "2", bu: "%" }), "128+-2%");
  eq(bpmParam({ ...noFilters(), bc: "128", bt: "" }), "128");
});

Deno.test("bpmChip: reads '122 ±4 BPM' or '128 ±2%'", () => {
  eq(bpmChip(noFilters()), null);
  eq(bpmChip({ ...noFilters(), bc: "122", bt: "4" }), "122 ±4 BPM");
  eq(bpmChip({ ...noFilters(), bc: "128", bt: "2", bu: "%" }), "128 ±2%");
});

Deno.test("bpm presets: centre and tolerance keep the old names", () => {
  eq(JSON.stringify(BPM_PRESETS.map((p) => p.name)), '["Slow","House","Techno","Fast"]');
  eq(JSON.stringify(BPM_PRESETS.map((p) => bpmParam({ ...noFilters(), bc: p.bc, bt: p.bt }))), '["80+-20","122+-4","133+-7","160+-20"]');
});

Deno.test("migrateBpmRange: a closed range becomes its midpoint and half width exactly", () => {
  eq(JSON.stringify(migrateBpmRange({ bmin: "118", bmax: "126", key: "x" })), '{"key":"x","bc":"122","bt":"4","bu":"bpm"}');
  eq(JSON.stringify(migrateBpmRange({ bmin: "60", bmax: "101" })), '{"bc":"80.5","bt":"20.5","bu":"bpm"}');
});

Deno.test("migrateBpmRange: an exact value becomes the centre with tolerance 0", () => {
  const f = migrateBpmRange({ bmin: "128", bmax: "128" });
  eq(JSON.stringify(f), '{"bc":"128","bt":"0","bu":"bpm"}');
  eq(bpmParam({ ...noFilters(), ...f }), "128");
});

Deno.test("migrateBpmRange: an open-ended range is kept raw and still sent", () => {
  const a = migrateBpmRange({ bmin: "120", bmax: "", emin: "3" });
  eq(JSON.stringify(a), '{"emin":"3","braw":"120..999"}');
  eq(bpmParam({ ...noFilters(), ...a }), "120..999");
  eq(bpmChip({ ...noFilters(), ...a }), "120..999 BPM");
  eq(filterGroups({ ...noFilters(), ...a }), 2);
  const b = migrateBpmRange({ bmin: "", bmax: "130" });
  eq(JSON.stringify(b), '{"braw":"0..130"}');
  eq(bpmParam({ ...noFilters(), ...b }), "0..130");
});

Deno.test("migrateBpmRange: no tempo set leaves nothing behind", () => {
  eq(JSON.stringify(migrateBpmRange({ bmin: "", bmax: "", emin: "3" })), '{"emin":"3"}');
});

Deno.test("migrateBpmRange: filters already on centre and tolerance are left alone", () => {
  eq(JSON.stringify(migrateBpmRange({ bc: "120", bt: "3", bu: "%" })), '{"bc":"120","bt":"3","bu":"%"}');
});

Deno.test("bpmParam: every golden string is what the server is tested to parse", () => {
  for (const { filter, param } of golden) eq(bpmParam({ ...noFilters(), ...filter }), param);
});

Deno.test("filter groups: none on is zero", () => {
  eq(filterGroups(noFilters()), 0);
});

Deno.test("filter groups: tempo, energy, key, added and mark each count once", () => {
  eq(filterGroups({ ...noFilters(), bc: "120", bt: "6" }), 1);
  eq(filterGroups({ ...noFilters(), emin: "3" }), 1);
  eq(filterGroups({ ...noFilters(), key: "8A" }), 1);
  eq(filterGroups({ ...noFilters(), added: "week" }), 1);
  eq(filterGroups({ ...noFilters(), mark: "liked" }), 1);
  eq(filterGroups({ ...noFilters(), unanalysed: true }), 1);
  eq(filterGroups({ ...noFilters(), unanalysed: false }), 0);
  eq(filterGroups({ ...noFilters(), mark: "liked", unanalysed: true }), 2);
  eq(filterGroups({ ...noFilters(), bc: "1", emin: "1", emax: "2", key: "8A", added: "week", mark: "liked" }), 5);
});

Deno.test("filter groups: the key's step/shape/jump refinements do not count on their own", () => {
  eq(filterGroups({ ...noFilters(), steps: "1", shape: "x", jump: "y" }), 0);
});

Deno.test("narrowed: by text that is not blank, or by any filter group", () => {
  eq(isNarrowedBy("", noFilters()), false);
  eq(isNarrowedBy("   ", noFilters()), false);
  eq(isNarrowedBy(null, noFilters()), false);
  eq(isNarrowedBy(" x ", noFilters()), true);
  eq(isNarrowedBy("", { ...noFilters(), mark: "liked" }), true);
});

// ---- Playlist rows, covers, output ----

Deno.test("playlist rows: one per line in file order, duplicates kept, `at` is the 0-based line", () => {
  const cat = { h1: tr("h1", { title: "One" }) };
  const rows = playlistRows([{ status: "Track", hash: "h1" }, { status: "Unresolved", token: "abc", reason: "NotFound" }, { status: "Track", hash: "h1" }], (h) => cat[h]);
  eq(rows.map((r) => r.kind + ":" + r.at).join(","), "track:0,unresolved:1,track:2");
  eq(rows[0].title, "One");
  eq(rows[2].hash, "h1");
  eq(rows[1].token, "abc");
  eq(rows[1].reason, "NotFound");
});

Deno.test("playlist rows: a purged track's line says purged, other reasons stay as the node said them", () => {
  const hash = "sha256:" + "ab".repeat(32);
  const rows = playlistRows([{ status: "Unresolved", token: "t1", reason: "track " + hash + " was purged", reason_kind: "purged" }, { status: "Unresolved", token: "t2", reason: "unknown track 0badc0de", reason_kind: "unknown" }], () => null);
  eq(rows[0].reason, "Purged: add the file again to bring it back");
  eq(rows[1].reason, "unknown track 0badc0de");
  eq(unavailableReason(undefined), "");
});

Deno.test("playlist rows: a hash the catalogue lacks becomes a placeholder track", () => {
  const rows = playlistRows([{ status: "Track", hash: "hx" }], () => undefined);
  eq(rows[0].kind, "track");
  eq(rows[0].hash, "hx");
  eq(rows[0].title, null);
  eq(rows[0].cover_url, null);
  eq(playlistRows([], () => null).length, 0);
});

Deno.test("album covers: one per distinct album, in track order, the first with a cover", () => {
  const ts = [tr("h1", { album: "A" }), tr("h2", { album: "A", ...legacyCover("h2") }), tr("h3", { album: "A", ...legacyCover("h3") }), tr("h4", { album: "B", ...legacyCover("h4") })];
  eq(albumCovers(ts).join(","), "/cover/h2,/cover/h4");
});

Deno.test("album covers: tracks without an album each count as their own", () => {
  const ts = [tr("h1", legacyCover("h1")), tr("h2", legacyCover("h2")), tr("h3", { album: "", ...legacyCover("h3") })];
  eq(albumCovers(ts).join(","), "/cover/h1,/cover/h2,/cover/h3");
});

Deno.test("album covers: albums that share one image show it once", () => {
  const same = { cover_url: "/covers/" + "ef".repeat(32) };
  const ts = [tr("h1", { album: "A", ...same }), tr("h2", { album: "B", ...same }), tr("h3", { album: "C", ...legacyCover("h3") })];
  eq(albumCovers(ts).join(","), same.cover_url + ",/cover/h3");
});

Deno.test("album covers: at most `max`, four by default", () => {
  const ts = ["a", "b", "c", "d", "e"].map((x) => tr("h" + x, { album: x, ...legacyCover("h" + x) }));
  eq(albumCovers(ts).join(","), "/cover/ha,/cover/hb,/cover/hc,/cover/hd");
  eq(albumCovers(ts, 2).join(","), "/cover/ha,/cover/hb");
  eq(albumCovers([]).length, 0);
});

Deno.test("output down: only when something is loaded and the output is stalled or absent", () => {
  for (const state of ["playing", "paused"]) {
    eq(outputDown({ state, output: "stalled" }), true);
    eq(outputDown({ state, output: "absent" }), true);
    eq(outputDown({ state, output: "running" }), false);
    eq(outputDown({ state, output: "starting" }), false);
    eq(outputDown({ state, output: null }), false);
  }
});

Deno.test("output down: idle or no player shows nothing, even with no output", () => {
  eq(outputDown({ state: "idle", output: "absent" }), false);
  eq(outputDown({ state: "idle", output: "stalled" }), false);
  eq(outputDown(null), false);
});

// ---- Small helpers ----

Deno.test("idle: no player or the idle state; paused is busy", () => {
  eq(isIdle(null), true);
  eq(isIdle(undefined), true);
  eq(isIdle({ state: "idle" }), true);
  eq(isIdle({ state: "paused" }), false);
  eq(isIdle({ state: "playing" }), false);
});

Deno.test("track title: the title, or Unknown track for a missing track or title", () => {
  eq(trackTitle({ title: "Song" }), "Song");
  eq(trackTitle({ title: null }), "Unknown track");
  eq(trackTitle({ title: "" }), "Unknown track");
  eq(trackTitle(null), "Unknown track");
});

Deno.test("mark label: the first letter upper-cased", () => {
  eq(markLabel("liked"), "Liked");
  eq(markLabel("banger"), "Banger");
  eq(markLabel("Already"), "Already");
  eq(markLabel(""), "");
});

Deno.test("fnv: 32-bit FNV-1a reference values, unsigned", () => {
  eq(fnv(""), 0x811c9dc5);
  eq(fnv("a"), 0xe40c292c);
  eq(fnv("foobar"), 0xbf9cf968);
  eq(fnv("x") >= 0, true);
});

Deno.test("initials: two leading letters upper-cased, punctuation ignored, ? when empty", () => {
  eq(initials("daft punk"), "DP");
  eq(initials("Aphex"), "A");
  eq(initials("The Chemical Brothers"), "TC");
  eq(initials("  !!!  "), "?");
  eq(initials(""), "?");
  eq(initials("Sigur Rós"), "SR");
  eq(initials("2 Unlimited"), "2U");
});

Deno.test("placeholder track: every ApiTrack key present, null but the hash, no cover, no marks", () => {
  const t = placeholderTrack("sha256:x");
  eq(Object.keys(t).join(","), "hash,title,artist,album,track_number,disc,bpm,key,energy,duration_secs,added,cover_url,spectrum_url,marks");
  eq(t.hash, "sha256:x");
  eq(t.cover_url, null);
  eq(t.marks.length, 0);
  eq(Object.entries(t).filter(([k, v]) => !["hash", "marks"].includes(k) && v !== null).length, 0);
});

Deno.test("cover of: the first track with a cover, or null", () => {
  eq(coverOf([tr("h1"), tr("h2", legacyCover("h2")), tr("h3", legacyCover("h3"))]), "/cover/h2");
  eq(coverOf([tr("h1")]), null);
  eq(coverOf([]), null);
});

Deno.test("art key: changes with the cover or the name, so the sleeve is painted again; empty without a track", () => {
  const t = tr("h1", { title: "T", album: "A" });
  eq(artKey(t), artKey({ ...t }));
  eq(artKey(t) === artKey({ ...t, cover_url: "/covers/x" }), false);
  eq(artKey(t) === artKey({ ...t, album: "B" }), false);
  eq(artKey(t) === artKey({ ...t, title: "U" }), false);
  eq(artKey(null), "");
});

Deno.test("cover url of: what the server built, or null", () => {
  const url = "/covers/" + "ab".repeat(32);
  eq(coverUrlOf(tr("sha256:t1", { cover_url: url })), url);
  eq(coverUrlOf(tr("sha256:t1", legacyCover("sha256%3At1"))), "/cover/sha256%3At1");
  eq(coverUrlOf(tr("sha256:t1")), null);
});

Deno.test("album covers: a hash cover and a legacy cover each keep their own url", () => {
  const url = "/covers/" + "cd".repeat(32);
  const ts = [tr("h1", { album: "A", cover_url: url }), tr("h2", { album: "B", ...legacyCover("h2") })];
  eq(albumCovers(ts).join(","), url + ",/cover/h2");
});
