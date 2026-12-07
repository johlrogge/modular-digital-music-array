// @ts-check
// The Record panel's conversation with the capture source, through the host (ADR-049 sections 6 and 7):
// the typed requests (`SourceRequest::Capture`), the reading of the answers, and the words of a refusal.
// The host is injected, so a test passes a fake one. What the answers mean is captureLogic.js.
import { refusalText, startBody } from "./captureLogic.js";

/** @typedef {import("../../mdma-console/types/host.d.ts").Host} Host */
/** @typedef {import("./captureLogic.js").StatusAnswer} StatusAnswer */
/** @typedef {import("./captureLogic.js").StoppedAnswer} StoppedAnswer */
/** @typedef {import("./captureLogic.js").CaptureInput} CaptureInput */

/** How long the console may wait for a start (the stream must run) or a stop (the writer is flushed), in ms. */
export const SESSION_WAIT_MS = 15000;

export const statusRequest = () => ({ type: "Capture", op: "Status" });
export const inputsRequest = () => ({ type: "Capture", op: "Inputs" });
export const stopRequest = () => ({ type: "Capture", op: "Stop" });
/** @param {{ device?: string, rate?: number, bits?: number }} body what was chosen; the rest is the node's default */
export const startRequest = (body) => ({ type: "Capture", op: "Start", ...body });

/**
 * The payload of an answer of the source, `{ type: "Capture", data: { op, ... } }`.
 * @param {any} answer
 * @param {string} op
 */
function dataOf(answer, op) {
  if (!answer || answer.type !== "Capture" || !answer.data || answer.data.op !== op) throw new Error("The node's answer was not the one asked for.");
  return answer.data;
}

/**
 * A status answer: the status and the source's words for it (none from a source that has not got them).
 * @param {any} answer
 * @returns {StatusAnswer}
 */
function statusOf(answer) {
  const data = dataOf(answer, "Status");
  return { status: data.status, lines: Array.isArray(data.lines) ? data.lines : [] };
}

/**
 * How the capture goes now.
 * @param {Host} host
 * @returns {Promise<StatusAnswer>}
 */
export async function loadStatus(host) {
  return statusOf(await host.request(statusRequest()));
}

/**
 * The inputs the node can record.
 * @param {Host} host
 * @returns {Promise<CaptureInput[]>}
 */
export async function loadInputs(host) {
  const inputs = dataOf(await host.request(inputsRequest()), "Inputs").inputs;
  if (!Array.isArray(inputs)) throw new Error("The node's list of inputs could not be read.");
  return inputs;
}

/**
 * Start a session with what was chosen. Resolves with the status (recording).
 * @param {Host} host
 * @param {{ device: string | null, rate: string, bits: string }} chosen
 * @returns {Promise<StatusAnswer>}
 */
export async function startSession(host, chosen) {
  return statusOf(await host.request(startRequest(startBody(chosen)), { waitMs: SESSION_WAIT_MS }));
}

/**
 * End the session. Resolves with the session that ended and the source's words for it.
 * @param {Host} host
 * @returns {Promise<StoppedAnswer>}
 */
export async function stopSession(host) {
  const data = dataOf(await host.request(stopRequest(), { waitMs: SESSION_WAIT_MS }), "Stopped");
  return { summary: data.summary, lines: Array.isArray(data.lines) ? data.lines : [] };
}

/**
 * Why a start was refused or failed, in words.
 * @param {Host} host
 * @param {any} e
 */
export const startText = (host, e) => refusalText(e) || host.failure("start recording", e);

/**
 * Why a stop was refused or failed, in words.
 * @param {Host} host
 * @param {any} e
 */
export const stopText = (host, e) => refusalText(e) || host.failure("stop recording", e);
