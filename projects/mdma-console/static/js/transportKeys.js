// @ts-check
// The keys that move the play position, once: the deck (timeline.ts) and the beat grid editor (editorKeys.js) read
// them here, so a key means the same in both (#250 F4, Joakim in Ludwig 1688). Pure. The rows are what the
// editor's help lists; transportKey reads a key by them. What stays apart: hjkl, J/K and H/L are the editor's (the
// page's rows own j and k), 1-8 are the deck's pads (the editor's digits are counts).
import { chord } from "./keys.js";

/** The step sizes n, in beats, in the order , and . cycle them. */
export const STEPS = [1, 4, 8, 16, 32];
/** The step size one down (-1) or up (1) from `n`, wrapping round. @param {number} n @param {-1 | 1} dir */
export const cycleStep = (n, dir) => STEPS[(STEPS.indexOf(n) + dir + STEPS.length) % STEPS.length];

/**
 * The hot cue slots ' waits for (and the editor's m and d): capitals only (Ludwig 1688). Lower case after them is
 * never a slot. The one source of "A-H".
 */
export const SLOT_RANGE = "A-H";
const CAPITAL_SLOT = new RegExp(`^[${SLOT_RANGE}]$`);
const LOWER_SLOT = new RegExp(`^[${SLOT_RANGE.toLowerCase()}]$`);
/** How the help says what a prefix waits for, once. */
export const SLOT_THEN = `then ${SLOT_RANGE} (capitals; lower case is no slot)`;
/** The index of slot `letter` ("A" is 0), as the node counts them. @param {string} letter */
export const slotIndex = (letter) => letter.charCodeAt(0) - 65;

/**
 * What the key after a ', m or d names: `{ slot }`, a capital A to H, or `{ miss }`, with what to say (a slot's
 * letter in lower case is none, said rather than silently dropped) or null. The one rule of the letter after a prefix.
 * @param {string} key the typed key (keys.js typedKey)
 * @returns {{ slot: string } | { miss: string | null }}
 */
export const slotAfter = (key) => (CAPITAL_SLOT.test(key) ? { slot: key } : { miss: LOWER_SLOT.test(key) ? "Hot cues are A-H" : null });

/** Keys that are only a modifier going down: no part of a command (Shift comes before the A of 'A). */
const MODIFIER_KEYS = new Set(["Shift", "Control", "Alt", "Meta", "AltGraph", "CapsLock"]);
/** Whether `key` is only a modifier going down. @param {string} key */
export const isModifierKey = (key) => MODIFIER_KEYS.has(key);

/**
 * @typedef {{ move: "beat" | "bar" | "phrase", dir: -1 | 1 } | { cycle: -1 | 1 } | { prefix: "'" }} TransportPress
 * @typedef {{ keys: string[], label: string, text: string, group: string, short: string, go: string }} TransportRow
 */

/** The rows: the chords (back, then forward), how the help names them, and where they go (`go`: a move, "cycle" or the prefix). @type {TransportRow[]} */
export const TRANSPORT = [
  { keys: ["ArrowLeft", "ArrowRight"], label: "←/→", text: "n beats back or forward (n: , and .); a count multiplies n", group: "Move", short: "n beats", go: "beat" },
  { keys: ["Shift+ArrowLeft", "Shift+ArrowRight"], label: "Shift+←/→", text: "A bar back or forward (J K)", group: "Move", short: "bar", go: "bar" },
  { keys: ["PageUp", "PageDown"], label: "PgUp/PgDn", text: "16 bars back or forward, to the guides (h l)", group: "Move", short: "16 bars", go: "phrase" },
  { keys: [",", "."], label: ", .", text: "n one size down or up: " + STEPS.join(", ") + " beats", group: "Move", short: "step size", go: "cycle" },
  { keys: ["'"], label: "'", text: SLOT_THEN + ": jump to that hot cue", group: "Cues", short: "jump to cue", go: "'" },
];

/** @type {Map<string, TransportPress>} */
const PRESSES = new Map(TRANSPORT.flatMap(({ keys, go }) => keys.map((k, i) => [k, /** @type {TransportPress} */ (go === "cycle" ? { cycle: i ? 1 : -1 } : go === "'" ? { prefix: go } : { move: go, dir: i ? 1 : -1 })])));

/** What a key does to the play position (its chord: keys.js), or null for another key. @param {import("./keys.js").KeyLike} e */
export const transportKey = (e) => PRESSES.get(chord(e)) ?? null;
