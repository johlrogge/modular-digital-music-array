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

/** Run `fn` with fetch answering `response`; resolves `fn`'s outcome as { value } or { error }. */
async function outcome(response, fn) {
  const saved = globalThis.fetch;
  globalThis.fetch = () => Promise.resolve(response);
  try {
    return { value: await fn() };
  } catch (error) {
    return { error };
  } finally {
    globalThis.fetch = saved;
  }
}

Deno.test("api: as bytes resolves a 2xx body as a Uint8Array", async () => {
  const got = await outcome(new Response(new Uint8Array([1, 2, 3])), () => api("/tile", { as: "bytes" }));
  same([got.value instanceof Uint8Array, Array.from(got.value)], [true, [1, 2, 3]]);
});

Deno.test("api: as bytes still rejects a failure with the node's words", async () => {
  const got = await outcome(new Response('{"error":"no tile"}', { status: 500 }), () => api("/tile", { as: "bytes" }));
  same([got.error.status, got.error.message], [500, "no tile"]);
});

Deno.test("api: missing null resolves a 404 as null, and every other failure rejects", async () => {
  same((await outcome(new Response("", { status: 404 }), () => api("/meta", { missing: null }))).value, null);
  same((await outcome(new Response("", { status: 404 }), () => api("/meta"))).error.status, 404);
  same((await outcome(new Response("", { status: 500 }), () => api("/meta", { missing: null }))).error.status, 500);
  same((await outcome(new Response('{"a":1}'), () => api("/meta", { missing: null }))).value, { a: 1 });
});

Deno.test("api: any other body is still JSON", async () => {
  const [[, init]] = await sent(() => api("/x", { body: { a: 1 } }));
  same([init.headers, init.body], [{ "content-type": "application/json" }, '{"a":1}']);
});
