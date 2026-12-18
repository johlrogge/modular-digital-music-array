// Who gets a key while the editor is open (ADR-067 section 9): the editor's capture handler asks keyRoute
// about every keydown. Pure: no DOM, a key is a plain object. The listener exists only while the editor is open.
import { keyRoute } from "../static/js/editorKeys.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const key = (k, mods = {}) => ({ key: k, ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, ...mods });

// Every key a page handler listens to today: player.js, lists.js rowNav, timeline.js.
const PAGE_KEYS = [" ", "b", "B", "m", "M", "j", "k", "g", "G", "ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "PageUp", "PageDown", ",", ".", "1", "8", "!", "Enter", "e", "p"];

Deno.test("no key leaks to the page while the editor is open, and none has its default taken", () => {
  for (const k of PAGE_KEYS) same([k, keyRoute(key(k))], [k, "contain"]);
  same(keyRoute(key("G", { shiftKey: true })), "contain");
});

Deno.test("+ and = zoom in, - zooms out: also typed with Shift (a US +), never with Alt", () => {
  same(keyRoute(key("+")), "zoom-in");
  same(keyRoute(key("+", { shiftKey: true })), "zoom-in");
  same(keyRoute(key("=")), "zoom-in");
  same(keyRoute(key("-")), "zoom-out");
  same(keyRoute(key("-", { altKey: true })), "contain");
  same(keyRoute(key("+"), true), "pass"); // a menu over the editor keeps them
});

Deno.test("Ctrl+- and Ctrl++ stay the browser's own zoom", () => {
  same(keyRoute(key("-", { ctrlKey: true })), "browser");
  same(keyRoute(key("+", { metaKey: true })), "browser");
});

Deno.test("a key named like an object property is just a key", () => {
  for (const k of ["constructor", "toString", "__proto__"]) same(keyRoute(key(k)), "contain");
});

Deno.test("Tab and Shift+Tab keep their default: they move between the editor's controls", () => {
  same(keyRoute(key("Tab")), "contain");
  same(keyRoute(key("Tab", { shiftKey: true })), "contain");
});

Deno.test("Enter and Space are contained, not taken: they still press the focused Close button", () => {
  same(keyRoute(key("Enter")), "contain");
  same(keyRoute(key(" ")), "contain");
});

Deno.test("Esc leaves the editor, and only Esc", () => {
  same(keyRoute(key("Escape")), "leave");
  same(keyRoute(key("Escape", { shiftKey: true })), "leave");
});

Deno.test("a menu or confirm over the editor gets every key, Esc included", () => {
  for (const k of [...PAGE_KEYS, "Escape", "Tab"]) same([k, keyRoute(key(k), true)], [k, "pass"]);
});

Deno.test("Ctrl and Meta chords are the browser's: no page handler sees them, the default stays, and Ctrl+Esc does not leave", () => {
  for (const k of ["r", "c", "l", "Escape", "ArrowLeft", "Tab"]) {
    same([k, keyRoute(key(k, { ctrlKey: true }))], [k, "browser"]);
    same([k, keyRoute(key(k, { metaKey: true }))], [k, "browser"]);
  }
});

Deno.test("AltGr is a typed symbol, not a chord, whether reported as Ctrl+Alt or as AltGraph", () => {
  same(keyRoute(key("[", { ctrlKey: true, altKey: true })), "contain");
  same(keyRoute({ ...key("["), ctrlKey: true, getModifierState: (m) => m === "AltGraph" }), "contain");
  same(keyRoute({ ...key("["), getModifierState: (m) => m === "AltGraph" }), "contain");
  same(keyRoute({ ...key("r"), ctrlKey: true, getModifierState: () => false }), "browser"); // a real Ctrl+R
});

Deno.test("the symbols off limits on Swedish layouts are contained, with or without Alt, and do nothing", () => {
  for (const k of ["[", "]", "{", "}", "\\", "|", "~", "`"]) {
    same([k, keyRoute(key(k))], [k, "contain"]);
    same([k, keyRoute(key(k, { altKey: true }))], [k, "contain"]);
  }
});
