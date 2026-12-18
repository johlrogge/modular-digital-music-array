// Storage that never throws, and a preference over it. The storage is a plain object: no page.
import { pref, safeStorage } from "../static/js/storage.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const memory = () => {
  const m = new Map();
  return { getItem: (k) => (m.has(k) ? m.get(k) : null), setItem: (k, v) => m.set(k, v), removeItem: (k) => m.delete(k) };
};
const throwing = () => {
  const boom = () => {
    throw new Error("storage is off");
  };
  return { getItem: boom, setItem: boom, removeItem: boom };
};

Deno.test("a store keeps, reads and removes", () => {
  const m = memory();
  const kept = safeStorage(() => m);
  kept.set("k", "v");
  same(kept.get("k"), "v");
  kept.remove("k");
  same(kept.get("k"), null);
  same(kept.get("nothing"), null);
});

Deno.test("a store that throws reads null and keeps and removes silently", () => {
  const s = safeStorage(throwing);
  same(s.get("k"), null);
  s.set("k", "v");
  s.remove("k");
});

Deno.test("a storage that is not there at all is no storage", () => {
  const s = safeStorage(() => {
    throw new ReferenceError("localStorage is not defined");
  });
  same(s.get("k"), null);
  s.set("k", "v");
});

Deno.test("a preference reads what is kept, when it is allowed", () => {
  const m = memory();
  const p = pref(safeStorage(() => m), "notation", ["musical", "camelot"], "musical");
  same(p.read(), "musical");
  p.write("camelot");
  same(p.read(), "camelot");
});

Deno.test("a preference falls back for a value that is not allowed, or storage that throws", () => {
  const m = memory();
  m.setItem("notation", "klingon");
  same(pref(safeStorage(() => m), "notation", ["musical", "camelot"], "musical").read(), "musical");
  same(pref(safeStorage(throwing), "notation", ["musical", "camelot"], "musical").read(), "musical");
});
