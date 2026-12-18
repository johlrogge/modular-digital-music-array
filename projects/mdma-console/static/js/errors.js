// @ts-check
// How a failed request is told. Pure: it reads the `status` and `body` of core.js's ApiError (status 0:
// the network failed) and nothing else, so every view says the same thing for the same failure.

/** @typedef {{ status: number, body?: any, message?: string }} Failure core.js's ApiError, or anything shaped like it. */

/**
 * The class of a failure: network, gone, conflict, refused, unavailable, server, or other.
 * @param {Failure | null | undefined} e
 */
export function classify(e) {
  const s = e && typeof e.status === "number" ? e.status : -1;
  if (s === 0) return "network";
  if (s === 404 || s === 410) return "gone";
  if (s === 409) return "conflict";
  if (s === 400 || s === 403) return "refused";
  if (s === 503) return "unavailable";
  return s >= 500 ? "server" : "other";
}

/** @param {Failure | null | undefined} e */
export const isNetwork = (e) => classify(e) === "network";
/** @param {Failure | null | undefined} e */
export const isGone = (e) => classify(e) === "gone";
/** @param {Failure | null | undefined} e */
export const isConflict = (e) => classify(e) === "conflict";
/**
 * The node did not answer, or could not: a reason to show the player as offline.
 * @param {Failure | null | undefined} e
 */
export const isDown = (e) => ["network", "unavailable", "server"].includes(classify(e));

/**
 * The sentence the node itself sent with the failure, or null.
 * @param {Failure | null | undefined} e
 */
export const nodeSaid = (e) => (e && e.body && typeof e.body.error === "string" && e.body.error) || null;

/**
 * The playlist a 409 carries as it is now (ADR-027 §5.1), or null.
 * @param {Failure | null | undefined} e
 */
export const conflictCurrent = (e) => (e && isConflict(e) && e.body && e.body.current) || null;

/** @type {Record<string, string>} */
const WORDING = {
  network: "The node did not answer.",
  gone: "That is no longer there.",
  conflict: "That changed elsewhere. Try again.",
  unavailable: "The node can't do that right now. Try again in a moment.",
};
// These say what the node said when it said anything.
/** @type {Record<string, string>} */
const FALLBACK = { refused: "The node refused that.", server: "The node hit a problem. Try again in a moment." };

/**
 * Why a request failed, in words for the user.
 * @param {Failure | null | undefined} e
 */
export function reason(e) {
  const kind = classify(e);
  return WORDING[kind] || nodeSaid(e) || FALLBACK[kind] || (e && e.message) || "Something went wrong.";
}

/**
 * What the node said about the failure in its own words, else the wording of its class (never the client's "offline").
 * @param {Failure | null | undefined} e
 */
export const nodeWords =(e) => (isNetwork(e) ? reason(e) : nodeSaid(e) || reason(e));

/**
 * The parsed body of an answer's `text`: "" is null, JSON is parsed. Text that is no JSON is the body
 * `{ error: text }` of a failed answer (`ok` false: a proxy's page, a plain-text refusal), and
 * undefined for a successful one: the caller says it could not be read.
 * @param {string} text
 * @param {boolean} ok whether the status was 2xx
 * @returns {any}
 */
export function parseBody(text, ok) {
  try {
    return text ? JSON.parse(text) : null;
  } catch {
    return ok ? undefined : { error: text };
  }
}

/** What the node's answer says when a 2xx body is no JSON (a proxy's page, a cut-off answer). */
export const UNREADABLE = "The node's answer could not be read.";

/**
 * An answer as a result: `{ ok: true, body }` for a 2xx whose body reads, else `{ ok: false, status,
 * body }` for core.js to throw as an ApiError: the failed answer's own body, or for a 2xx that is
 * no JSON the `UNREADABLE` refusal (a good answer nobody can read is not a success).
 * @param {number} status
 * @param {boolean} ok whether the status was 2xx
 * @param {string} text the body
 * @returns {{ ok: true, body: any } | { ok: false, status: number, body: any }}
 */
export function answerOf(status, ok, text) {
  const body = parseBody(text, ok);
  if (body === undefined) return { ok: false, status, body: { error: UNREADABLE } };
  return ok ? { ok: true, body } : { ok: false, status, body };
}

/**
 * "Couldn't <what>: <why>", or the sentence of the call's own for the status (`own`: { status: sentence }).
 * @param {string} what
 * @param {Failure | null | undefined} e
 * @param {Record<number, string>} [own]
 */
export const failure = (what, e, own = {}) => (e && own[e.status]) || "Couldn't " + what + ": " + reason(e);
