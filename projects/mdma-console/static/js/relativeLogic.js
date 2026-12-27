// Relative filters in the workbench library (ADR-062 section 3), as pure rules (ADR-040 section 4). No
// page, no network, no timers: narrow.js builds the request from these and draws the chips, workbench.js
// supplies the cursor.
//
// A relative filter is written without its centre ("+-5", "+-1"): the server takes the centre from the
// neighbours of the cursor (`near`) and answers with what it resolved to (`resolved`). Writing the
// centreless strings is all the browser does with the grammar; the midpoint, the percent and the key query
// are the server's. The golden fixture components/library_search/tests/fixtures/centreless.json pins the
// strings, and tests-js/fixtures/resolved_responses.json the chips read from `resolved`.
import { BPM_DEFAULT_TOLERANCE, FROM_CURSOR, anyFromCursor, bpmFromCursor, keyFromCursor, reachSuffix, reachLabel, filterGroups } from "./logic.js";
import { neighbours } from "./cursorLogic.js";

/** @typedef {Record<string, any>} Filters */
/** @typedef {import("../../types/api.d.ts").ApiResolved} Resolved */
/** @typedef {{ before: string | null, after: string | null }} Sides */
/** @typedef {{ dimension: "bpm" | "key", text: string, dropped: boolean }} RelativeChip */
/** @typedef {{ status: string, hash?: string, token?: string }} Entry */

/**
 * The tolerance of the tempo filter of `f`, as typed: a blank one is the default.
 * @param {Filters} f
 */
export const toleranceOf = (f) => String(f.bt ?? "").trim() || BPM_DEFAULT_TOLERANCE;

/**
 * The centreless `bpm` param of `f`: "+-5", "+-2%".
 * @param {Filters} f
 */
export const relativeBpm = (f) => "+-" + toleranceOf(f) + (f.bu === "%" ? "%" : "");

/**
 * The centreless `key` param of `f`: the reach of the sheet without its centre, "+-1", "+-2d,+7"; no
 * steps is "+-0" (never empty: the key alone).
 * @param {Filters} f
 */
export const relativeKey = (f) => (f.steps ? reachSuffix(f.steps, f.shape, f.jump) : "+-0" + reachSuffix(0, f.shape, f.jump));

/** Which neighbour of the cursor counts for the relative filters (#214). */
export const BOTH = "both";
export const BEFORE = "before";
export const AFTER = "after";
/** The sides as the sheet offers them: [value, label]. @type {readonly (readonly [string, string])[]} */
export const SIDES = [[BOTH, "Both"], [BEFORE, "Track before"], [AFTER, "Track after"]];

/**
 * The side choice of `f`: "both" unless it is "before" or "after".
 * @param {Filters} f
 */
export const sideOf = (f) => (f.side === BEFORE || f.side === AFTER ? f.side : BOTH);

/**
 * How a chip names the chosen side, " around the track before"; nothing for both.
 * @param {Filters} f
 */
const aroundText = (f) => (sideOf(f) === BOTH ? "" : " around the track " + sideOf(f));

/** What a `near` entry is prefixed with when the playlist line did not resolve: the neighbour counts as having neither BPM nor key. */
export const UNRESOLVED = "unresolved:";

/**
 * What the server is told an entry is called in a `near`: its hash, or `unresolved:` and the token of a line
 * that did not resolve (unknown, ambiguous, purged: it has neither BPM nor key, ADR-062 section 3.5, so the
 * server does not look it up).
 * @param {Entry} entry
 * @returns {string}
 */
const nameOf = (entry) => (entry.status === "Track" ? /** @type {string} */ (entry.hash) : UNRESOLVED + entry.token);

/**
 * The neighbours of the cursor's `gap` in the full playlist by side, to say which one a dropped dimension
 * is about, and what `near` is made of.
 * @param {Entry[]} entries
 * @param {number} gap
 * @returns {Sides}
 */
export function sidesOf(entries, gap, side = BOTH) {
  const { before, after } = neighbours(gap, entries);
  return {
    before: before && side !== AFTER ? nameOf(before) : null,
    after: after && side !== BEFORE ? nameOf(after) : null,
  };
}

/**
 * The neighbours as `near` hashes: the entry before, then the one after, whichever exist and are counted
 * (none for an empty playlist, or when the chosen side does not exist).
 * @param {Entry[]} entries
 * @param {number} gap
 * @param {string} [side] which neighbour counts: "both" (default), "before" or "after"
 * @returns {string[]}
 */
export function nearHashes(entries, gap, side = BOTH) {
  const { before, after } = sidesOf(entries, gap, side);
  return [before, after].filter((n) => n !== null);
}

/**
 * The neighbours as one string: what a request was asked with, to see whether the cursor has moved to
 * other neighbours.
 * @param {Entry[]} entries
 * @param {number} gap
 * @param {string} [side]
 */
export const nearKey = (entries, gap, side = BOTH) => nearHashes(entries, gap, side).join(",");

/**
 * Whether the library pane must ask again: a filter takes its centre from the cursor and the neighbours
 * that count (by the side choice of `f`) are not the ones `asked` (a nearKey, null before the first ask).
 * @param {Filters} f
 * @param {Entry[]} entries
 * @param {number} gap
 * @param {string | null} asked
 */
export const shouldRequery = (f, entries, gap, asked) => anyFromCursor(f) && nearKey(entries, gap, sideOf(f)) !== asked;

/**
 * The query params of the relative filters of `f` for `near`, as [name, value] pairs; none when nothing
 * is relative, and then no `near` either (the server answers `resolved` exactly when `near` is sent).
 * Build the query string from them with URLSearchParams: a raw "+" would read as a space.
 * @param {Filters} f
 * @param {string[]} near
 * @returns {[string, string][]}
 */
export function relativeParams(f, near) {
  /** @type {[string, string][]} */
  const params = [];
  if (bpmFromCursor(f)) params.push(["bpm", relativeBpm(f)]);
  if (keyFromCursor(f)) params.push(["key", relativeKey(f)]);
  if (anyFromCursor(f)) params.push(["near", near.join(",")]);
  return params;
}

/**
 * `f` set to take the centre of `dimension` ("bpm" or "key") from the cursor, with a usable default: a
 * blank tempo tolerance becomes the default one, and a key reach of none becomes one step (the key alone
 * is rarely wanted), remembered in `stepsBumped` so that going back to Fixed undoes it. The fixed
 * centre (`bc`, `key`) is kept. Returns the same object.
 * @param {Filters} f
 * @param {"bpm" | "key"} dimension
 */
export function cursorSettings(f, dimension) {
  if (dimension === "bpm") {
    f.bmode = FROM_CURSOR;
    f.bt = toleranceOf(f);
  } else {
    f.kmode = FROM_CURSOR;
    // Only a default: never once steps were chosen (Off included), and not over a power jump alone.
    if (!f.steps && !f.stepsChosen && !f.jump) {
      f.steps = 1;
      f.stepsBumped = true;
    }
  }
  return f;
}

/**
 * The user picked a steps value (Off included): it is theirs, so cursorSettings never overrides it.
 * Returns the same object.
 * @param {Filters} f
 * @param {number} steps
 */
export function chooseSteps(f, steps) {
  f.steps = steps;
  f.stepsBumped = false;
  f.stepsChosen = true;
  return f;
}

/**
 * What the key wheel of the sheet shows while the key takes its centre from the cursor: the key query
 * to ask /api/keys?reach= for (the centres the server resolved, each with the sheet's current reach,
 * joined by `&` so only keys mixing with every neighbour show: strings are joined, never worked out),
 * those centres to mark, and, when the key was dropped, why. Nothing when the key is not from the cursor.
 * @param {Filters} f
 * @param {Resolved | null | undefined} resolved the last answer's `resolved`
 * @param {Sides} sides
 * @returns {{ query: string | null, centres: string[], note: string | null } | null}
 */
export function keyPreview(f, resolved, sides) {
  if (!keyFromCursor(f)) return null;
  if (!resolved || !resolved.key) {
    return { query: null, centres: [], note: resolved ? droppedText("key", resolved.dropped, sides, sideOf(f)) : null };
  }
  const centres = keyOperands(resolved.key).map((o) => o.centre);
  return { query: centres.map((c) => c + relativeKey(f)).join("&"), centres, note: null };
}

/**
 * `f` set back to a fixed `dimension`: its fixed centre is as it was, and a step that
 * cursorSettings added is taken back. Returns the same object.
 * @param {Filters} f
 * @param {"bpm" | "key"} dimension
 */
export function fixedSettings(f, dimension) {
  if (dimension === "bpm") {
    f.bmode = "fixed";
  } else {
    f.kmode = "fixed";
    if (f.stepsBumped) f.steps = 0;
    f.stepsBumped = false;
  }
  return f;
}

/**
 * Removing the chip of a relative `dimension` removes the filter: it is not a toggle back to the fixed
 * value kept behind it (the sheet's Fixed button is that), so the fixed centre goes too. Returns the same
 * object.
 * @param {Filters} f
 * @param {"bpm" | "key"} dimension
 */
export function clearRelative(f, dimension) {
  if (dimension === "bpm") {
    Object.assign(f, { bmode: "fixed", bc: "", braw: "", bt: BPM_DEFAULT_TOLERANCE, bu: "bpm" });
  } else {
    Object.assign(f, { kmode: "fixed", key: "", steps: 0, shape: "straight", jump: false, stepsBumped: false, stepsChosen: false });
  }
  return f;
}

/* ============================================================ reading `resolved` */

const MINUS = "−";

/**
 * A BPM window as the server writes it ("126.505+-5", "128+3", "128-3") for people: "126.505 ±5 BPM".
 * @param {string} window
 */
function bpmWindowText(window) {
  const m = /^([\d.]+)(\+-|\+|-)([\d.]+)$/.exec(window);
  if (!m) return window + " BPM";
  const sign = m[2] === "+-" ? "±" : m[2] === "+" ? "+" : MINUS;
  return m[1] + " " + sign + m[3] + " BPM";
}

/**
 * A reach as the server writes it after a centre ("+-1", "+-2d,+7", ",+7", "") as what the sheet
 * keeps: { steps, shape, jump }; null for a one-way reach ("+2") the sheet never writes.
 * @param {string} reach
 * @returns {{ steps: number, shape: string, jump: boolean } | null}
 */
function reachParts(reach) {
  const [head, ...jumps] = reach.split(",");
  const jump = jumps.length > 0;
  if (head === "") return { steps: 0, shape: "straight", jump };
  const m = /^(?:\+-|±)(\d+)(d?)$/.exec(head);
  return m ? { steps: Number(m[1]), shape: m[2] ? "any" : "straight", jump } : null;
}

/**
 * A resolved reach for people, worded as a fixed key's chip is (logic.js reachLabel); the key alone is
 * "exact key".
 * @param {string} reach
 */
function reachText(reach) {
  const p = reachParts(reach);
  return p ? reachLabel(p.steps, p.shape, p.jump) || "exact key" : reach;
}

/**
 * The operands of a resolved key query ("8A+-1&9A+-1", "8A&9A", "8A,+7") as { centre, reach } ("8A", "+-1"):
 * the centre ends at the first sign or comma.
 * @param {string} key
 */
function keyOperands(key) {
  return key.split("&").map((op) => {
    const m = /^([^+,\-±]+)(.*)$/.exec(op);
    return { centre: m ? m[1] : op, reach: m ? m[2] : "" };
  });
}

/**
 * Where a dropped dimension's track is, in words.
 * @param {string | null} track
 * @param {Sides} sides
 */
function whereText(track, sides) {
  if (track !== null && track === sides.before) return "the track before";
  if (track !== null && track === sides.after) return "the track after";
  return "a neighbouring track";
}

/** @type {Record<"bpm" | "key", string>} */
const NAMES = { bpm: "BPM", key: "Key" };

/**
 * Why a dimension did not filter, from the dropped entries of `resolved` that are about it.
 * @param {"bpm" | "key"} dimension
 * @param {{ dimension: string, reason: string, track: string | null }[]} dropped
 * @param {Sides} sides
 * @param {string} [side] the side choice: with one chosen, a missing neighbour is named
 * @returns {string | null}
 */
function droppedText(dimension, dropped, sides, side = BOTH) {
  const none = side === BOTH ? "no tracks next to the cursor" : "no track " + side + " the cursor";
  const why = dropped
    .filter((d) => d.dimension === dimension)
    .map((d) => (d.reason === "no_reference_tracks" ? none : "no " + (dimension === "bpm" ? "BPM" : "key") + " on " + whereText(d.track, sides)));
  return why.length ? NAMES[dimension] + " dropped: " + why.join(" and ") : null;
}

/**
 * The chips of the relative filters of `f`, read from the server's `resolved` (null before the answer,
 * then what was asked for): the real window ("126.505 ±5 BPM", "8A ±1 & 9A ±1"), or that the dimension
 * was dropped and why ("BPM dropped: no BPM on the track before"). `sides` names the neighbours.
 * @param {Filters} f
 * @param {Resolved | null | undefined} resolved
 * @param {Sides} sides
 * @returns {RelativeChip[]}
 */
export function relativeChips(f, resolved, sides) {
  /** @type {RelativeChip[]} */
  const chips = [];
  const around = aroundText(f);
  if (bpmFromCursor(f)) {
    const dropped = resolved && droppedText("bpm", resolved.dropped, sides, sideOf(f));
    const text = resolved && resolved.bpm ? bpmWindowText(resolved.bpm) + around : dropped || "Tempo from cursor ±" + toleranceOf(f) + (f.bu === "%" ? "%" : " BPM") + around;
    chips.push({ dimension: "bpm", text, dropped: !!dropped && !(resolved && resolved.bpm) });
  }
  if (keyFromCursor(f)) {
    const dropped = resolved && droppedText("key", resolved.dropped, sides, sideOf(f));
    const text = resolved && resolved.key
      ? keyOperands(resolved.key).map((o) => o.centre + " " + reachText(o.reach)).join(" & ") + around
      : dropped || "Key from cursor " + reachText(relativeKey(f)) + around;
    chips.push({ dimension: "key", text, dropped: !!dropped && !(resolved && resolved.key) });
  }
  return chips;
}

/**
 * The line for filters that leave nothing while the key takes its centre from the cursor: which keys were
 * asked to mix with. The reach is blamed alone only when the key is the only active filter and there is no
 * search text; otherwise the line says the other filters matter too. The reach is never widened for the DJ.
 * Null when the key is not relative or was dropped.
 * @param {Filters} f
 * @param {Resolved | null | undefined} resolved
 * @param {string} [text] the search text
 * @returns {string | null}
 */
export function emptyHint(f, resolved, text = "") {
  if (!keyFromCursor(f) || !resolved || !resolved.key) return null;
  const ops = keyOperands(resolved.key);
  const keys = ops.length > 1 ? "both " + ops.map((o) => o.centre).join(" and ") : ops[0].centre;
  const mix = "No tracks mix with " + keys + " at " + reachText(ops[0].reach);
  const alone = filterGroups(f) === 1 && !String(text || "").trim();
  return alone ? mix + "; widen the key reach." : mix + " and match your other filters; widen the key reach or loosen a filter.";
}
