// @ts-check
// Pure logic: no DOM, no fetch, no globals. Safe to unit-test under any JS runtime.
//
// The JSON shapes it reads (tracks: src/api/library.rs, pinned by a Rust test) are typed in types/api.d.ts.
//
// Anything that decides what is heard (idle guard, filter semantics, queue CAS) is enforced in
// Rust (text search included: the browser never matches text); this file only sorts, pages and groups.

import { bpmText, plural } from "./format.js";
import { classify, nodeWords, reason } from "./errors.js";
import { insertOps } from "./cursorLogic.js";
import { noModifiers, typedKey } from "./keys.js";
import { isHotLoop } from "./waveformDraw.js";

/** @typedef {import("../../types/api.d.ts").ApiTrack} Track */
/** @typedef {import("../../types/api.d.ts").StorePlayer} Player */
/** @typedef {import("../../types/api.d.ts").InboxFileView} InboxFile */
/** @typedef {import("../../types/api.d.ts").InboxView} InboxView */
/** @typedef {import("../../types/api.d.ts").ApiPlaylist} Playlist */
/** @typedef {import("../../types/api.d.ts").ApiPlaylistEntry} PlaylistEntry */
/** @typedef {import("../../types/api.d.ts").BandcampStatus} BandcampStatus */
/** @typedef {import("../../types/api.d.ts").AudioOutput} AudioOutput */
/** @typedef {import("../../types/api.d.ts").AudioOutputConfig} AudioOutputConfig */
/** @typedef {import("../../types/api.d.ts").IngestResult} IngestResult */
/** @typedef {import("../../types/api.d.ts").ApiPackage} ApiPackage */
/** @typedef {import("../../types/api.d.ts").AvailablePlugin} AvailablePlugin */
/** @typedef {import("../../types/api.d.ts").Job} Job */
/** @typedef {import("../../types/api.d.ts").LastUpdate} LastUpdate */
/** @typedef {Record<string, any>} Filters */

const collator = new Intl.Collator(undefined, { sensitivity: "base", numeric: true });

/**
 * The one string ordering used everywhere: case/accent-insensitive, numbers in natural order.
 * @param {unknown} a
 * @param {unknown} b
 */
export function collate(a, b) {
  return collator.compare(String(a ?? ""), String(b ?? ""));
}

/**
 * 32-bit FNV-1a of a string, as an unsigned integer.
 * @param {string} str
 */
export function fnv(str) {
  let x = 0x811c9dc5;
  for (let i = 0; i < str.length; i++) {
    x ^= str.charCodeAt(i);
    x = Math.imul(x, 0x01000193) >>> 0;
  }
  return x >>> 0;
}

/**
 * Two leading initials of a name, upper-cased ("?" when empty).
 * @param {unknown} name
 */
export function initials(name) {
  const w = String(name).replace(/[^\p{L}\p{N} ]/gu, "").trim().split(/\s+/);
  return (((w[0] || "?")[0]) + (w[1] ? w[1][0] : "")).toUpperCase();
}

/**
 * The one display title for a track (or a missing one).
 * @param {{ title?: string | null } | null | undefined} t
 */
export function trackTitle(t) {
  return (t && t.title) || "Unknown track";
}

/**
 * The one string key of what is audible, made where the node's `now` and a PositionUpdate's `hash`
 * enter the store: a track is its hash, as before; a recording (`{ recording: uuid }`, ADR-065 §4)
 * is "recording:<uuid>", as playback names it. So every `===` on `store.player.now` keeps
 * working, and a recording never equals a track. Null (nothing audible) stays null.
 * @param {import("../../types/api.d.ts").PlayRef | null | undefined} ref
 * @returns {string | null}
 */
export function itemKey(ref) {
  if (ref == null) return null;
  return isRecordingRef(ref) ? "recording:" + ref.recording : ref;
}

/**
 * Whether `ref` (the node's raw `now`, store.player.ref) names a recording: the one place that knows a
 * PlayRef's shape (a track is a bare hash string, a recording `{ recording: uuid }`).
 * @param {import("../../types/api.d.ts").PlayRef | null | undefined} ref
 * @returns {ref is { recording: string }}
 */
export function isRecordingRef(ref) {
  return ref != null && typeof ref === "object" && typeof ref.recording === "string";
}

/**
 * True when the audible track is a preview and it is `hash` (every row of that track, whoever started it).
 * @param {string} hash
 * @param {{ now?: string | null, preview?: unknown } | null | undefined} player
 */
export function isPreviewOf(hash, player) {
  return !!player && !!player.preview && player.now === hash;
}

/**
 * True when nothing is loaded. The server's `state` is the only source of truth: paused is busy.
 * @param {Player | null | undefined} player
 */
export function isIdle(player) {
  return !player || player.state === "idle";
}

/**
 * The quiet line under the full player's title: album, BPM, key and duration, whichever the track has.
 * `keyLabel` is the key in the chosen notation and `durationText` the formatted length ("" for none).
 * @param {Track | null | undefined} track
 * @param {string} keyLabel
 * @param {string} durationText
 */
export function metaLine(track, keyLabel, durationText) {
  if (!track) return "";
  return [track.album, bpmText(track, " BPM"), keyLabel, durationText].filter(Boolean).join(" · ");
}

/**
 * Rows for the speakers page from GET /player/audio-outputs ([{ name, description|null, ... }]) and
 * GET /player/audio-output ({ device_name|null, ... }): [{ name, label, current }].
 * @param {AudioOutput[] | null | undefined} outputs
 * @param {AudioOutputConfig | null | undefined} config
 */
export function speakerRows(outputs, config) {
  const cur = (config && config.device_name) || null;
  return (Array.isArray(outputs) ? outputs : []).map((s) => ({ name: s.name, label: s.description || s.name, current: cur !== null && s.name === cur }));
}

/** Past this far into what is audible, Previous goes back to its start (Joakim, Ludwig 1554). */
export const PREVIOUS_RESTARTS_AFTER_MS = 3000;

/**
 * What Previous does `posMs` into the audible track or recording: "restart" (seek to 0:00) once more
 * than PREVIOUS_RESTARTS_AFTER_MS in, else "previous" (the track before it).
 * @param {number} posMs
 * @returns {"restart" | "previous"}
 */
export function previousAction(posMs) {
  return posMs > PREVIOUS_RESTARTS_AFTER_MS ? "restart" : "previous";
}

/**
 * The player bar's speaker button, which mutes and unmutes the node (ADR-064): the node keeps
 * playing on its speaker, with its clock and plays unchanged, and renders silence.
 * { icon, label, title, pressed, disabled }. The accessible name is always "Mute"; pressed says
 * it is muted (so no "Unmute" pressed/unpressed double negative). The tooltip says what a press
 * does. Disabled when the node cannot say (an old node: muted is null) or the browser is offline.
 * @param {Player | null | undefined} player
 */
export function muteButton(player) {
  const muted = player ? player.muted : null;
  if (muted == null) return { icon: "speaker", label: "Mute", title: "This node cannot mute", pressed: false, disabled: true };
  return {
    icon: muted ? "speaker-off" : "speaker",
    label: "Mute",
    title: muted ? "Unmute speaker" : "Mute speaker",
    pressed: muted,
    disabled: !!(player && player.offline),
  };
}

/** Where the speakers are chosen (Settings → Speakers). */
export const SPEAKERS_HREF = "#/settings/speakers";

/**
 * The player bar's warning when the output is down (see outputDown): its text and a link to
 * where a speaker is chosen. null when there is nothing to warn about, or the browser is offline
 * (that warning wins).
 * @param {Player | null | undefined} player
 */
export function outputWarning(player) {
  if (!player || player.offline || !outputDown(player)) return null;
  return { text: "No audio output · choose a speaker", href: SPEAKERS_HREF };
}

/**
 * The children worth rendering: everything but null, undefined and false (0 and "" stay).
 * @param {unknown[] | null | undefined} kids
 */
export const shown = (kids) => (kids || []).filter((c) => c != null && c !== false);

/**
 * What a file is called in the inbox: its folder path when the browser gave one (a dropped
 * folder), else its name.
 * @param {{ name: string, webkitRelativePath?: string }} file
 */
export const uploadName = (file) => file.webkitRelativePath || file.name;

/**
 * The route one file is PUT to, the one the CLI uses; each part of its name encoded.
 * @param {{ name: string, webkitRelativePath?: string }} file
 */
export const uploadPath = (file) => "/api/inbox/files/" + uploadName(file).split("/").map(encodeURIComponent).join("/");

/**
 * What the node would say of a file over what it takes (413), or null when it fits (or the node
 * has not said): said before a byte is sent, because a browser sees a refusal sent while it is
 * still sending as a reset connection.
 * @param {{ size: number }} file
 * @param {number | null | undefined} maxBytes
 */
export const tooLarge = (file, maxBytes) => (typeof maxBytes === "number" && file.size > maxBytes ? "a file may have at most " + maxBytes + " bytes, this one has " + file.size : null);

/**
 * The row for one uploaded file: { name, ok, text }. `outcome` is the node's answer (`body`: the
 * file, or a ZIP's folder and the `files` in it) or the failure it was refused with (`error`),
 * whose reason is the node's own words.
 * @param {string} name
 * @param {{ body?: import("../../types/api.d.ts").PutAnswer, error?: import("./errors.js").Failure }} outcome
 */
export function uploadRow(name, outcome) {
  if (outcome.error) return { name, ok: false, text: nodeWords(outcome.error) };
  const files = outcome.body && outcome.body.files;
  return { name, ok: true, text: files ? "Added " + plural(files.length, "file") + " to the inbox" : "Added to the inbox" };
}

/**
 * One line for POST /ingest-all's answer; a pending file is still being ingested.
 * @param {IngestResult[] | null | undefined} results
 */
export function ingestSummary(results) {
  const all = Array.isArray(results) ? results : [];
  if (!all.length) return "Nothing to ingest";
  const failed = all.filter((r) => !r.success).length;
  const converting = all.filter((r) => r.success && r.pending).length;
  return "Ingested " + plural(all.length - failed - converting, "file") + (converting ? ", ingesting " + converting : "") + (failed ? ", " + failed + " failed" : "");
}

/**
 * The files of GET /api/inbox.
 * @param {Partial<InboxView> | null | undefined} data
 */
export const inboxFiles = (data) => (data && Array.isArray(data.files) ? data.files : []);

/**
 * True while a file is queued, converting or retrying: the page polls only then.
 * @param {Partial<InboxView> | null | undefined} data
 */
export const isConverting = (data) => inboxFiles(data).some((f) => ["queued", "converting", "retrying"].includes(f.state));

/**
 * What an inbox row says of its file's conversion; "" for a file the converter does not hold.
 * @param {InboxFile} f
 */
export function fileNote(f) {
  /** @type {Record<string, string>} */
  const notes = { queued: "Waiting to be ingested", converting: "Ingesting…", retrying: "Retrying after attempt " + f.attempt + ": " + f.error, failed: "Failed: " + f.error };
  return notes[f.state] || "";
}

/**
 * Whether a row offers Ingest and Remove: not while the converter holds the file.
 * @param {{ state: string }} f
 */
export const canActOn = (f) => ["idle", "failed"].includes(f.state);

/**
 * One line for an ingested file: the library's words when it said more than success.
 * @param {IngestResult} r
 */
export const ingestedOne = (r) => (r.pending ? "Ingesting " + r.path : r.message && r.message !== "File ingested successfully" ? r.message : "Ingested " + r.path);

/**
 * Rows for the recently ingested files: [{ name, text }].
 * @param {Partial<InboxView> | null | undefined} data
 */
export function doneRows(data) {
  return (data && Array.isArray(data.done) ? data.done : []).map((d) => ({ name: d.path, text: d.already_in_library ? "Already in the library, removed from the inbox" : (d.warnings || []).join("; ") || "Added to the library" }));
}

/**
 * Whether an ACID event (`Facts*`) is about the owned library log, the one the catalogue is
 * folded from. The event names its log, and leaves the owned log out.
 * @param {{ log?: string } | null | undefined} ev
 */
export function ownedLogEvent(ev) {
  return !ev || ev.log === undefined || ev.log === "library";
}

/**
 * Texts for the Bandcamp page from GET /bandcamp/status ({ connected, authenticated, downloads_active,
 * downloads_queued, downloads_completed, downloads_failed, paused, ... }).
 * @param {BandcampStatus | null | undefined} s
 */
export function bandcampSummary(s) {
  const cookies = s && s.cookies_valid === false ? "Cookie file expired or invalid" : "";
  if (!s || !s.connected) return { connected: false, auth: "Bandcamp is not running", counts: "", cookies, paused: false, pauseLabel: "Pause downloads" };
  /** @param {number | null | undefined} v */
  const n = (v) => v || 0;
  return {
    connected: true,
    cookies,
    auth: s.authenticated ? "Signed in" : "Not signed in",
    counts: `${n(s.downloads_active)} active · ${n(s.downloads_queued)} queued · ${n(s.downloads_completed)} completed · ${n(s.downloads_failed)} failed`,
    paused: !!s.paused,
    pauseLabel: s.paused ? "Resume downloads" : "Pause downloads",
  };
}

/**
 * The line that says how Bandcamp is: the status's words, "not running" on a 503, else why the status failed.
 * @param {BandcampStatus | null | undefined} status
 * @param {Parameters<typeof classify>[0]} error
 */
export function bandcampLine(status, error) {
  if (!error) return bandcampSummary(status).auth;
  return classify(error) === "unavailable" ? bandcampSummary(null).auth : reason(error);
}

/**
 * Rows for the Updates page from GET /api/packages: [{ name, version, update, optional }].
 * @param {ApiPackage[] | null | undefined} list
 */
export const packageRows = (list) => (Array.isArray(list) ? list : []).map((p) => ({ name: p.name, version: p.version, update: p.update_version || null, optional: p.optional === true }));

/**
 * The badge an installed package row wears: "Optional" for a package tagged mdma-plugin (it is not
 * part of provisioning), none ("") for the rest.
 * @param {{ optional?: boolean }} row from packageRows
 */
export const packageBadge = (row) => (row.optional ? "Optional" : "");

/**
 * Whether the console package on the node is another version than the console the page is from (a
 * package version carries a revision, "0.55.0_1"; the console says "0.55.0"). Then the page is old
 * and needs a reload. False when the package is not in the list.
 * @param {{ name: string, version: string }[]} rows from packageRows
 * @param {string} running the console version the page came from
 */
export function consoleChanged(rows, running) {
  const row = rows.find((r) => r.name === "mdma-console");
  return !!row && String(row.version).split("_")[0] !== running;
}

/**
 * Rows for the optional plugins from GET /api/plugins: [{ name, note }], the note being the version and what it is.
 * @param {AvailablePlugin[] | null | undefined} list
 */
export const pluginRows = (list) => (Array.isArray(list) ? list : []).map((p) => ({ name: p.name, note: [p.version, p.description].filter(Boolean).join(" · ") }));

/**
 * The jobs the node runs: an update of everything, or the install of one plugin (from GET /api/update-status, `job`).
 * @type {Job}
 */
export const UPDATE_JOB = { kind: "update" };
/**
 * @param {string} name
 * @returns {Job}
 */
export const installJob = (name) => ({ kind: "install", package: name });
/**
 * @param {Job | null | undefined} job
 * @returns {job is { kind: "install", package: string }}
 */
const isInstall = (job) => !!job && job.kind === "install";

/**
 * What a job is called in a sentence: "update" or "install mdma-usb".
 * @param {Job | null | undefined} job
 */
export const jobName = (job) => (isInstall(job) ? "install " + job.package : "update");

/**
 * The status line while a job runs.
 * @param {Job | null | undefined} job
 */
export const jobBusy = (job) => (isInstall(job) ? "Installing " + job.package + "…" : "Updating…");

/**
 * The packages that must change for a job to count as done: the ones with an update waiting; an install has none.
 * @param {Job | null | undefined} job
 * @param {{ name: string, version: string, update: string | null }[]} rows
 */
export const pendingFor = (job, rows) => (isInstall(job) ? [] : rows.filter((r) => r.update));

/**
 * How a job stands (from GET /api/update-status): null while it goes on, "" when done, else why it failed.
 * An update is done when no pending package is left on its old version; an install, when the package is installed.
 * @param {{ name: string, version: string }[]} pending
 * @param {{ name: string, version: string }[]} rows
 * @param {LastUpdate | null | undefined} last
 */
export function updateProgress(pending, rows, last) {
  if (!last || last.state === "running") return null;
  if (last.state === "failed") return last.code == null ? "interrupted (reboot or crash)" : "xbps-install failed with exit code " + last.code;
  const job = last.job;
  if (isInstall(job)) return rows.some((r) => r.name === job.package) ? "" : "the install finished, but " + job.package + " is not installed";
  const left = pending.filter((p) => rows.some((r) => r.name === p.name && r.version === p.version));
  return left.length ? "the update finished, but " + left.map((p) => p.name).join(", ") + " did not change" : "";
}

/**
 * One line over the package rows: how many updates wait.
 * @param {{ update?: string | null }[]} rows
 */
export function updatesSummary(rows) {
  const n = rows.filter((r) => r.update).length;
  return n ? plural(n, "update") + " available" : "No updates found. Check for newer versions.";
}

/**
 * True when something is loaded but the audio output is not there or not pulling samples.
 * Idle shows nothing: "absent" is normal before the first load.
 * @param {Player | null | undefined} player
 */
export function outputDown(player) {
  return (
    !!player &&
    (player.state === "playing" || player.state === "paused") &&
    (player.output === "stalled" || player.output === "absent")
  );
}

/* ------------------------------------------------------------ the node's clock */

// Where the node is between its position updates (about one a second). One pure clock, kept by the
// progress bar (player.js) and by listen along (listenLogic.js), each its own instance.
//
// The clock holds the last known position `ms` of `hash` at monotonic time `at`, and runs (`running`)
// only while the node plays, is online (clockRuns) and the position advances. The clock follows the
// position, not the output's health: a node may play silently (output absent) and the clock still runs.
// An EQUAL position on the same track a tick's worth of time later (STALL_MS) means the audio is not
// flowing (`advancing` false), and EXTRAPOLATE_CAP_MS bounds the run between updates. A backward jump is
// a restart or a seek, not a stall.

/**
 * The most the clock runs ahead of the last server position, in ms. Bounds the drift while the node's
 * position stops coming, until the equal-position rule (STALL_MS between ticks) notices a stall.
 */
export const EXTRAPOLATE_CAP_MS = 1500;

/** Two equal positions this far apart (ms) mean the audio is not flowing (ticks come about every 1000). */
export const STALL_MS = 900;

/**
 * The node's clock may run: playing and online. The output's health does not matter (a silent node
 * still keeps time); stalls are caught by the equal-position rule.
 * @param {{ state: string, offline?: boolean }} player
 */
export function clockRuns(player) {
  return player.state === "playing" && !player.offline;
}

/**
 * @typedef {{
 *   hash: string | null,
 *   ms: number | null,
 *   at: number,
 *   running: boolean,
 *   last: { hash: string, ms: number, at: number } | null,
 *   advancing: boolean,
 * }} NodeClock
 */

/** No position known. @returns {NodeClock} */
export const nodeClock = () => ({ hash: null, ms: null, at: 0, running: false, last: null, advancing: true });

/**
 * The node's position at `now` (ms), at most EXTRAPOLATE_CAP_MS past the last base; null when unknown.
 * @param {NodeClock} c
 * @param {number} now
 */
export const clockMs = (c, now) => (c.ms === null ? null : c.ms + (c.running ? Math.max(0, Math.min(now - c.at, EXTRAPOLATE_CAP_MS)) : 0));

/**
 * Where the node should be at `now` if nothing jumped: like clockMs, but not capped.
 * @param {NodeClock} c
 * @param {number} now
 */
export const clockExpected = (c, now) => (c.ms === null ? null : c.ms + (c.running ? Math.max(0, now - c.at) : 0));

/**
 * A position update `pos` of the playing track arrived at `at`; `runs` is clockRuns(player) then.
 * @param {NodeClock} c
 * @param {{ hash: string, position_ms: number }} pos
 * @param {number} at
 * @param {boolean} runs
 * @returns {NodeClock}
 */
export function clockTick(c, pos, at, runs) {
  // Equal positions only mean a stall when a tick's worth of time passed between them: a refresh
  // answers between ticks and may repeat the position it just saw.
  const advancing = !(c.last && c.last.hash === pos.hash && pos.position_ms === c.last.ms && at - c.last.at >= STALL_MS);
  return { hash: pos.hash, ms: pos.position_ms, at, running: runs && advancing, last: { hash: pos.hash, ms: pos.position_ms, at }, advancing };
}

/**
 * The player changed (state, track, output, offline) at `at`. A new track: nothing known until its position
 * comes. The same track: when the clock starts or stops, it is rebased where it is, so a resume counts
 * from now and a pause freezes it. Otherwise nothing changes.
 * @param {NodeClock} c
 * @param {string | null} hash what the node plays now
 * @param {number} at
 * @param {boolean} runs clockRuns(player)
 * @returns {NodeClock}
 */
export function clockSync(c, hash, at, runs) {
  if (c.hash !== hash) return { ...nodeClock(), hash };
  const running = runs && c.advancing;
  if (running === c.running) return c;
  return { ...c, ms: clockMs(c, at), at, running };
}

/**
 * Put the clock at `ms` of `hash` (the listener drags the seek bar).
 * @param {NodeClock} c
 * @param {string | null} hash
 * @param {number} ms
 * @param {number} at
 * @param {boolean} runs
 * @returns {NodeClock}
 */
export const clockAt = (c, hash, ms, at, runs) => ({ ...c, hash, ms, at, running: runs && c.advancing });

/**
 * A seek was asked: the next position legitimately jumps, it is no stall.
 * @param {NodeClock} c
 * @returns {NodeClock}
 */
export const clockForget = (c) => ({ ...c, last: null, advancing: true });

// Each key function yields a string (collated), a number (subtracted) or null/undefined (missing).
/** @type {Record<string, (t: Track) => string | number | null>} */
const KEYERS = {
  title: (t) => t.title,
  artist: (t) => t.artist,
  album: (t) => t.album,
  bpm: (t) => (t.bpm == null ? null : Number(t.bpm)),
  added: (t) => t.added,
  energy: (t) => (t.energy == null ? null : Number(t.energy)),
};

/**
 * What a sort by `by` reads of a track (an unknown `by` sorts as "added"): a list sorted by it is out of
 * order when this changes for one of its tracks.
 * @param {string} by
 */
export const sortKeyOf = (by) => KEYERS[by] || KEYERS.added;

/**
 * @param {string | number | null} x
 * @param {string | number | null} y
 */
function compareValues(x, y) {
  return typeof x === "number" && typeof y === "number" ? x - y : collate(x, y);
}

/**
 * Comparator for tracks. `by` is title|artist|album|bpm|added|energy, `dir` is "asc"|"desc".
 * Ties break on hash. A track missing the value sorts last in both directions.
 * @param {string} by
 * @param {string} dir
 * @returns {(a: Track, b: Track) => number}
 */
export function trackComparator(by, dir) {
  const key = sortKeyOf(by);
  const sign = dir === "asc" ? 1 : -1;
  return (a, b) => {
    const x = key(a);
    const y = key(b);
    const blank = +(x == null) - +(y == null);
    return blank || compareValues(x, y) * sign || collate(a.hash, b.hash);
  };
}

/**
 * Sorted copy of tracks.
 * @param {Track[]} tracks
 * @param {string} by
 * @param {string} dir
 */
export function sortTracks(tracks, by, dir) {
  return tracks.slice().sort(trackComparator(by, dir));
}

/**
 * Album order: disc, then track number, then title.
 * @param {Track} a
 * @param {Track} b
 */
export function albumOrder(a, b) {
  return (
    (a.disc || 1) - (b.disc || 1) ||
    (a.track_number || 0) - (b.track_number || 0) ||
    collate(a.title, b.title)
  );
}

/**
 * Group tracks into albums by album name (same-named albums by different artists merge, like
 * the old server route). Tracks are in album order; the cover is the album's ([`albumCoverOf`]).
 * @param {readonly Track[]} tracks
 */
export function groupAlbums(tracks) {
  /** @type {Map<string, { name: string, artist: string | null, tracks: Track[], cover: string | null }>} */
  const map = new Map();
  for (const t of tracks) {
    if (!t.album) continue;
    let a = map.get(t.album);
    if (!a) {
      a = { name: t.album, artist: t.artist, tracks: [], cover: null };
      map.set(t.album, a);
    }
    a.tracks.push(t);
  }
  const out = [...map.values()];
  for (const a of out) {
    a.tracks.sort(albumOrder);
    a.cover = albumCoverOf(a.tracks);
    a.artist = a.tracks[0].artist;
  }
  return out.sort((a, b) => collate(a.name, b.name));
}

/**
 * Albums grouped from tracks, most recently added first (by newest track).
 * @param {Track[]} tracks
 */
export function recentAlbums(tracks) {
  const newest = (/** @type {{ tracks: Track[] }} */ a) => a.tracks.reduce((m, t) => (t.added && t.added > m ? t.added : m), "");
  return groupAlbums(tracks).sort((a, b) => (newest(a) < newest(b) ? 1 : newest(a) > newest(b) ? -1 : 0));
}

/**
 * Group tracks into artists: { name, tracks, albums (distinct names, sorted) }.
 * @param {readonly Track[]} tracks
 */
export function groupArtists(tracks) {
  /** @type {Map<string, { name: string, tracks: Track[], albums: Set<string> }>} */
  const map = new Map();
  for (const t of tracks) {
    if (!t.artist) continue;
    let a = map.get(t.artist);
    if (!a) {
      a = { name: t.artist, tracks: [], albums: new Set() };
      map.set(t.artist, a);
    }
    a.tracks.push(t);
    if (t.album) a.albums.add(t.album);
  }
  return [...map.values()]
    .map((a) => ({ name: a.name, tracks: a.tracks, albums: [...a.albums].sort(collate) }))
    .sort((a, b) => collate(a.name, b.name));
}

/**
 * Playlists by name, as people read them (collate): the library's Playlists tab and the rail. A new array.
 * @template {{ name: string }} P
 * @param {readonly P[]} playlists
 * @returns {P[]}
 */
export function playlistsByName(playlists) {
  return playlists.slice().sort((a, b) => collate(a.name, b.name));
}

/**
 * The playlists to show for one narrowing state. Set algebra on the server's answers; no text is
 * matched here. `playlists` is [{ name, hashes: [full hash], unavailable }]. `narrowed`: text or a filter is on.
 * `matched`: Set of hashes of the tracks matching text and filters together. `names`: Set of
 * playlist names the server matched by name, or null without text. `filterOnly`: Set of hashes
 * passing the filters alone, or null when text or filters are missing (no filters to also pass).
 * A playlist shows when:
 *   1. nothing is narrowed (all of them);
 *   2. it holds a track in `matched`;
 *   3. its name matched and no filters are on (`filterOnly` null): the name alone is enough;
 *   4. its name matched, filters are on, and it holds a track in `filterOnly`.
 * Otherwise it is hidden.
 * @param {readonly Playlist[]} playlists
 * @param {{ narrowed: boolean, matched: ReadonlySet<string>, names: ReadonlySet<string> | null, filterOnly: ReadonlySet<string> | null }} state
 */
export function visiblePlaylists(playlists, { narrowed, matched, names, filterOnly }) {
  if (!narrowed) return playlists;
  return playlists.filter(
    (p) =>
      p.hashes.some((x) => matched.has(x)) ||
      (names && names.has(p.name) && (!filterOnly || p.hashes.some((x) => filterOnly.has(x)))),
  );
}

/**
 * A track the console's catalogue does not have (yet): every ApiTrack key null, no cover. The
 * server resolved it, so it exists and is playable; the next "tracks" event heals the row.
 * @param {string} hash
 * @returns {Track}
 */
export function placeholderTrack(hash) {
  return {
    hash,
    title: null,
    artist: null,
    album: null,
    track_number: null,
    disc: null,
    bpm: null,
    key: null,
    energy: null,
    duration_secs: null,
    added: null,
    cover_url: null,
    spectrum_url: null,
    marks: [],
  };
}

/**
 * A playlist's tracks ({ hashes: [full hash, file order] }), joined with the catalogue `byHash`: a hash
 * it lacks is a placeholder track.
 * @param {{ hashes: string[] }} pl
 * @param {ReadonlyMap<string, Track>} byHash
 * @returns {Track[]}
 */
export const playlistTracksIn = (pl, byHash) => pl.hashes.map((hash) => byHash.get(hash) || placeholderTrack(hash));

/**
 * The tracks a card stands for (`of`: { kind: "album" | "artist" | "playlist", name }), read from `library`
 * when it plays, not when it was drawn: an album's in album order, an artist's, a playlist's lines. None when
 * the library no longer has it.
 * @param {{ kind: "album" | "artist" | "playlist", name: string }} of
 * @param {{ tracks: readonly Track[], byHash: ReadonlyMap<string, Track>, playlists: readonly { name: string, hashes: string[] }[] }} library
 * @returns {Track[]}
 */
export function cardTracks(of, library) {
  switch (of.kind) {
    case "album": {
      const album = groupAlbums(library.tracks.filter((t) => t.album === of.name))[0];
      return album ? album.tracks : [];
    }
    case "artist": {
      const artist = groupArtists(library.tracks.filter((t) => t.artist === of.name))[0];
      return artist ? artist.tracks : [];
    }
    case "playlist": {
      const pl = library.playlists.find((p) => p.name === of.name);
      return pl ? playlistTracksIn(pl, library.byHash) : [];
    }
  }
}

/**
 * The URL of `t`'s cover image, or null when it has none. The server builds it (the cover
 * store's `/covers/<hex>`, or the legacy per-track route), so there is one rule for it.
 * @param {Track} t
 * @returns {string | null}
 */
export const coverUrlOf = (t) => t.cover_url;

/**
 * What a track's sleeve is drawn from: when it changes the sleeve is painted again, so a cover
 * (or a name) that arrives with a later catalogue shows up. Empty for no track.
 * @param {Track | null | undefined} t
 */
export const artKey = (t) => (t ? [t.hash, t.cover_url, t.album, t.title].join("\0") : "");

/**
 * The cover URL of the first of `tracks` that has a cover, or null.
 * @param {Track[]} tracks
 */
export function coverOf(tracks) {
  const t = tracks.find((x) => x.cover_url);
  return t ? t.cover_url : null;
}

/**
 * The cover of an album: that of the track with the smallest content hash among `tracks` (those
 * of one album) that has one. The server's rule for the album cover it hands to a track without
 * a cover of its own, so every client shows the same one.
 * @param {Track[]} tracks
 */
export function albumCoverOf(tracks) {
  let best = null;
  for (const t of tracks) {
    if (t.cover_url && (!best || t.hash < best.hash)) best = t;
  }
  return best ? best.cover_url : null;
}

/** Distinct album covers a 2x2 mosaic needs; with fewer, one cover shows alone. */
export const MOSAIC = 4;

/**
 * Up to `max` cover URLs of `tracks`, one per distinct album (a track without an album counts as
 * its own), in the order of the tracks: the first track of each album that has a cover.
 * @param {Track[]} tracks
 * @param {number} [max]
 */
export function albumCovers(tracks, max = MOSAIC) {
  /** @type {Set<string>} */
  const seen = new Set();
  /** @type {string[]} */
  const out = [];
  for (const t of tracks) {
    if (out.length >= max) break;
    const url = coverUrlOf(t);
    if (!url) continue;
    const key = t.album || "\0" + t.hash;
    // One per album, and one per image: albums that share a cover show it once.
    if (seen.has(key)) continue;
    seen.add(key);
    if (out.includes(url)) continue;
    out.push(url);
  }
  return out;
}

/**
 * The ops that append `hashes` to the playlist `snap` ({ entries }); `duplicates` is "Skip" or "Keep".
 * @param {{ entries: unknown[] }} snap
 * @param {string[]} hashes
 * @param {string} duplicates
 */
export const appendOps = (snap, hashes, duplicates) => insertOps(snap.entries.length, hashes, duplicates);

/**
 * What an edit's answer `res` did: `wrote` (it has a `previous`) and `skipped`, the duplicate hashes it left out.
 * @param {{ previous?: unknown, skipped: { hash: string }[] }} res
 */
export const editOutcome = (res) => ({ wrote: res.previous != null, skipped: res.skipped.map((s) => s.hash) });

/**
 * How many tracks the Insert ops `ops` ask to add.
 * @param {{ op: string, hashes: string[] }[]} ops
 */
export const insertedCount = (ops) => ops.reduce((n, o) => n + (o.op === "Insert" ? o.hashes.length : 0), 0);

/**
 * The toast for an add that wrote some tracks and left `skipped` out as already in the playlist `name`.
 * @param {number} added
 * @param {number} skipped
 * @param {string} name
 */
export const addedAndSkipped = (added, skipped, name) => "Added " + added + " · " + skipped + " already in " + name;

/**
 * The reason a playlist line is unavailable, for a person: a purged track (`kind` "purged", the
 * entry's `reason_kind`) says so in short (ADR-055); any other reason stays as the node said it.
 * @param {string | undefined} why the node's sentence
 * @param {string | undefined} kind the node's tag of it
 */
export const unavailableReason = (why, kind) => (kind === "purged" ? "Purged: add the file again to bring it back" : why || "");

/**
 * The rows of a playlist page, one per line of GET /api/playlists/{name} in file order (duplicates
 * kept), each tagged by `kind`. `entries` is [{ status: "Track", hash } | { status: "Unresolved",
 * token, reason }]; `trackOf(hash)` is the catalogue lookup. A resolved line is
 * { kind: "track", at, ...track } (a placeholder when the catalogue lacks the hash); an
 * unresolved one is { kind: "unresolved", at, token, reason }. `at` is the 0-based position of
 * the line among the playlist's entries: the number the server's ops use (people count from 1).
 * @param {PlaylistEntry[]} entries
 * @param {(hash: string) => Track | null | undefined} trackOf
 */
export function playlistRows(entries, trackOf) {
  /** @type {Record<string, (e: any, at: number) => any>} */
  const ROW = {
    Track: (e, at) => ({ kind: "track", at, ...(trackOf(e.hash) || placeholderTrack(e.hash)) }),
    Unresolved: (e, at) => ({ kind: "unresolved", at, token: e.token, reason: unavailableReason(e.reason, e.reason_kind) }),
  };
  return entries.map((e, i) => ROW[e.status](e, i));
}

/**
 * The range filters (min/max fields of the filters, the query param they become, the open ends
 * the server is sent, an optional cap on what can be typed, and the chip text around the span).
 */
export const RANGES = [
  { lo: "emin", hi: "emax", param: "energy", floor: "1", ceil: "10", cap: 10, pre: "Energy ", post: "" },
];

/** The tolerance a tempo filter starts with: plus or minus this many BPM. */
export const BPM_DEFAULT_TOLERANCE = "5";

/**
 * The mode (`bmode` for tempo, `kmode` for key) of a relative filter: its centre comes from the
 * neighbours of the playlist cursor (ADR-062), only in the workbench library. Any other value is a
 * fixed filter.
 */
export const FROM_CURSOR = "cursor";

/**
 * True when the tempo filter of `f` takes its centre from the cursor.
 * @param {Filters} f
 */
export const bpmFromCursor = (f) => f.bmode === FROM_CURSOR;

/**
 * True when the key filter of `f` takes its centre keys from the cursor.
 * @param {Filters} f
 */
export const keyFromCursor = (f) => f.kmode === FROM_CURSOR;

/**
 * True when the tempo or the key filter of `f` takes its centre from the cursor.
 * @param {Filters} f
 */
export const anyFromCursor = (f) => bpmFromCursor(f) || keyFromCursor(f);

/**
 * The reach of a key filter in the grammar the server's parse_key_query reads, without a centre:
 * "+-2d,+7" (steps 0 is nothing; `shape` "any" adds the d; `jump` the power jump). The one place the
 * sheet writes a reach: keyReach gives it a centre, relativeLogic.js writes it centreless.
 * @param {number} steps
 * @param {string} shape "straight" or "any"
 * @param {boolean} jump
 */
export const reachSuffix = (steps, shape, jump) => (steps ? "+-" + steps + (shape === "any" ? "d" : "") : "") + (jump ? ",+7" : "");

/**
 * The key query for a key filter, in the grammar the server's parse_key_query reads ("8A+-2d,+7").
 * Writing it is all the browser does with the grammar: what it includes is the server's to say.
 * @param {string} note
 * @param {string} mode "min" or "maj"
 * @param {number} steps
 * @param {string} shape
 * @param {boolean} jump
 */
export function keyReach(note, mode, steps, shape, jump) {
  return note + (mode === "min" ? "m" : "") + reachSuffix(steps, shape, jump);
}

/**
 * The one format of a stored key filter: "<note> <mode>" ("A# min"), the note and mode of a /api/keys entry.
 * @param {string} note
 * @param {string} mode
 */
export const keyFilter = (note, mode) => note + " " + mode;

/**
 * The note and mode of a stored key filter (keyFilter's format).
 * @param {string} s
 */
export const parseKeyFilter = (s) => {
  const [note, mode] = s.split(" ");
  return { note, mode };
};

/**
 * The key query of filters `f`: their key and its reach.
 * @param {Filters} f
 */
export const filterReach = (f) => {
  const { note, mode } = parseKeyFilter(f.key);
  return keyReach(note, mode, f.steps, f.shape, f.jump);
};

/**
 * A view's filters with every one off. bc, bt, bu: the tempo filter, a centre BPM and a tolerance around it
 * in "bpm" or "%". steps: how far round the key wheel mixes well (0 = the key alone), shape "straight" | "any"
 * (any path; only means something from 2 steps), jump: also the power jump (seven steps up). braw: an old
 * open-ended tempo range kept as the string it was sent as, until it is replaced. bmode, kmode: "fixed", or
 * "cursor" (the workbench library only): the tempo's centre / the key's centre keys come from the neighbours
 * of the playlist cursor, and bc / key are not used (ADR-062). side: "both" | "before" | "after", which
 * neighbour of the cursor the relative filters read (#214). stepsBumped: switching the key to the cursor
 * raised steps from 0 to 1; switching back undoes it.
 */
export const emptyFilters = () => ({ bmode: "fixed", kmode: "fixed", side: "both", stepsBumped: false, bc: "", bt: BPM_DEFAULT_TOLERANCE, bu: "bpm", braw: "", emin: "", emax: "", key: "", steps: 0, shape: "straight", jump: false, added: "any", mark: "", unanalysed: false });

/**
 * How far a key filter reaches, for a chip: "±2 · any path · +jump" ("±1", "+jump"); "" for the key
 * alone. The shape only means something from 2 steps. One wording for a fixed key and a relative one.
 * @param {number} steps
 * @param {string} shape "straight" or "any"
 * @param {boolean} jump
 */
export function reachLabel(steps, shape, jump) {
  const parts = [];
  if (steps) parts.push("±" + steps);
  if (steps > 1) parts.push(shape === "any" ? "any path" : "straight");
  if (jump) parts.push("+jump");
  return parts.join(" · ");
}

/**
 * True when the tempo filter of `f` is on: it has a centre (`bc`; the tolerance is `bt`, in `bu`: "bpm" or "%"),
 * or takes it from the cursor.
 * @param {Filters} f
 */
export const bpmOn = (f) => !!(f.bc || f.braw || bpmFromCursor(f));

/**
 * The `bpm` query param of the fixed tempo filter of `f`, in the grammar the server's parse_bpm_query reads:
 * "122+-4" (BPM), "128+-2%" (percent), the centre alone without a tolerance; a kept raw range (`braw`,
 * from an old open-ended one) as it is; null when the filter is off or takes its centre from the cursor
 * (relativeLogic.js writes that one).
 * @param {Filters} f
 */
export function bpmParam(f) {
  if (!bpmOn(f) || bpmFromCursor(f)) return null;
  if (f.braw) return f.braw;
  const t = Number(f.bt);
  return t > 0 ? f.bc + "+-" + f.bt + (f.bu === "%" ? "%" : "") : String(f.bc);
}

/**
 * The chip text of the tempo filter of `f`: "122 ±4 BPM" or "128 ±2%"; null when it is off.
 * @param {Filters} f
 */
export function bpmChip(f) {
  if (!bpmOn(f) || bpmFromCursor(f)) return null;
  if (f.braw) return f.braw + " BPM";
  const t = Number(f.bt);
  if (!(t > 0)) return f.bc + " BPM";
  return f.bc + " ±" + f.bt + (f.bu === "%" ? "%" : " BPM");
}

/** The tempo presets as { name, bc, bt } (BPM tolerance), derived from the ranges they used to be. */
export const BPM_PRESETS = [
  { name: "Slow", bc: "80", bt: "20" },
  { name: "House", bc: "122", bt: "4" },
  { name: "Techno", bc: "133", bt: "7" },
  { name: "Fast", bc: "160", bt: "20" },
];

/**
 * Move a persisted tempo range (`bmin`, `bmax`, as the console kept it before) onto the centre and
 * tolerance: a closed range becomes its midpoint and half width in BPM, exactly (halves stay as ".5");
 * an exact value (both ends equal) becomes the centre with tolerance 0; any other form (open-ended) is
 * kept as its raw range string in `braw`, which is still sent and shown until it is replaced. Removes
 * `bmin` and `bmax`; returns the same object. Filters already on centre and tolerance are left alone.
 * @param {any} f
 */
export function migrateBpmRange(f) {
  if (!f || !("bmin" in f || "bmax" in f)) return f;
  const { bmin, bmax } = f;
  delete f.bmin;
  delete f.bmax;
  if (f.bc || f.braw || (!bmin && !bmax)) return f;
  const lo = Number(bmin);
  const hi = Number(bmax);
  if (bmin && bmax && Number.isFinite(lo) && Number.isFinite(hi) && hi >= lo) {
    f.bc = String((lo + hi) / 2);
    f.bt = String((hi - lo) / 2);
    f.bu = "bpm";
  } else {
    f.braw = (bmin || "0") + ".." + (bmax || "999"); // what the old console sent for an open end
  }
  return f;
}

/**
 * True when either end of range `r` is set in filters `f`.
 * @param {Filters} f
 * @param {{ lo: string, hi: string }} r
 */
export const rangeOn = (f, r) => !!(f[r.lo] || f[r.hi]);

/**
 * Number of active filter groups in `f` ({ bc, bt, bu, emin, emax, key, steps, shape, jump, added, mark,
 * unanalysed }, all fields present): tempo, energy, key, added, mark and unanalysed each count once.
 * @param {Filters} f
 */
export function filterGroups(f) {
  return (bpmOn(f) ? 1 : 0) + RANGES.filter((r) => rangeOn(f, r)).length + (f.key || keyFromCursor(f) ? 1 : 0) + (f.added !== "any" ? 1 : 0) + (f.mark ? 1 : 0) + (f.unanalysed ? 1 : 0);
}

/** The default mark's name: what the server calls the heart. Every other mark is a named one. */
export const LIKED = "liked";

/**
 * Shift+1..9 as an index into `macros`: the macro the key stands for, or null.
 * @param {import("./keys.js").KeyLike} e
 * @param {string[]} macros
 */
export function macroKey(e, macros) {
  if (!e.shiftKey || !noModifiers(e)) return null; // the physical key, so AltGr is no way to type it
  const d = /^Digit([1-9])$/.exec(e.code || "");
  return d ? macros[Number(d[1]) - 1] || null : null;
}

/**
 * The mark a key press stands for: LIKED for a bare m, the macro for Shift+digit, else null.
 * @param {import("./keys.js").KeyLike} e
 * @param {string[]} macros the node's macro marks, in key order
 */
export const markKeyAction = (e, macros) => (noModifiers(e) && typedKey(e) === "m" ? LIKED : macroKey(e, macros));

/**
 * A heart button as it is painted: pressed, the icon id, the accessible name, the tooltip and its key.
 * @param {boolean} liked
 * @param {string} title the track's title
 */
export const likeView = (liked, title) => ({
  pressed: liked,
  icon: liked ? "heart-fill" : "heart",
  label: (liked ? "Unlike " : "Like ") + title,
  title: liked ? "Unlike (M)" : "Like (M)",
  keys: "M",
});

/**
 * A mark for people: "Liked", "Banger".
 * @param {string} m
 */
export function markLabel(m) {
  return m.charAt(0).toUpperCase() + m.slice(1);
}

/**
 * True when the search `text` has anything but blanks or any filter group of `f` is on.
 * @param {unknown} text
 * @param {Filters} f
 */
export function isNarrowedBy(text, f) {
  return !!String(text || "").trim() || filterGroups(f) > 0;
}

/** What a step along the beat grid says on a track without one. */
export const NO_GRID = "No beat grid for this track";

/** How far short of a mark (a bar start, a phrase start) a position still counts as on it, ms: a seek lands 0-1 ms short, as the engine floors to samples. */
export const ON_MARK_MS = 20;

/**
 * The mark of the ascending `marks` (ms) that `pos` (ms) is in: the last one at or before it, a position up to
 * ON_MARK_MS short of a mark counting as on it. Null before the first mark.
 * @param {number[]} marks
 * @param {number} pos
 */
export function markIn(marks, pos) {
  return marks.findLast((m) => m <= pos + ON_MARK_MS) ?? null;
}

/**
 * Where a step to the next or previous mark (a bar start, a phrase start) from `pos` (ms) lands, given the
 * ascending mark positions `marks` (ms). The step goes from the mark `pos` is in (markIn), so on a mark and between
 * it and the next the rule is one: forward is the next mark, back the one before (never a restart of the bar or
 * phrase you are in: Joakim, Ludwig 1688). Forward past the last mark is null; back with no mark before is the
 * start of the track (0).
 * @param {number[]} marks
 * @param {number} pos
 * @param {1 | -1} dir
 */
export function markTarget(marks, pos, dir) {
  const to = motionTarget(marks, markIn(marks, pos) ?? pos, dir, 1);
  return dir > 0 ? to : (to ?? 0);
}

/**
 * Where `n` marks of the ascending `marks` (ms) in direction `dir` (1 forward, -1 back) from `pos` lands. From
 * exactly on a mark the first step goes to the next one, from between marks to the nearest one that way. Past the
 * last mark that way a count stops on it (a larger count clamps). Null when no mark lies that way.
 * @param {number[]} marks
 * @param {number} pos
 * @param {1 | -1} dir
 * @param {number} n
 */
export function motionTarget(marks, pos, dir, n) {
  const ahead = dir > 0 ? marks.filter((m) => m > pos) : marks.filter((m) => m < pos).reverse();
  return ahead.length ? ahead[Math.min(n, ahead.length) - 1] : null;
}

/**
 * Where the hot cue on pad `index` (counted from 0: 0 is A) is, null when there is none.
 * @param {{ at_ms: number, kind: string, index: number | null }[]} cues
 * @param {number} index
 */
export const hotCueMs = (cues, index) => hotCue(cues, index)?.at_ms ?? null;

/** The hot cue shown in pad `index` (0 is A), or null: each slot shows one cue, whoever it is by. A hot loop (a loop with a pad) holds its pad like a hot cue. @param {{ at_ms: number, kind: string, index: number | null, label?: string | null }[]} cues @param {number} index */
export const hotCue = (cues, index) => cues.find((c) => (c.kind === "hot" || isHotLoop(c)) && c.index === index) ?? null;

/**
 * Which way a key cycles the beat-step size: "," back, "." forward, anything else null. Unshifted on
 * Swedish and US layouts (no [ ] keys: they need AltGr on Swedish ones).
 * @param {string} key
 * @returns {-1 | 1 | null}
 */
export const stepKeyDir = (key) => (key === "," ? -1 : key === "." ? 1 : null);

/**
 * Queue edits by index. All return new arrays; the input is never mutated.
 * @param {string[]} queue
 * @param {number} i
 */
export function removeAt(queue, i) {
  return queue.filter((_, j) => j !== i);
}

/**
 * @param {string[]} queue
 * @param {number} i
 */
export function moveToNext(queue, i) {
  if (i <= 0 || i >= queue.length) return queue.slice();
  return [queue[i], ...queue.filter((_, j) => j !== i)];
}

/**
 * Move the item at `from` so that it sits at index `to` in the RESULT (splice semantics: the
 * item is removed first, then inserted at `to`). Moving [a,b,c,d] from 0 to 2 gives [b,c,a,d].
 * Out-of-range or equal indices return an unchanged copy.
 * @param {string[]} queue
 * @param {number} from
 * @param {number} to
 */
export function reorder(queue, from, to) {
  if (from === to || from < 0 || from >= queue.length || to < 0 || to >= queue.length) return queue.slice();
  const q = queue.slice();
  const [it] = q.splice(from, 1);
  q.splice(to, 0, it);
  return q;
}
