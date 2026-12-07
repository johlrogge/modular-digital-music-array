// @ts-check
// What the Record panel decides, with no page: which input, rate and depth to offer, what the meters
// and the clock show of a session in progress, and what a refusal says. Pure (the host's formatter comes
// in as an argument): the panel (capturePanel.js) is the thin DOM view over it, captureApi.js the
// requests. The WORDS about a session (its status, how a session ended) are the capture source's own: it
// puts them in its answers as `lines` (capture_view, ADR-049 section 8), the same text the CLI prints, so
// nothing here words them. The shapes are capture_protocol's; tests/fixtures/*.json are read and written
// again by its Rust types (src/console_part.rs), so a field renamed there fails there and in
// `just console-js-test`. Tested in tests/captureLogic.test.js.

/**
 * @typedef {{ rates: number[], formats: string[] }} Offered
 * @typedef {{ name: string, description: string, channels: number, offered: Offered }} CaptureInput one entry of an `Inputs` answer
 * @typedef {{ rate: number, channels: number, bits: number }} StreamFormat
 * @typedef {{ verdict: "unknown" } | { verdict: "bit_exact", driver: string } | { verdict: "not_bit_exact", driver: string, graph_rate: number }} ClockVerdict
 * @typedef {{ state: "recording", session: string, device: string, format: StreamFormat, frames: number, part: number, parts: number, free: number, dropped_frames: number, peaks: number[], clips: number, clock: ClockVerdict }} Recording a session that runs (`CaptureStatus::Recording`, flat)
 * @typedef {{ session: string, device: string, format: StreamFormat, frames: number, parts: number, dropped_frames: number, clips: number, end: "requested" | "disk_full" | "device_lost" | "write_failed", ever_not_exact: boolean }} SessionSummary
 * @typedef {{ state: "idle", last: SessionSummary | null }} Idle
 * @typedef {Recording | Idle} CaptureStatus
 * @typedef {{ status: CaptureStatus, lines: string[] }} StatusAnswer `CaptureResponse::Status`: the status and the source's words for it
 * @typedef {{ summary: SessionSummary, lines: string[] }} StoppedAnswer `CaptureResponse::Stopped`: the session that ended and the words for it
 * @typedef {{ formatDuration: (seconds: number) => string }} Formatters the host's
 * @typedef {{ value: string, text: string }} Choice
 */

/** @param {number} n @param {string} word */
const plural = (n, word) => n + " " + word + (n === 1 ? "" : "s");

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

/** A rate as it is said: 44100 is "44.1 kHz". @param {number} hz */
export const rateText = (hz) => hz / 1000 + " kHz";

/** A depth as it is said. @param {number} bits */
export const depthText = (bits) => bits + "-bit";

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
 * What an input is called in the select: its description, and its channels.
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
 * What a start asks for: what was chosen, and only that; what is left on its default is left out.
 * @param {{ device: string | null, rate: string, bits: string }} chosen
 * @returns {{ device?: string, rate?: number, bits?: number }}
 */
export function startBody({ device, rate, bits }) {
  /** @type {{ device?: string, rate?: number, bits?: number }} */
  const body = {};
  if (device) body.device = device;
  if (rate) body.rate = Number(rate);
  if (bits) body.bits = Number(bits);
  return body;
}

/* ------------------------------------------------------------ a session in progress */

/** The quietest level a meter shows (dBFS): below it the bar is empty. */
export const METER_FLOOR_DB = -60;

/** A peak this close to full scale is about to clip (dBFS). */
export const HOT_DB = -1;

/**
 * A peak (linear, 1.0 is full scale) as dBFS; null for silence, which has no level. For the bar and
 * the hot mark only: the number the person reads is in the source's `lines`.
 * @param {number} peak
 * @returns {number | null}
 */
export const peakDb = (peak) => (peak > 0 ? 20 * Math.log10(peak) : null);

/** How full a meter bar is, in percent: the floor is empty, 0 dBFS is full. @param {number | null} db */
export const meterPercent = (db) => (db === null ? 0 : Math.round(Math.min(1, Math.max(0, 1 - db / METER_FLOOR_DB)) * 100));

/**
 * What a session in progress shows besides the source's words: the clock, a meter per channel (how
 * full, and whether it is about to clip) and whether to be warned (clips, lost frames, or a clock that
 * is not the input's).
 * @param {Recording} p
 * @param {Formatters} fmt
 */
export function recordingView(p, { formatDuration }) {
  return {
    elapsed: formatDuration(Math.floor((p.frames || 0) / p.format.rate)),
    meters: (p.peaks || []).map(peakDb).map((db, n) => ({ label: "ch" + (n + 1), percent: meterPercent(db), hot: db !== null && db >= HOT_DB })),
    warn: (p.clips || 0) > 0 || (p.dropped_frames || 0) > 0 || p.clock.verdict === "not_bit_exact",
  };
}

/**
 * How the follower reads a status: "progress" while it records, "done" once it does not (it was stopped, here or elsewhere).
 * @param {StatusAnswer} answer
 * @returns {"progress" | "done"}
 */
export const followKind = (answer) => (answer.status.state === "recording" ? "progress" : "done");

/* ------------------------------------------------------------ stop, and a session that ended */

/** The confirm of a stop, as `host.confirm` takes it. */
export const STOP_CONFIRM = { title: "Stop recording?", body: "The recording is kept up to now and ends here.", confirmLabel: "Stop" };

/** What it says once a session has ended. */
export const APPEARS_NOTE = "It will appear in the list below once the node has taken it in.";

/** What the panel says when it loses touch with a session that runs on the node. */
export const LOST_NOTE = "Lost touch with the node. The recording goes on there; reload to see how it goes.";

/**
 * What the panel says once a session is over: how it went, in the source's words, then that the list will have it.
 * @param {string[]} lines
 * @returns {string[]}
 */
export const stoppedLines = (lines) => [...lines, APPEARS_NOTE];

/* ------------------------------------------------------------ refusals */

/**
 * The words of the refusals of the capture source, by the `kind` of its `CaptureError` (the refusal's
 * `detail`); the node's own sentence where it has the numbers. null for any other failure.
 * @param {{ kind?: string, message?: string, detail?: Record<string, any> } | null | undefined} e
 * @returns {string | null}
 */
export function refusalText(e) {
  const tag = e && e.detail ? e.detail.kind : undefined;
  switch (tag) {
    case "already_recording":
      return "A recording is already running on the node.";
    case "not_recording":
      return "Nothing is recording any more.";
    case "no_input":
      return "The node has no input to record from. Connect the recorder by USB and try again.";
    case "several_inputs":
      return "The node has several inputs: choose one.";
    case "no_such_input":
      return "That input is gone. Choose another.";
    case "unsupported_format":
    case "not_enough_space":
    case "sink_at_other_rate":
      return (e && e.message) || null;
    default:
      return null;
  }
}
