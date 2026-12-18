// Keys named once: chord, bare, AltGr and the marks a key stands for. Plain objects stand in for KeyboardEvents.
import { altGr, bare, chord, noModifiers } from "../static/js/keys.js";
import { LIKED, markKeyAction } from "../static/js/logic.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const key = (k, extra = {}) => ({ key: k, code: "", shiftKey: false, ctrlKey: false, altKey: false, metaKey: false, ...extra });
const MACROS = ["a", "b", "c"];

Deno.test("a chord names the modifiers and the key", () => {
  same(chord(key("N", { shiftKey: true })), "Shift+N");
  same(chord(key("ArrowUp", { altKey: true })), "Alt+ArrowUp");
  same(chord(key("ArrowUp", { shiftKey: true })), "Shift+ArrowUp");
  same(chord(key("m")), "m");
  same(chord(key("m", { ctrlKey: true })), "Ctrl+m");
  same(chord(key("Enter")), "Enter");
});

Deno.test("a chord ignores Caps Lock: a letter is upper case exactly when Shift is held", () => {
  same(chord(key("n", { shiftKey: true })), "Shift+N"); // Shift with Caps Lock reports "n"
  same(chord(key("N")), "n"); // Caps Lock alone reports "N"
  same(chord(key("M", { shiftKey: true })), "Shift+M");
});

Deno.test("a single character that is no letter is what the layout typed, Shift or not", () => {
  same(chord(key("!", { shiftKey: true })), "!");
  same(chord(key("?", { shiftKey: true })), "?"); // Shift++ on a Swedish layout
  same(chord(key("+")), "+");
});

Deno.test("AltGr types a character: Ctrl and Alt are not named, and it is bare", () => {
  const typed = key("@", { ctrlKey: true, altKey: true });
  same([altGr(typed), chord(typed), bare(typed)], [true, "@", true]);
  const graph = key("@", { getModifierState: (name) => name === "AltGraph" });
  same([altGr(graph), chord(graph), bare(graph)], [true, "@", true]);
  same(altGr(key("m", { ctrlKey: true })), false);
  same(altGr(key("m", { altKey: true })), false);
});

Deno.test("bare means no Ctrl, Alt or Meta", () => {
  same(bare(key("m")), true);
  same(bare(key("M", { shiftKey: true })), true);
  for (const mod of ["ctrlKey", "altKey", "metaKey"]) same(bare(key("m", { [mod]: true })), false);
});

Deno.test("a row key refuses every modifier, Alt+Delete included (workbench's remove rule)", () => {
  same([noModifiers(key("Delete")), noModifiers(key("Backspace"))], [true, true]);
  for (const mod of ["ctrlKey", "altKey", "metaKey"]) same([noModifiers(key("Delete", { [mod]: true })), noModifiers(key("Backspace", { [mod]: true }))], [false, false]);
  same(noModifiers(key("Delete", { getModifierState: (n) => n === "AltGraph" })), false);
});

Deno.test("a Windows AltGr chord (Ctrl+Alt) is no heart and no macro: row keys are physical-key rules", () => {
  same(markKeyAction(key("m", { ctrlKey: true, altKey: true }), MACROS), null);
  same(markKeyAction(key("m", { getModifierState: (n) => n === "AltGraph" }), MACROS), null);
});

Deno.test("a bare m is the heart, also with Caps Lock", () => {
  same(markKeyAction(key("m"), MACROS), LIKED);
  same(markKeyAction(key("M"), MACROS), LIKED);
});

Deno.test("Shift plus a digit is the macro of that place", () => {
  same(markKeyAction(key("@", { code: "Digit2", shiftKey: true }), MACROS), "b");
  same(markKeyAction(key("!", { code: "Digit1", shiftKey: true }), MACROS), "a");
  same(markKeyAction(key("(", { code: "Digit9", shiftKey: true }), MACROS), null); // no ninth macro
  same(markKeyAction(key("2", { code: "Digit2" }), MACROS), null); // no Shift
});

Deno.test("Shift+M, Ctrl+M and the other chords are no mark", () => {
  same(markKeyAction(key("M", { shiftKey: true }), MACROS), null);
  same(markKeyAction(key("m", { ctrlKey: true }), MACROS), null);
  same(markKeyAction(key("m", { altKey: true }), MACROS), null);
  same(markKeyAction(key("m", { metaKey: true }), MACROS), null);
  same(markKeyAction(key("@", { code: "Digit2", shiftKey: true, ctrlKey: true }), MACROS), null);
  same(markKeyAction(key("@", { code: "Digit2", shiftKey: true, metaKey: true }), MACROS), null);
  same(markKeyAction(key("x"), MACROS), null);
});

Deno.test("a macro is the physical key: AltGr+Shift+digit types a character and is no macro", () => {
  same(markKeyAction(key("@", { code: "Digit2", shiftKey: true, ctrlKey: true, altKey: true }), MACROS), null);
  same(markKeyAction(key("@", { code: "Digit2", shiftKey: true, getModifierState: (n) => n === "AltGraph" }), MACROS), null);
});
