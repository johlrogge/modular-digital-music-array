// copyText: the clipboard API when the page has it, else the textarea fallback; false when both fail.
import { copyText } from "../static/js/clipboard.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

/** Run `fn` with navigator.clipboard and document replaced; restores both. */
async function withPage({ clipboard, exec }, fn) {
  const nav = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  const doc = Object.getOwnPropertyDescriptor(globalThis, "document");
  const log = [];
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { clipboard } });
  Object.defineProperty(globalThis, "document", {
    configurable: true,
    value: {
      createElement: () => ({ setAttribute() {}, select: () => log.push("select"), remove: () => log.push("remove") }),
      body: { appendChild: (a) => log.push("append:" + a.value) },
      execCommand: (c) => {
        log.push("exec:" + c);
        if (exec instanceof Error) throw exec;
        return exec;
      },
    },
  });
  try {
    return [await fn(), log];
  } finally {
    Object.defineProperty(globalThis, "navigator", nav);
    if (doc) Object.defineProperty(globalThis, "document", doc);
    else delete globalThis.document;
  }
}

Deno.test("copyText uses the clipboard API when there is one", async () => {
  const written = [];
  const [ok, log] = await withPage({ clipboard: { writeText: async (t) => void written.push(t) } }, () => copyText("mdma ping"));
  same([ok, written, log], [true, ["mdma ping"], []]);
});

Deno.test("copyText falls back to the textarea when the API is missing", async () => {
  const [ok, log] = await withPage({ clipboard: undefined, exec: true }, () => copyText("mdma ping"));
  same([ok, log], [true, ["append:mdma ping", "select", "exec:copy", "remove"]]);
});

Deno.test("copyText falls back when the clipboard refuses", async () => {
  const [ok] = await withPage({ clipboard: { writeText: async () => Promise.reject(new Error("denied")) }, exec: true }, () => copyText("x"));
  same(ok, true);
});

Deno.test("copyText is false when the fallback fails or throws, and cleans up", async () => {
  const [no, log] = await withPage({ clipboard: undefined, exec: false }, () => copyText("x"));
  same([no, log[log.length - 1]], [false, "remove"]);
  const [thrown, log2] = await withPage({ clipboard: undefined, exec: new Error("nope") }, () => copyText("x"));
  same([thrown, log2[log2.length - 1]], [false, "remove"]);
});
