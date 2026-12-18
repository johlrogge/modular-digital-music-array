// Who gets a key while the editor is open, and what the editor does with it (ADR-067 section 9). Nothing here
// touches the page. The editor listens in the capture phase only while it is open and asks keyRoute about every
// keydown, so no page handler (player.js, lists.js rowNav, timeline.js) sees a key. Two questions are kept apart:
// whether a key reaches the page (never, while the editor is open) and whether its default action is taken
// (only for a key the editor acts on: it calls preventDefault, notably for ', which would open Firefox's
// quick find). Tab, a control's Enter and Space, and the browser's own shortcuts keep their defaults. Match on
// e.key, never e.code: the keys the ADR keeps off [ ] { } \ | ~ and backtick are the ones a Swedish layout types
// with AltGr. The keys that move are one table (KEYMAP); the help lists the same table.
import { altGr, typedKey } from "./keys.js";

/**
 * The keymap, once: the editor's reducer reads it and the help is drawn from it. A row without an `effect` is only
 * documented (its keys are handled by the reducer's own rules).
 * `label` names the keys in the help when they do not show (Space).
 * @type {{ keys: string[], label?: string, text: string, effect?: string | { move: string, dir: number } }[]}
 */
export const KEYMAP = [
  { keys: ["j"], text: "Beat back", effect: { move: "beat", dir: -1 } },
  { keys: ["k"], text: "Beat forward", effect: { move: "beat", dir: 1 } },
  { keys: ["J"], text: "Bar back", effect: { move: "bar", dir: -1 } },
  { keys: ["K"], text: "Bar forward", effect: { move: "bar", dir: 1 } },
  { keys: ["h"], text: "Phrase back", effect: { move: "phrase", dir: -1 } },
  { keys: ["l"], text: "Phrase forward", effect: { move: "phrase", dir: 1 } },
  { keys: ["H"], text: "Previous memory cue", effect: { move: "memory", dir: -1 } },
  { keys: ["L"], text: "Next memory cue", effect: { move: "memory", dir: 1 } },
  { keys: ["1-9"], text: "Count before a move, 0 continues it: 16K is 16 bars" },
  { keys: ["'"], text: "then a to h (or A to H): jump to that hot cue", effect: "mark" },
  { keys: ["''"], text: "Jump back to where the last jump left" },
  { keys: [" "], label: "Space", text: "Listen from the cursor; again stops. The cursor then moves the preview too", effect: "preview" },
  { keys: ["c"], text: "Click along the grid while listening, on or off; a running preview restarts from the cursor", effect: "click" },
  { keys: ["+", "="], text: "Zoom in", effect: "zoom-in" },
  { keys: ["-"], text: "Zoom out", effect: "zoom-out" },
  { keys: ["?"], text: "This help", effect: "help" },
  { keys: ["T"], text: "Grid mode until Esc (status GRID)" },
  { keys: ["t"], text: "Grid mode for one action" },
  { keys: ["h", "l"], label: "h l (grid mode)", text: "Shift the grid 1 ms earlier or later (a count multiplies: 10l is 10 ms)" },
  { keys: ["R"], label: "R (grid mode)", text: "Revert to the grid beneath, the imported one" },
  { keys: ["Esc"], text: "Clear a count, leave grid mode, close help, leave" },
];

/** In grid mode h and l shift the grid and R reverts it; every other key is as outside it. */
const GRID_EFFECTS = new Map([
  ["h", { grid: "nudge", dir: -1 }],
  ["l", { grid: "nudge", dir: 1 }],
  ["R", { grid: "revert" }],
]);

/** The effect of each single key of the table. */
const EFFECTS = new Map(KEYMAP.filter((r) => r.effect).flatMap((r) => r.keys.map((k) => [k, r.effect])));

/** A browser or OS shortcut: Ctrl or Meta held. Not when the layout types a symbol with them (AltGr). */
const isChord = (e) => (e.ctrlKey || e.metaKey) && !altGr(e);

/**
 * Who gets a keydown. `yielded` is true while a menu or confirm is open over it: the key is theirs.
 * - "pass": the page's, untouched.
 * - "browser": a chord. No page handler sees it, and its default (reload, copy, ...) happens.
 * - "contain": any other key. No page handler sees it; what the editor does with it, and whether its default is
 *   taken, is editorKey's answer (Tab moves between the editor's controls, Enter and Space press the focused one).
 * @param {import("./keys.js").KeyLike} e
 * @param {boolean} [yielded]
 * @returns {"pass" | "browser" | "contain"}
 */
export function keyRoute(e, yielded = false) {
  if (yielded) return "pass";
  return isChord(e) ? "browser" : "contain";
}

/**
 * A keydown as the reducer takes it. A character typed with AltGr has no modifiers: it is what was typed.
 * @param {KeyboardEvent} e
 */
export function keyOf(e) {
  const typed = altGr(e);
  return { key: typedKey(e), ctrl: !typed && e.ctrlKey, alt: !typed && e.altKey, meta: e.metaKey, shift: e.shiftKey, repeat: e.repeat, control: !!e.target?.closest?.("button,a,select,input,textarea") };
}

/** @typedef {{ count: string, pending: "'" | null, help: boolean, grid: "sticky" | "once" | null }} KeyState a count being typed, a ' waiting for its letter, the help showing, grid mode (T until Esc, t for one action) */
export const initialKeys = () => /** @type {KeyState} */ ({ count: "", pending: null, help: false, grid: null });

/** What the status line shows: GRID in grid mode, then the half-typed command, the count or the '. @param {KeyState} s */
export const pendingText = (s) => [s.grid && "GRID", s.count || s.pending].filter(Boolean).join(" ");

/** Keys that are only a modifier going down: they are no part of a command (Shift comes before the A of 'A). */
const MODIFIERS = new Set(["Shift", "Control", "Alt", "Meta", "AltGraph", "CapsLock"]);
const MARK = /^[a-hA-H]$/;
/** The keys that press a button, link or field the key went to (its activation keys): that control's, not the editor's. */
const CONTROL_KEYS = new Set([" ", "Enter"]);

/**
 * One step of the editor's keys: the new state and what to do.
 * effect: "none" (not the editor's: its default stays), "consumed" (taken, nothing to do), "leave", "help"
 * (the help was toggled: state.help says whether it shows), "zoom-in", "zoom-out", "preview", "click", { move: "beat" | "bar" |
 * "phrase" | "memory", dir: 1 | -1, n } or { jump: "A".."H" | "back" }. A held key repeats only moves.
 * @param {KeyState} state
 * @param {{ key: string, ctrl?: boolean, alt?: boolean, meta?: boolean, shift?: boolean, repeat?: boolean, control?: boolean }} k control: the key went to a button, link or field
 * @returns {{ state: KeyState, effect: any }}
 */
export function editorKey(state, k) {
  const out = step(state, k);
  return k.repeat && !(out.effect && out.effect.move) ? { state, effect: out.effect === "none" ? "none" : "consumed" } : out;
}

function step(state, k) {
  const none = { state, effect: "none" };
  if (MODIFIERS.has(k.key) || k.ctrl || k.alt || k.meta || (k.control && CONTROL_KEYS.has(k.key))) return none;
  const cleared = { ...state, count: "", pending: null };
  // After a key that is acted on: a one-shot grid mode (t) is over, a sticky one (T) stays until Esc.
  const after = { ...cleared, grid: state.grid === "sticky" ? state.grid : null };
  if (k.key === "Escape") {
    if (state.count || state.pending) return { state: cleared, effect: "consumed" };
    if (state.grid) return { state: { ...cleared, grid: null }, effect: "consumed" };
    return state.help ? { state: { ...cleared, help: false }, effect: "help" } : { state, effect: "leave" };
  }
  if (state.pending) {
    const jump = k.key === "'" ? "back" : MARK.test(k.key) ? k.key.toUpperCase() : null;
    return { state: after, effect: jump ? { jump } : "consumed" };
  }
  if (/^[0-9]$/.test(k.key) && (k.key !== "0" || state.count)) return { state: { ...state, count: state.count + k.key }, effect: "consumed" };
  if (k.key === "T" || k.key === "t") return { state: { ...cleared, grid: k.key === "T" ? "sticky" : "once" }, effect: "consumed" };
  const effect = (state.grid && GRID_EFFECTS.get(k.key)) || EFFECTS.get(k.key);
  if (!effect) return { state: after, effect: "none" };
  if (effect === "mark") return { state: { ...after, pending: "'" }, effect: "consumed" };
  if (effect === "help") return { state: { ...after, help: !state.help }, effect };
  return { state: after, effect: typeof effect === "string" ? effect : { ...effect, n: Number(state.count) || 1 } };
}
