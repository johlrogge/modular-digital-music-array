// @ts-check
// What the recordings pages decide and say, with no page (except `followJobView`, which runs a poll through poll.js): which preset to offer, how an export or a
// restore job reads against what was asked, the refusals of the bin routes in words, and the lines
// of a row. Pure: recordings.js is the thin DOM view over it. Tested in tests-js/recordings.test.js.
import { failure } from "./errors.js";
import { refusalsFrom, restoreRefused } from "./destructive.js";
import { formatDuration, plural } from "./format.js";
import { followJob } from "./poll.js";
import { isRecordingRef } from "./logic.js";

/**
 * @typedef {import("../../types/api.d.ts").ApiRecording} ApiRecording
 * @typedef {import("../../types/api.d.ts").ExportPreset} ExportPreset
 * @typedef {import("../../types/api.d.ts").ExportStatus} ExportStatus
 * @typedef {import("../../types/api.d.ts").ImportView} ImportView
 * @typedef {import("../../types/api.d.ts").PurgeAnswer} PurgeAnswer
 * @typedef {import("../../types/api.d.ts").EmptyAnswer} EmptyAnswer
 * @typedef {import("../../types/api.d.ts").RecordingMetadataBody} RecordingMetadataBody
 * @typedef {import("./errors.js").Failure} Failure
 */

/** The label of a recording's Play locally button (it becomes node Play with ADR-065). */
export const PLAY_LOCALLY = "Play locally";
/** The kicker of the strip: says where the sound comes out, so it is never mistaken for the node. */
export const ON_THIS_DEVICE = "On this device";

/** The preset the page starts on. */
export const DEFAULT_PRESET = "share";

/**
 * The preset to have chosen: `current` while the node still offers it, else the share preset, else the first.
 * @param {ExportPreset[]} presets
 * @param {string | null} [current]
 * @returns {string | null}
 */
export function choosePreset(presets, current = null) {
  if (current && presets.some((p) => p.key === current)) return current;
  const share = presets.find((p) => p.key === DEFAULT_PRESET);
  return share ? share.key : presets.length ? presets[0].key : null;
}

/* ------------------------------------------------------------ refusals */

/** The words of the 409s the recordings routes give (every BinConflictReason). */
export const REFUSALS = refusalsFrom({
  job_running: () => "The node is busy with an import, an export or a purge. Try again when it is done.",
  purged_needs_card: (body) => "The audio is only on the recorder's card: attach the card" + (body.device_name ? " " + body.device_name : "") + " and try again.",
});

/** What the recordings' bin routes say, in words, when the console cannot reach the recordings source (503). */
export const RECORDINGS_DOWN = "The recordings source is not running on this node.";

/**
 * The words of a refused recordings bin request: the 409 table (REFUSALS), and a 503 as "not running".
 * @type {import("./destructive.js").Reasons}
 */
export const BIN_REFUSALS = (e) => (e && e.status === 503 ? RECORDINGS_DOWN : REFUSALS(e));

/** The sentences of a restore request's own failures, by status. */
export const RECORDING_RESTORE_OWN = { 404: "That recording is no longer in the bin" };

/** What a refused restore says when the node refused it with no reason we know. */
export const RESTORE_REFUSED = restoreRefused("recording");

/**
 * Why an export could not start, in words.
 * @param {Failure} e
 */
export const exportStartText = (e) => REFUSALS(e) || failure("start the export", e);

/* ------------------------------------------------------------ jobs */

/** @typedef {{ kind: "progress" | "done" | "failed" | "lost", text: string, download?: { href: string, name: string } }} JobView */

/** What it says when another export has the job slot. */
export const EXPORT_REPLACED = "Another export took the slot, so this one is gone. Export again to get its file.";

/**
 * The level to have chosen: the one the user picked in Advanced (`picked`), else the level of the
 * preset `key` (the node says it).
 * @param {ExportPreset[]} presets
 * @param {string | null} key
 * @param {string | null} picked
 * @returns {string}
 */
export function chooseLevel(presets, key, picked) {
  const preset = presets.find((p) => p.key === key);
  return picked || (preset ? preset.normalize : "");
}

/**
 * How an export's status reads against what was `asked` (the preset and the level): "lost" when
 * the slot holds another preset's or level's render (or one the CLI asked for); "done" with the
 * download once it is finished; "failed" for a render that failed or was stopped; else
 * "progress" with the node's line.
 * @param {ExportStatus | null | undefined} status
 * @param {{ preset: string, normalize: string }} asked
 * @returns {JobView}
 */
export function exportView(status, asked) {
  if (!status || status.preset !== asked.preset || status.normalize !== asked.normalize) return { kind: "lost", text: EXPORT_REPLACED };
  if (status.state === "finished") {
    const text = status.finished || "The export is ready.";
    return status.download_url ? { kind: "done", text, download: { href: status.download_url, name: status.download_name || "" } } : { kind: "done", text };
  }
  if (status.state === "failed") return { kind: "failed", text: status.failed || "The export failed." };
  if (status.state === "stopped") return { kind: "failed", text: status.failed || "The export was stopped." };
  if (status.state === "idle") return { kind: "lost", text: lostText("missing", "export") };
  return { kind: "progress", text: status.text || "Exporting…" };
}

/**
 * Why a followed job was lost, in words (`what`: "export" or "restore").
 * @param {"replaced" | "missing" | "unreachable" | "timeout"} why
 * @param {string} what
 */
export function lostText(why, what) {
  if (why === "replaced") return what === "export" ? EXPORT_REPLACED : "Another job took the node's slot. Check the bin and try again.";
  if (why === "missing") return "The node no longer has that " + what + ". Start it again.";
  if (why === "timeout") return "The " + what + " is taking too long. Check on it later.";
  return "Lost touch with the node while the " + what + " ran.";
}

/** How often a followed export or restore is asked again, and how many failed asks in a row lose it. */
const JOB_POLL_MS = 1000;
const JOB_MAX_FAILS = 5;

/**
 * Follow an export or a restore to its end (poll.js followJob), telling `show(view)` its JobView each
 * time: `read` maps an answer to it, `fetch` asks again, `what` names the job when it is lost.
 * `onDone(answer)` runs after the last show of a job that finished. Returns the follower (stop it
 * with the page); `env` gives the timers, the browser's when null.
 * @param {{ fetch: () => Promise<any>, read: (answer: any) => JobView, what: string, show: (view: JobView) => void, onDone?: (answer: any) => void, env?: import("./poll.js").Env | null }} opts
 */
export function followJobView({ fetch, read, what, show, onDone, env = null }) {
  return followJob({
    fetch,
    classify: (answer) => read(answer).kind,
    intervalMs: JOB_POLL_MS,
    maxFails: JOB_MAX_FAILS,
    env,
    onProgress: (a) => show(read(a)),
    onDone: (a) => {
      show(read(a));
      if (onDone) onDone(a);
    },
    onFailed: (a) => show(read(a)),
    onLost: (why) => show({ kind: "lost", text: lostText(why, what) }),
  });
}

/**
 * How a restore's import job reads: "lost" when it is not a restore (another job holds the slot),
 * "done" or "failed" at its end, else "progress" with the node's line.
 * @param {ImportView | null | undefined} view
 * @returns {JobView}
 */
export function importView(view) {
  if (!view || !view.restoring) return { kind: "lost", text: lostText("replaced", "restore") };
  if (view.state === "finished") return { kind: "done", text: view.finished || "Restored." };
  if (view.state === "failed") return { kind: "failed", text: view.failed || "The restore failed." };
  if (view.state === "stopped") return { kind: "failed", text: view.stopped || "The restore was stopped." };
  if (view.state === "idle") return { kind: "lost", text: lostText("missing", "restore") };
  return { kind: "progress", text: view.text || "Restoring…" };
}

/* ------------------------------------------------------------ rows */

/**
 * The name a row goes by.
 * @param {Pick<ApiRecording, "title">} row
 */
export const titleOf = (row) => row.title || "Untitled recording";

/**
 * The recording that plays on the node, as the bar, the full player and Now playing show it: its
 * title, artist and cover, and what it is ("Playing recording"). When the node could not read its row
 * (`recording_error`) that is said in place of what it is, never hidden. Null unless a recording is
 * audible.
 * @param {Pick<import("../../types/api.d.ts").StorePlayer, "state" | "ref" | "recording" | "recording_error"> | null | undefined} player
 * @returns {{ title: string, artist: string, cover_url: string | null, says: string } | null}
 */
export function audibleRecording(player) {
  if (!player || player.state === "idle" || !isRecordingRef(player.ref)) return null;
  const row = player.recording;
  if (row) return { title: titleOf(row), artist: row.artist || "", cover_url: row.cover_url, says: "Playing recording" };
  const why = player.recording_error || "the node did not say";
  return { title: "Recording", artist: "", cover_url: null, says: "Playing recording (details unavailable: " + why + ")" };
}

/**
 * "2 parts", and when it has parts, the shape of them: "1 part · FLAC · 1.4 GB".
 * @param {ApiRecording} row
 */
export function partsText(row) {
  const n = plural(row.parts.length, "part");
  if (row.parts.length !== 1) return n;
  const [p] = row.parts;
  return [n, p.format, p.size].join(" · ");
}

/**
 * Each part on a line of its own: "name · 1:02:06 · FLAC · 1.4 GB".
 * @param {ApiRecording} row
 */
export const partLines = (row) => row.parts.map((p) => [p.name, p.duration, p.format, p.size].join(" · "));

/**
 * The line under a recording's title: artist, when, how long, its parts and whether it was cut short.
 * @param {ApiRecording} row
 */
export const subLine = (row) => [row.artist, row.recorded, row.length, partsText(row), row.cut_short ? "cut short" : null].filter(Boolean).join(" · ");

/** The empty list's note: [title, text]. */
export const NO_RECORDINGS = ["No recordings yet", "Recordings imported from a recorder's card show up here."];

/** The empty bin's note: [title, text]. */
export const EMPTY_BIN = ["No recordings in the bin","Recordings you delete wait here until you purge them."];

/**
 * The fields to send for a metadata form: only the ones that changed to a text. The node only
 * replaces a fact, so a field emptied can't be sent and is named in `cleared`; `body` is null when nothing is to be sent.
 * @param {Record<"title" | "artist" | "genre" | "description", string>} fields what the form holds
 * @param {ApiRecording} row
 * @returns {{ body: RecordingMetadataBody | null, cleared: string[] }}
 */
export function metadataPlan(fields, row) {
  /** @type {Record<string, string>} */
  const body = {};
  /** @type {string[]} */
  const cleared = [];
  for (const key of /** @type {const} */ (["title", "artist", "genre", "description"])) {
    const now = fields[key].trim();
    const was = row[key] || "";
    if (now === was) continue;
    if (now) body[key] = now;
    else cleared.push(key);
  }
  return { body: Object.keys(body).length ? body : null, cleared };
}

/**
 * What to say about fields the user emptied, or null for none.
 * @param {string[]} cleared
 */
export const clearedText = (cleared) => (cleared.length ? "The node can't clear " + cleared.join(", ") + ", only replace " + (cleared.length === 1 ? "it" : "them") + "." : null);

/* ------------------------------------------------------------ listening */

/**
 * The lengths (ms) of the parts to play, as far as known: an unknown one counts as 0 until the
 * player has the part's metadata.
 * @param {import("../../types/api.d.ts").ListenAnswer["parts"]} parts the parts of GET /api/recordings/:id/listen
 * @returns {number[]}
 */
export const partLengths = (parts) => parts.map((p) => p.duration_ms || 0);

/**
 * Where global position `ms` of the whole recording falls: the index of the part and the offset
 * into it. A position past the end is the end of the last part; before 0, the start of the first.
 * A part of length 0 is never landed in (except as the last one).
 * @param {number[]} lengths
 * @param {number} ms
 * @returns {{ index: number, offset: number }}
 */
export function locate(lengths, ms) {
  const at = Math.max(0, ms);
  let start = 0;
  for (let index = 0; index < lengths.length; index++) {
    const end = start + lengths[index];
    if (at < end || index === lengths.length - 1) return { index, offset: Math.min(at - start, lengths[index]) };
    start = end;
  }
  return { index: 0, offset: 0 };
}

/**
 * The global position (ms) of `offset` ms into part `index`.
 * @param {number[]} lengths
 * @param {number} index
 * @param {number} offset
 */
export const globalPosition = (lengths, index, offset) => lengths.slice(0, index).reduce((a, b) => a + b, 0) + offset;

/**
 * "3:07" or "1:02:06" for `ms`, rounded down to the second.
 * @param {number} ms
 */
export const clock = (ms) => formatDuration(Math.floor(Math.max(0, ms) / 1000));

/* ------------------------------------------------------------ a recording being saved */

/** How often the captures being saved are asked for (ms). */
export const LIST_POLL_MS = 5000;

/**
 * A capture that has ended and is not a recording yet, as the node lists it. A `failed` one says why.
 * @typedef {{ session: string, state: "waiting" | "saving" | "failed", started_at: string | null, reason?: string }} PendingCapture
 */

/** @param {number} n */
const two = (n) => String(n).padStart(2, "0");

/**
 * The row of a capture the node is still saving: no buttons, only what it is and since when (the
 * local time the capture began); one that failed says why.
 * @param {PendingCapture} pending
 * @returns {{ title: string, sub: string }}
 */
export function pendingRow({ state, started_at, reason }) {
  const at = started_at ? new Date(started_at) : null;
  const when = at && !Number.isNaN(at.getTime()) ? " from " + two(at.getHours()) + ":" + two(at.getMinutes()) : "";
  if (state === "failed") return { title: "Not saved yet", sub: "Couldn't save recording" + when + ": " + reason + " — it is tried again" };
  const verb = state === "waiting" ? "Waiting to save" : "Saving";
  return { title: "Saving…", sub: verb + " recording" + when + " — this can take several minutes" };
}

/**
 * The sessions a list names.
 * @param {PendingCapture[]} list
 * @returns {Set<string>}
 */
export const pendingIds = (list) => new Set(list.map((p) => p.session));

/**
 * `shown` and the session that has just ended, if the source named it: a session expected to be
 * pending, so that an answer without it (it was saved before the first look) still reloads the list.
 * @param {Set<string>} shown
 * @param {string | undefined} session
 * @returns {Set<string>}
 */
export const expectSession = (shown, session) => new Set(session ? [...shown, session] : shown);

/**
 * The verdict on the pending list: still progress while anything is listed, done when nothing is.
 * There is no time limit: a save takes as long as the recording is long.
 * @param {PendingCapture[]} list
 * @returns {"progress" | "done"}
 */
export const pendingVerdict = (list) => (list.length ? "progress" : "done");

/**
 * Whether the recordings list should be read again: a session that was shown (or expected) is not
 * in the pending list any more, so it became a recording (or was taken away). A set, not a count:
 * one save can finish while another appears in the same poll.
 * @param {Set<string>} shown the sessions shown or expected
 * @param {PendingCapture[]} list the pending list now
 */
export function pendingResolved(shown, list) {
  const now = pendingIds(list);
  return [...shown].some((session) => !now.has(session));
}

/** What the page says when it cannot ask which captures are being saved. */
export const SAVING_UNKNOWN = "Couldn't check whether a recording is still being saved.";

/** How long before a part ends the next one starts loading (ms). */
export const PRELOAD_MS = 15000;

/**
 * How long before a part ends the next one is started (ms): the time a start takes, so the join has
 * no gap. The outgoing part plays out, so the join overlaps by up to this much and nothing is cut.
 */
export const HANDOFF_LEAD_MS = 20;

/**
 * The part that follows `index`, or null after the last one.
 * @param {number} count how many parts there are
 * @param {number} index
 * @returns {number | null}
 */
export const nextPart = (count, index) => (index + 1 < count ? index + 1 : null);

/**
 * The part to start loading into the spare player now, or null: the one after `index` once the
 * current part has `remaining` ms or less to go, unless it is already loaded (`loaded`).
 * @param {number} count
 * @param {number} index the part playing
 * @param {number | null} loaded the part the spare player holds, if any
 * @param {number} remaining ms left of the part playing
 * @returns {number | null}
 */
export function preloadPart(count, index, loaded, remaining) {
  const next = nextPart(count, index);
  return next !== null && next !== loaded && remaining <= PRELOAD_MS ? next : null;
}

/**
 * How long to wait (ms) before starting the next part so that it begins as the current one ends:
 * what is left of the part minus the start-up lead, never negative.
 * @param {number} remaining ms left of the part playing
 */
export const handoffDelay = (remaining) => Math.max(0, remaining - HANDOFF_LEAD_MS);

/**
 * The line beside the seek bar: "1:02 / 1:02:06".
 * @param {number[]} lengths
 * @param {number} position global ms
 */
export const progressText = (lengths, position) => clock(position) + " / " + clock(lengths.reduce((a, b) => a + b, 0));

/* ------------------------------------------------------------ answers in words */

/**
 * What a purge said it freed: the node's words (`freed_text`), the CLI's too.
 * @param {PurgeAnswer} a
 */
export const purgeText = (a) => "Purged: " + a.freed_text;

/**
 * The line under a binned row: what state it is in.
 * @param {ApiRecording} row
 */
export const binSub = (row) => [row.state === "purged" ? "audio purged: restoring copies it back from the card" : "in the bin", row.artist, row.recorded, row.length].filter(Boolean).join(" · ");
