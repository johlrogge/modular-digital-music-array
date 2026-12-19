// The Record panel against a fake host: the requests it sends (the source protocol's own, from the
// fixtures the Rust types read), what it does with the answers and the refusals, and the page it draws.
import { SESSION_WAIT_MS, inputsRequest, loadInputs, loadStatus, startRequest, startSession, startText, statusRequest, stopRequest, stopSession, stopText } from "../captureApi.js";
import { capturePanel } from "../capturePanel.js";
import { init } from "../main.js";
import { APPEARS_NOTE } from "../captureLogic.js";
import { fakeHost, refusal } from "../../../mdma-console/tests-js/fixtures/fakeHost.js";
import { lifetime } from "../../../mdma-console/static/js/poll.js";
import { errorsJson, idle, idleAnswerJson, idleLastAnswerJson, inputsAnswer, inputsAnswerJson, recording, recordingAnswerJson, requestsJson, statusAnswer, stoppedAnswer, stoppedAnswerJson, summary } from "./fixtures.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const asked = (host) => host.calls.map((c) => c.request);
const tick = async () => {
  for (let i = 0; i < 6; i++) await new Promise((r) => setTimeout(r, 0));
};

/** Timers driven by hand, for the pollers the panel makes. */
function manualEnv() {
  const timers = [];
  return {
    timers,
    env: { setTimer: (fn) => (timers.push(fn), timers.length), clearTimer: () => {}, hidden: () => false, onVisibility: () => () => {} },
    /** Run the timer that is waiting. */
    fire: async () => {
      const fn = timers.pop();
      if (fn) fn();
      await tick();
    },
  };
}

/** The panel's slot: an object the fake `h` and `fill` write to. */
const slot = () => ({ attrs: {}, kids: [], setAttribute(k, v) { this.attrs[k] = v; } });

/** Every node of a drawn tree. */
function* walk(node) {
  if (node === null || node === undefined || typeof node !== "object") return;
  yield node;
  for (const kid of node.kids || []) yield* walk(kid);
}
const find = (root, pred) => [...walk(root)].find(pred);
const button = (root, text) => find(root, (n) => n.attrs && n.attrs.text === text);
/** The words drawn, in order. */
const flat = (root) => {
  const out = [];
  const visit = (n) => {
    if (typeof n === "string") out.push(n);
    else if (n && typeof n === "object") {
      if (n.attrs && n.attrs.text) out.push(n.attrs.text);
      (n.kids || []).forEach(visit);
    }
  };
  visit(root);
  return out;
};

/** A node: answers each request from `answers` by `op`; a function is called, an Error thrown. */
const node = (answers) => (request) => {
  const answer = answers[request.op];
  if (answer === undefined) throw new Error("unexpected " + JSON.stringify(request));
  return typeof answer === "function" ? answer(request) : answer;
};

// ---- the requests and the envelopes -----------------------------------------------------------------

Deno.test("the requests are the source protocol's, as the Rust types read them", () => {
  same(statusRequest(), requestsJson.status);
  same(inputsRequest(), requestsJson.inputs);
  same(stopRequest(), requestsJson.stop);
  same(startRequest({}), requestsJson.start_default);
  same(startRequest({ device: "alsa_input.tascam", rate: 96000, bits: 24 }), requestsJson.start_chosen);
});

Deno.test("the answers the tests use are the envelopes the protocol writes", () => {
  same(inputsAnswer(inputsAnswerJson.data.inputs), inputsAnswerJson);
  same(statusAnswer(recordingAnswerJson.data.status), recordingAnswerJson);
  same(statusAnswer(idleAnswerJson.data.status, idleAnswerJson.data.lines), idleAnswerJson);
  same(stoppedAnswer(stoppedAnswerJson.data.summary), stoppedAnswerJson);
  same(idleLastAnswerJson.data.status.state, "idle");
});

Deno.test("the status, the inputs, a start and a stop are unwrapped with the source's words; a start and a stop may take their time", async () => {
  const host = fakeHost({ script: node({ Status: statusAnswer(recording()), Inputs: inputsAnswer(), Start: statusAnswer(recording()), Stop: stoppedAnswer() }) });
  const status = await loadStatus(host);
  same([status.status.state, status.lines[0]], ["recording", recordingAnswerJson.data.lines[0]]);
  same((await loadInputs(host)).length, 1);
  same((await startSession(host, { device: "alsa_input.tascam", rate: "", bits: "24" })).status.state, "recording");
  const stopped = await stopSession(host);
  same([stopped.summary.end, stopped.lines], ["requested", stoppedAnswerJson.data.lines]);
  same(
    host.calls.map((c) => [c.request.op, c.opts]),
    [["Status", {}], ["Inputs", {}], ["Start", { waitMs: SESSION_WAIT_MS }], ["Stop", { waitMs: SESSION_WAIT_MS }]],
  );
  same(host.calls[2].request, { type: "Capture", op: "Start", device: "alsa_input.tascam", bits: 24 });
});

Deno.test("an answer from a source that has no words yet still reads, with no lines", async () => {
  const old = { type: "Capture", data: { op: "Status", status: idle() } };
  same((await loadStatus(fakeHost({ script: () => old }))).lines, []);
});

Deno.test("an answer that is not the one asked for is an error, not a silent empty panel", async () => {
  const host = fakeHost({ script: () => stoppedAnswer() });
  for (const ask of [() => loadStatus(host), () => loadInputs(host), () => startSession(host, {})]) {
    let failed = false;
    await ask().catch(() => (failed = true));
    same(failed, true);
  }
});

Deno.test("a refusal is worded by the source's tag, and any other failure by the host", () => {
  const host = fakeHost();
  const refused = (name) => refusal("conflict", { message: "node says " + name, detail: errorsJson[name] });
  same(startText(host, refused("already_recording")), "A recording is already running on the node.");
  same(startText(host, refused("sink_at_other_rate")), "node says sink_at_other_rate");
  same(stopText(host, refused("not_recording")), "Nothing is recording any more.");
  same(stopText(host, refusal("failed", { message: "capture failed: pipewire is gone", detail: errorsJson.failed })), "Couldn't stop recording: capture failed: pipewire is gone");
  same(startText(host, refusal("unreachable")), "Couldn't start recording: The node did not answer.");
});

// ---- the panel --------------------------------------------------------------------------------------

function panel({ answers, confirms = [] }) {
  const clock = manualEnv();
  const host = fakeHost({ script: node(answers), confirms, env: clock.env });
  const el = slot();
  const life = lifetime();
  const ended = [];
  capturePanel(host, el, { recordingEnded: (session) => ended.push(session === undefined ? "ended" : "ended " + session), life });
  return { host, el, ended, cleanup: () => life.end(), clock };
}

Deno.test("the panel is the page's `record` panel of the extension", () => {
  const host = fakeHost({ script: node({}) });
  same(Object.keys(init(host).panels), ["record"]);
});

Deno.test("an idle node: the panel asks for the status, then the inputs, and offers Record with the input chosen", async () => {
  const { host, el } = panel({ answers: { Status: statusAnswer(idle()), Inputs: inputsAnswer() } });
  await tick();
  same(asked(host), [requestsJson.status, requestsJson.inputs]);
  same(el.attrs["aria-label"], "Record");
  const select = find(el, (n) => n.attrs && n.attrs["aria-label"] === "Input");
  same([select.value, select.disabled], ["alsa_input.tascam", true]);
  const rate = find(el, (n) => n.attrs && n.attrs["aria-label"] === "Sample rate");
  same(rate.kids.map((o) => o.attrs.text), ["Default", "44.1 kHz", "48 kHz", "96 kHz"]);
  same(flat(el).includes("● Record"), true);
});

Deno.test("no input to record from says so, and offers to check again", async () => {
  const { el } = panel({ answers: { Status: statusAnswer(idle()), Inputs: inputsAnswer([]) } });
  await tick();
  same(flat(el).includes("No input to record from. Connect the recorder by USB."), true);
  same(flat(el).includes("Check again"), true);
});

Deno.test("a status that cannot be read is told in the host's words, with a way to try again (the panel never vanishes silently)", async () => {
  for (const e of [refusal("unavailable", { detail: { reason: "no_source", capability: "capture" }, retryAfter: 5, message: "no source" }), refusal("failed", { message: "pipewire is gone" }), refusal("unreachable")]) {
    const { el, host } = panel({ answers: { Status: e } });
    await tick();
    same(flat(el).some((t) => t.startsWith("Couldn't read the recorder: ")), true);
    same(flat(el).includes("Check again"), true);
    same(asked(host), [requestsJson.status]);
  }
});

Deno.test("Check again after a failure asks again, and a failure that goes on keeps its line", async () => {
  let status = refusal("failed", { message: "pipewire is gone" });
  const { host, el } = panel({ answers: { Status: () => status, Inputs: inputsAnswer() } });
  await tick();
  button(el, "Check again").attrs.onclick();
  await tick();
  same(asked(host).map((r) => r.op), ["Status", "Status"]);
  same(flat(el).includes("Couldn't read the recorder: pipewire is gone"), true);
  same(flat(el).includes("Check again"), true);
  status = statusAnswer(idle());
  button(el, "Check again").attrs.onclick();
  await tick();
  same(flat(el).includes("● Record"), true);
});

Deno.test("a lost session, then Check again that still fails, keeps the failure line", async () => {
  let status = statusAnswer(recording());
  const { el, clock } = panel({ answers: { Status: () => status } });
  await tick();
  status = refusal("unreachable");
  for (let i = 0; i < 5; i++) await clock.fire();
  same(flat(el).some((t) => t.startsWith("Lost touch with the node.")), true);
  button(el, "Check again").attrs.onclick();
  await tick();
  same(flat(el).includes("Couldn't read the recorder: The node did not answer."), true);
  same(flat(el).includes("Check again"), true);
});

Deno.test("two Check again in a row start one follower, not two: the newest look is the one that counts", async () => {
  const waiting = [];
  const clock = manualEnv();
  const host = fakeHost({ script: (request) => (request.op === "Status" ? new Promise((resolve) => waiting.push(resolve)) : inputsAnswer()), env: clock.env });
  const el = slot();
  capturePanel(host, el, { recordingEnded() {}, life: lifetime() });
  await tick();
  same(waiting.length, 1);
  // the first look never answers; the person asks again, twice
  waiting[0](refusal("failed", { message: "late" }));
  await tick();
  button(el, "Check again").attrs.onclick();
  button(el, "Check again").attrs.onclick();
  await tick();
  same(waiting.length, 3);
  // the answers come in the wrong order
  waiting[2](statusAnswer(recording()));
  waiting[1](statusAnswer(recording()));
  await tick();
  same(clock.timers.length, 1); // one follower waits for its second
});

Deno.test("Record starts with what was chosen and shows the session in the source's words, followed once a second", async () => {
  const { host, el, clock } = panel({ answers: { Status: statusAnswer(idle()), Inputs: inputsAnswer(), Start: statusAnswer(recording()) } });
  await tick();
  button(el, "● Record").onclick();
  await tick();
  same(asked(host).at(-1), { type: "Capture", op: "Start", device: "alsa_input.tascam" });
  same(flat(el).includes("● Recording"), true);
  same(flat(el).includes("1:11"), true);
  same(flat(el).includes("ch1"), true);
  same(flat(el).includes(recordingAnswerJson.data.lines.join("\n")), true);
  same(clock.timers.length, 1);
});

Deno.test("a session that is already running is shown when the panel opens", async () => {
  const { host, el } = panel({ answers: { Status: statusAnswer(recording()) } });
  await tick();
  same(asked(host), [requestsJson.status]);
  same(flat(el).includes("■ Stop"), true);
});

const conflict = (name) => refusal("conflict", { message: "node says " + name, detail: errorsJson[name] });

Deno.test("a refused start is told in the source's words, and Record is free to try again", async () => {
  const { host, el } = panel({ answers: { Status: statusAnswer(idle()), Inputs: inputsAnswer(), Start: conflict("sink_at_other_rate") } });
  await tick();
  const go = button(el, "● Record");
  go.onclick();
  await tick();
  same(host.toasts, ["node says sink_at_other_rate"]);
  same(go.disabled, false);
});

Deno.test("a start that finds a session running tells so and looks at the node again", async () => {
  let status = statusAnswer(idle());
  const { host, el } = panel({ answers: { Status: () => status, Inputs: inputsAnswer(), Start: conflict("already_recording") } });
  await tick();
  status = statusAnswer(recording()); // another client started it meanwhile
  button(el, "● Record").onclick();
  await tick();
  same(host.toasts, ["A recording is already running on the node."]);
  same(asked(host).map((r) => r.op), ["Status", "Inputs", "Start", "Status"]);
  same(flat(el).includes("■ Stop"), true);
});

Deno.test("Stop asks first; on yes it stops, tells how the session went in the source's words, offers another and tells the page", async () => {
  const { host, el, ended } = panel({
    answers: { Status: statusAnswer(recording()), Stop: stoppedAnswer(), Inputs: inputsAnswer() },
    confirms: [true],
  });
  await tick();
  button(el, "■ Stop").onclick();
  await tick();
  same(host.confirmed.map((c) => [c.title, c.confirmLabel]), [["Stop recording?", "Stop"]]);
  same(asked(host).map((r) => r.op), ["Status", "Stop", "Inputs"]);
  same(ended, ["ended s1"]); // the page is told which session ended
  const said = flat(el).join("\n");
  same(said.includes(stoppedAnswerJson.data.lines.join("\n")), true);
  same(said.includes(APPEARS_NOTE), true);
  same(flat(el).includes("● Record"), true);
});

Deno.test("a Stop that is not confirmed sends nothing and tells no one", async () => {
  const { host, el, ended } = panel({ answers: { Status: statusAnswer(recording()) }, confirms: [false] });
  await tick();
  button(el, "■ Stop").onclick();
  await tick();
  same(asked(host).map((r) => r.op), ["Status"]);
  same(ended, []);
});

Deno.test("a Stop confirmed after the session already ended sends nothing", async () => {
  let status = statusAnswer(recording());
  const { host, el, ended, clock } = panel({ answers: { Status: () => status, Inputs: inputsAnswer(), Stop: stoppedAnswer() } });
  await tick();
  let answer;
  host.confirm = () => new Promise((resolve) => (answer = resolve)); // the question stays open
  button(el, "■ Stop").onclick();
  status = statusAnswer(idle(summary({ end: "disk_full" })), idleLastAnswerJson.data.lines);
  await clock.fire(); // the poll finds the session over
  same(ended, ["ended s1"]);
  answer(true);
  await tick();
  same(asked(host).map((r) => r.op).includes("Stop"), false);
  same(ended, ["ended s1"]);
});

Deno.test("a stop that is refused is told, and the panel looks at what the node says it is doing", async () => {
  const { host, el, ended } = panel({
    answers: { Status: statusAnswer(recording()), Stop: conflict("not_recording"), Inputs: inputsAnswer() },
    confirms: [true],
  });
  await tick();
  button(el, "■ Stop").onclick();
  await tick();
  same(host.toasts, ["Nothing is recording any more."]);
  same(asked(host).map((r) => r.op), ["Status", "Stop", "Status"]);
  same(ended, []);
});

Deno.test("a session that ends without our stop (the disk filled) is told, once, in the source's words", async () => {
  let status = statusAnswer(recording());
  const { host, el, ended, clock } = panel({ answers: { Status: () => status, Inputs: inputsAnswer() } });
  await tick();
  status = statusAnswer(idle(summary({ end: "disk_full" })), idleLastAnswerJson.data.lines);
  await clock.fire();
  same(ended, ["ended s1"]);
  const said = flat(el).join("\n");
  same(said.includes(idleLastAnswerJson.data.lines.join("\n")), true);
  same(said.includes(APPEARS_NOTE), true);
  same(asked(host).map((r) => r.op), ["Status", "Status", "Inputs"]);
});

Deno.test("a node that stops answering during a session is told as lost, with a way to look again", async () => {
  let status = statusAnswer(recording());
  const { el, clock } = panel({ answers: { Status: () => status } });
  await tick();
  status = refusal("unreachable");
  for (let i = 0; i < 5; i++) await clock.fire();
  same(flat(el).some((t) => t.startsWith("Lost touch with the node.")), true);
  same(flat(el).includes("Check again"), true);
});

Deno.test("leaving the page ends the polling and draws nothing more", async () => {
  const { host, el, cleanup, clock } = panel({ answers: { Status: statusAnswer(recording()) } });
  await tick();
  cleanup();
  const before = asked(host).length;
  await clock.fire();
  same(asked(host).length, before);
  same(flat(el).includes("■ Stop"), true); // what was drawn stays; nothing is drawn after
});

Deno.test("leaving the page while the status is out draws nothing", async () => {
  let give;
  const { el, cleanup } = panel({ answers: { Status: () => new Promise((resolve) => (give = resolve)) } });
  cleanup();
  give(statusAnswer(recording()));
  await tick();
  same(el.kids, []);
});
