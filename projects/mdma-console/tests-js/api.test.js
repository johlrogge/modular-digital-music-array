// core.api(): what goes on the wire for each kind of body. fetch is stubbed; nothing is sent.
import { api } from "../static/js/core.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

/** Run `fn` with fetch answering `{}`; resolves to the [path, init] of each call. */
async function sent(fn) {
  const calls = [];
  const saved = globalThis.fetch;
  globalThis.fetch = (path, init) => {
    calls.push([path, init]);
    return Promise.resolve(new Response("{}", { status: 200 }));
  };
  try {
    await fn();
  } finally {
    globalThis.fetch = saved;
  }
  return calls;
}

Deno.test("api: a File goes raw, typed as the file is", async () => {
  const file = new File(["abc"], "a.png", { type: "image/png" });
  const [[path, init]] = await sent(() => api("/up", { method: "PUT", body: file }));
  same(path, "/up");
  same([init.method, init.headers], ["PUT", { "content-type": "image/png" }]);
  same(init.body === file, true);
});

Deno.test("api: a Blob without a type, and an ArrayBuffer, go raw as octet-stream unless told", async () => {
  const blob = new Blob(["abc"]);
  const bytes = new ArrayBuffer(4);
  const [[, a], [, b], [, c]] = await sent(async () => {
    await api("/up", { body: blob });
    await api("/up", { body: bytes });
    await api("/up", { body: bytes, contentType: "image/jpeg" });
  });
  same([a.headers, b.headers, c.headers], [{ "content-type": "application/octet-stream" }, { "content-type": "application/octet-stream" }, { "content-type": "image/jpeg" }]);
  same([a.body === blob, b.body === bytes, a.method], [true, true, "POST"]);
});

Deno.test("api: any other body is still JSON", async () => {
  const [[, init]] = await sent(() => api("/x", { body: { a: 1 } }));
  same([init.headers, init.body], [{ "content-type": "application/json" }, '{"a":1}']);
});
