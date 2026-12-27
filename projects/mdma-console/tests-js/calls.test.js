// callOr: a request and what it says when it fails. The toast is a recorder, so nothing needs a page.
import { callOr } from "../static/js/calls.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const failure = (status, body) => Object.assign(new Error("HTTP " + status), { status, body });
const recorder = () => {
  const said = [];
  return { toast: (msg) => said.push(msg), said };
};
const failing = (e) => () => Promise.reject(e);

Deno.test("a success resolves the value and says nothing", async () => {
  const t = recorder();
  same(await callOr(t.toast, "save it", () => Promise.resolve({ n: 1 })), { ok: true, value: { n: 1 } });
  same(t.said, []);
});

Deno.test("a success that answers nothing is still a success", async () => {
  const t = recorder();
  const out = await callOr(t.toast, "save it", () => Promise.resolve(null));
  same([out.ok, out.value], [true, null]);
  same(t.said, []);
});

Deno.test("done toasts the sentence of a success", async () => {
  const t = recorder();
  same(await callOr(t.toast, "save it", () => Promise.resolve(3), { done: (n) => "Saved " + n }), { ok: true, value: 3 });
  same(t.said, ["Saved 3"]);
});

Deno.test("a failure toasts the standard text and is not ok", async () => {
  const t = recorder();
  same((await callOr(t.toast, "save it", failing(failure(0)))).ok, false);
  same(t.said, ["Couldn't save it: The node did not answer. Try again in a moment."]);
});

Deno.test("a status the call has its own sentence for says that", async () => {
  const t = recorder();
  same((await callOr(t.toast, "save it", failing(failure(409)), { own: { 409: "Taken." } })).ok, false);
  same(t.said, ["Taken."]);
});

Deno.test("a failure hands the caller its error, so the body of a refusal can be read", async () => {
  const t = recorder();
  const out = await callOr(t.toast, "save it", failing(failure(409, { reason: "grid_changed", grid: null })));
  same([out.ok, out.error.status, out.error.body], [false, 409, { reason: "grid_changed", grid: null }]);
});

Deno.test("a reason the caller knows wins over the call's own sentence", async () => {
  const t = recorder();
  const reasons = (e) => (e.body && e.body.reason === "job_running" ? "A job is running." : null);
  await callOr(t.toast, "save it", failing(failure(409, { reason: "job_running" })), { own: { 409: "Taken." }, reasons });
  await callOr(t.toast, "save it", failing(failure(409, { reason: "other" })), { own: { 409: "Taken." }, reasons });
  same(t.said, ["A job is running.", "Taken."]);
});

Deno.test("a failure the caller ignores says nothing, and is still not ok", async () => {
  const t = recorder();
  same((await callOr(t.toast, "save it", failing(failure(404)), { ignore: (e) => e.status === 404 })).ok, false);
  same(t.said, []);
});

Deno.test("a perform that throws at once is a failure too", async () => {
  const t = recorder();
  same((await callOr(t.toast, "save it", () => { throw failure(503); })).ok, false);
  same(t.said, ["Couldn't save it: The node can't do that right now. Try again in a moment."]);
});
