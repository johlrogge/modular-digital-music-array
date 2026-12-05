// @ts-check
// What the Record panel decides and says, with no page: which input, rate and depth to offer, how a
// session in progress reads (the meters, the clock verdict), what a refusal says, and when the
// list below has the recording. Pure: capture.js is the thin DOM view over it. The node words the
// session itself (api/capture.rs, recordings_view); this file words what only the page knows.
// Tested in tests-js/capture.test.js.
import { failure } from "./errors.js";
import { refusalsFrom } from "./destructive.js";
import { plural } from "./format.js";
import { clock } from "./recordingsLogic.js";

/**
 * @typedef {import("../../types/api.d.ts").CaptureInput} CaptureInput
 * @typedef {import("../../types/api.d.ts").CaptureReply} CaptureReply
 * @typedef {import("../../types/api.d.ts").CaptureStartBody} CaptureStartBody
 * @typedef {import("./errors.js").Failure} Failure
 */

/* ------------------------------------------------------------ the plugin */

/** The 503 `reason` of a node with no capture source. */
export const NO_SOURCE_REASON = "no_capture_source";

/** The panel's note for a node that has no capture plugin: [title, hint]. */
export const NOT_INSTALLED = ["Recording plugin not installed", "Install the mdma-capture add-on under Settings, Updates, Optional plugins, then come back to record."];

/**
 * Whether a failure says the node has no capture source (not installed, or not running).
 * @param {Failure | null | undefined} e
 */
export const isNotInstalled = (e) => !!e && e.status === 503 && !!e.body && e.body.reason === NO_SOURCE_REASON;

/* ------------------------------------------------------------ inputs and formats */

/** The depth of a recorded file, by the sample format a device offers (formats that cannot be recorded are not here). */
const DEPTH_OF = /** @type {Record<string, number>} */ ({ s16le: 16, s24le: 24, s24_32le: 24, s32le: 32 });

/**
 * The input to have chosen: `current` while the node still lists it, else the first.
 * @param {CaptureInput[]} inputs
 * @param {string | null} [current]
 * @returns {string | null}
 */
export function chooseInput(inputs, current = null) {
  if (current && inputs.some((i) => i.name === current)) return current;
  return inputs.length ? inputs[0].name : null;
}

/**
 * The depths (bits) an input can be recorded at, ascending.
 * @param {CaptureInput} input
 * @returns {number[]}
 */
export const depthsOf = (input) => [...new Set(input.offered.formats.map((f) => DEPTH_OF[f]).filter(Boolean))].sort((a, b) => a - b);

/**
 * The rates (Hz) an input offers, ascending.
 * @param {CaptureInput} input
 * @returns {number[]}
 */
export const ratesOf = (input) => [...new Set(input.offered.rates)].sort((a, b) => a - b);

/**
 * A rate as it is said: 44100 is "44.1 kHz".
 * @param {number} hz
 */
export const rateText = (hz) => hz / 1000 + " kHz";

/**
 * A depth as it is said.
 * @param {number} bits
 */
export const depthText = (bits) => bits + "-bit";

/** @typedef {{ value: string, text: string }} Choice */

/**
 * The rates to choose from: the node's own pick first, then what the input offers.
 * @param {CaptureInput | null | undefined} input
 * @returns {Choice[]}
 */
export const rateChoices = (input) => [{ value: "", text: "Default" }, ...(input ? ratesOf(input) : []).map((hz) => ({ value: String(hz), text: rateText(hz) }))];

/**
 * The depths to choose from: the node's own pick first, then what the input can be recorded at.
 * @param {CaptureInput | null | undefined} input
 * @returns {Choice[]}
 */
export const depthChoices = (input) => [{ value: "", text: "Default" }, ...(input ? depthsOf(input) : []).map((bits) => ({ value: String(bits), text: depthText(bits) }))];

/**
 * What an input is called in the select: its description, and what it is for the node.
 * @param {CaptureInput} input
 */
export const inputText = (input) => (input.description || input.name) + " (" + plural(input.channels, "channel") + ")";

/**
 * The choice `current` stays on while the new input still offers it, else the default ("").
 * @param {Choice[]} choices
 * @param {string} current
 */
export const keepChoice = (choices, current) => (choices.some((c) => c.value === current) ? current : "");

/**
 * The body of a start: what was chosen, and only that; what is left on its default is left out.
 * @param {{ device: string | null, rate: string, bits: string }} chosen
 * @returns {CaptureStartBody}
 */
export function startBody({ device, rate, bits }) {
  /** @type {CaptureStartBody} */
  const body = {};
  if (device) body.device = device;
  if (rate) body.rate = Number(rate);
  if (bits) body.bits = Number(bits);
  return body;
}

/* ------------------------------------------------------------ a session in progress */

/** The quietest level a meter shows (dBFS): below it the bar is empty. */
export const METER_FLOOR_DB = -60;

/**
 * A peak as the meter says it: "-6.0 dBFS", or "silent" for a channel that has had no signal.
 * @param {number | null} db
 */
export const peakText = (db) => (db === null ? "silent" : db.toFixed(1) + " dBFS");

/**
 * How full a meter bar is, in percent: the floor is empty, 0 dBFS is full.
 * @param {number | null} db
 */
export const meterPercent = (db) => (db === null ? 0 : Math.round(Math.min(1, Math.max(0, 1 - db / METER_FLOOR_DB)) * 100));

/** A peak this close to full scale is about to clip (dBFS). */
export const HOT_DB = -1;

/**
 * Free space as it is said (decimal units, like the node's).
 * @param {number} bytes
 */
export function bytesText(bytes) {
  const units = ["B", "kB", "MB", "GB", "TB"];
  let n = bytes;
  let i = 0;
  while (n >= 1000 && i < units.length - 1) {
    n /= 1000;
    i++;
  }
  return (i ? n.toFixed(1) : String(n)) + " " + units[i];
}

/**
 * The bit-exact line the node words (its `lines`), without the indent; `null` when it has none.
 * @param {string[]} lines
 */
export const verdictLine = (lines) => (lines.find((l) => l.trim().startsWith("bit-exact:")) || "").trim() || null;

/**
 * What a session in progress shows: the elapsed time, the part, the space, a meter per channel, the
 * clips, the clock verdict, and what to be warned of (`warn`: clips, drops, or a clock that is not the input's).
 * @param {CaptureReply} view
 */
export function recordingView(view) {
  const peaks = view.peaks_dbfs || [];
  const parts = Math.max(view.parts || 0, view.part || 0);
  const clips = view.clips || 0;
  const dropped = view.dropped_frames || 0;
  return {
    elapsed: clock((view.elapsed_seconds || 0) * 1000),
    part: view.part ? "part " + view.part + " of " + parts : null,
    free: view.free_bytes === null ? null : bytesText(view.free_bytes) + " free",
    meters: peaks.map((db, n) => ({ label: "ch" + (n + 1), text: peakText(db), percent: meterPercent(db), hot: db !== null && db >= HOT_DB })),
    clips: plural(clips, "clip"),
    clipped: clips > 0,
    dropped: dropped > 0 ? plural(dropped, "dropped frame") : null,
    verdict: verdictLine(view.lines || []),
    notExact: view.bit_exact === false,
  };
}

/**
 * How the follower reads a status: "progress" while it records, "done" once it does not (it was stopped, here or elsewhere).
 * @param {CaptureReply} view
 * @returns {"progress" | "done"}
 */
export const followKind = (view) => (view.state === "recording" ? "progress" : "done");

/* ------------------------------------------------------------ stop */

/** The confirm of a stop: [title, text, ok]. */
export const STOP_CONFIRM = ["Stop recording?", "The recording is kept up to now and ends here.", "Stop"];

/** What it says once a session has ended. */
export const APPEARS_NOTE = "It will appear in the list below once the node has taken it in.";

/** What the panel says when it loses touch with a session that runs on the node. */
export const LOST_NOTE = "Lost touch with the node. The recording goes on there; reload to see how it goes.";

/**
 * The lines of the session that ended, as the node words them: the stop's `last`, or, for a status
 * that found the session over (it ran out of disk, or was stopped elsewhere), what follows "Last session:".
 * @param {CaptureReply} reply
 * @returns {string[]}
 */
export function endedLines(reply) {
  const own = reply.last || (reply.lines.includes("Last session:") ? reply.lines.slice(reply.lines.indexOf("Last session:") + 1) : []);
  return own.map((l) => l.trim());
}

/**
 * What the panel says once a session is over: how it went, then that the list will have it.
 * @param {CaptureReply} reply
 * @returns {string[]}
 */
export const stoppedLines = (reply) => [...endedLines(reply), APPEARS_NOTE];

/* ------------------------------------------------------------ the list below */

/** How often the list is read while the stopped recording is awaited (ms). */
export const LIST_POLL_MS = 5000;

/** How long the list is awaited before the page stops asking (ms). */
export const LIST_GIVE_UP_MS = 180000;

/**
 * Whether the list has taken the recording in: it is longer than it was when the session stopped.
 * @param {number} before how many recordings the list had then
 * @param {unknown[]} list
 */
export const hasAppeared = (before, list) => list.length > before;

/**
 * Whether to stop asking for the list.
 * @param {{ elapsed: number }} t
 */
export const listGiveUp = ({ elapsed }) => elapsed >= LIST_GIVE_UP_MS;

/* ------------------------------------------------------------ refusals */

/** The words of the refusals of the capture routes, by `reason`; the node's own sentence where it has the numbers. */
export const REFUSALS = refusalsFrom({
  already_recording: () => "A recording is already running on the node.",
  not_recording: () => "Nothing is recording any more.",
  no_input: () => "The node has no input to record from. Connect the recorder by USB and try again.",
  several_inputs: () => "The node has several inputs: choose one.",
  no_such_input: () => "That input is gone. Choose another.",
  unsupported_format: (body) => body.error,
  not_enough_space: (body) => body.error,
  sink_at_other_rate: (body) => body.error,
});

/**
 * Why a start was refused or failed, in words.
 * @param {Failure} e
 */
export const startText = (e) => REFUSALS(e) || failure("start recording", e);

/**
 * Why a stop was refused or failed, in words.
 * @param {Failure} e
 */
export const stopText = (e) => REFUSALS(e) || failure("stop recording", e);
