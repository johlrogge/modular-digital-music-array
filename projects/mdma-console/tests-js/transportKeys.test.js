// The keys that move the play position, shared by the deck and the beat grid editor (#250 F4): one table, read by
// its chord. Plain objects stand in for KeyboardEvents.
import { cycleStep, STEPS, TRANSPORT, transportKey } from "../static/js/transportKeys.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const e = (key, held = {}) => ({ key, shiftKey: false, ctrlKey: false, altKey: false, metaKey: false, ...held });
const shift = { shiftKey: true };

/** [the key, what is held, what it does] */
const TABLE = [
  ["ArrowLeft", {}, { move: "beat", dir: -1 }],
  ["ArrowRight", {}, { move: "beat", dir: 1 }],
  ["ArrowLeft", shift, { move: "bar", dir: -1 }],
  ["ArrowRight", shift, { move: "bar", dir: 1 }],
  ["PageUp", {}, { move: "phrase", dir: -1 }],
  ["PageDown", {}, { move: "phrase", dir: 1 }],
  [",", {}, { cycle: -1 }],
  [".", {}, { cycle: 1 }],
  ["'", {}, { prefix: "'" }],
  // Not the transport's: a shortcut, a shifted page key, the brackets (AltGr on a Swedish layout), the editor's
  // hjkl and the deck's pads.
  ["ArrowLeft", { ctrlKey: true }, null],
  ["ArrowRight", { altKey: true }, null],
  ["PageDown", shift, null],
  ["[", {}, null],
  ["]", {}, null],
  ["j", {}, null],
  ["K", shift, null],
  ["h", {}, null],
  ["1", {}, null],
  ["A", shift, null],
];

Deno.test("transportKey: each chord of the table, and the keys that are not the transport's", () => {
  for (const [key, held, does] of TABLE) same([key, held, transportKey(e(key, held))], [key, held, does]);
});

Deno.test("the rows the help lists are the chords of the table, back first", () => {
  const chords = TABLE.filter(([, , does]) => does).map(([key, held]) => (held.shiftKey ? "Shift+" : "") + key);
  same(TRANSPORT.flatMap((r) => r.keys), chords);
});

Deno.test("cycleStep: , and . go one size down or up, wrapping round", () => {
  same(STEPS, [1, 4, 8, 16, 32]);
  same([cycleStep(8, -1), cycleStep(8, 1), cycleStep(1, -1), cycleStep(32, 1)], [4, 16, 32, 1]);
});
