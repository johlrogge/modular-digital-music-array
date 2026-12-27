// setKeyNotation: a choice of notation tells what listens for "notation", keyText shows keys in it from
// then on, it is kept, and the current view is not drawn again (Settings > Key notation keeps its focus).
import { getKeyNotation, keyText, on, setKeyNotation } from "../static/js/core.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const KEY = { musical: "A minor", camelot: "8A", open_key: "1m" };

/** Run `fn` on a page at #/settings/key whose #view says when it is emptied, with storage in memory. */
function withPage(fn) {
  const rebuilt = [];
  const view = {
    set innerHTML(html) {
      rebuilt.push(html);
    },
    classList: { add: () => {}, remove: () => {} },
  };
  const kept = new Map();
  const storage = { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, v), removeItem: (k) => kept.delete(k) };
  const names = ["document", "location", "localStorage"];
  const saved = names.map((n) => Object.getOwnPropertyDescriptor(globalThis, n));
  const fakes = [
    { querySelector: (s) => (s === "#view" ? view : null), querySelectorAll: () => [] },
    { hash: "#/settings/key" },
    storage,
  ];
  names.forEach((n, i) => Object.defineProperty(globalThis, n, { value: fakes[i], configurable: true, writable: true }));
  try {
    fn({ rebuilt, kept });
  } finally {
    setKeyNotation("musical");
    names.forEach((n, i) => (saved[i] ? Object.defineProperty(globalThis, n, saved[i]) : delete globalThis[n]));
  }
}

Deno.test("setKeyNotation tells the listeners, keyText follows, the choice is kept and the view stays", () => {
  withPage(({ rebuilt, kept }) => {
    const heard = [];
    const off = on("notation", () => heard.push(keyText(KEY)));
    try {
      same(keyText(KEY), "A minor");
      setKeyNotation("camelot");
      same([getKeyNotation(), keyText(KEY)], ["camelot", "8A"]);
      setKeyNotation("open_key");
      same(heard, ["8A", "1m"]);
      same(kept.get("mdma-key-notation"), "open_key");
      same(rebuilt, []);
    } finally {
      off();
    }
  });
});
