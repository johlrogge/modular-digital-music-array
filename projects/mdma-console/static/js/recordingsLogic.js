// @ts-check
// What the recordings pages decide and say, with no page: which preset to offer, how an export or a
// restore job reads against what was asked, the refusals of the bin routes in words, and the lines
// of a row. Pure: recordings.js is the thin DOM view over it. Tested in tests-js/recordings.test.js.
import { failure, isConflict } from "./errors.js";
import { refusalsFrom } from "./destructive.js";
import { plural } from "./format.js";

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

/** The sentences of a restore request's own failures, by status. */
export const RESTORE_OWN = { 404: "That recording is no longer in the bin" };

/** What a refused restore says when the node refused it with no reason we know. */
export const RESTORE_REFUSED = "The node could not restore that recording right now.";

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
 * How an export's status reads against the preset `asked`: "lost" when the slot holds another
 * preset's render (or one the CLI asked for); "done" with the download once it is finished;
 * "failed" for a render that failed or was stopped; else "progress" with the node's line.
 * @param {ExportStatus | null | undefined} status
 * @param {string} asked
 * @returns {JobView}
 */
export function exportView(status, asked) {
  if (!status || status.preset !== asked) return { kind: "lost", text: EXPORT_REPLACED };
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
export const EMPTY_BIN = ["The bin is empty", "Recordings you delete wait here until you purge them."];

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

/* ------------------------------------------------------------ answers in words */

/**
 * What a purge said it freed: the node's words (`freed_text`), the CLI's too.
 * @param {PurgeAnswer} a
 */
export const purgeText = (a) => "Purged: " + a.freed_text;

/**
 * @param {EmptyAnswer} a
 */
export const emptyText = (a) => "Bin emptied: " + plural(a.recordings, "recording") + " purged, " + a.freed_text;

/**
 * The line under a binned row: what state it is in.
 * @param {ApiRecording} row
 */
export const binSub = (row) => [row.state === "purged" ? "audio purged: restoring copies it back from the card" : "in the bin", row.artist, row.recorded, row.length].filter(Boolean).join(" · ");

/**
 * Whether a failure is a 409 the table does not explain (the restore reports it as "taken").
 * @param {Failure} e
 */
export const unexplainedConflict = (e) => isConflict(e) && !REFUSALS(e);
