// The Record panel's decisions: no page, no network, no timers. (What a session is called in words is the
// source's own: its `lines`, pinned by mdma-capture's Rust tests and the fixtures.)
import {
  APPEARS_NOTE,
  chooseInput,
  depthChoices,
  depthsOf,
  followKind,
  inputText,
  keepChoice,
  meterPercent,
  peakDb,
  rateChoices,
  rateText,
  ratesOf,
  recordingView,
  refusalText,
  startBody,
  stoppedLines,
} from "../captureLogic.js";
import { formatDuration } from "../../../mdma-console/static/js/format.js";
import { errorsJson, idle, input, recording } from "./fixtures.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const fmt = { formatDuration };
/** What `host.request` rejects with for a refusal whose `detail` is the capture source's own error. */
const refused = (name, message = "node says " + name) => ({ kind: "conflict", message, detail: errorsJson[name] });

Deno.test("the node's only input is the default, and a chosen one is kept while it is listed", () => {
  const inputs = [input(), input({ name: "usb2" })];
  same(chooseInput([input()]), "alsa_input.tascam");
  same(chooseInput(inputs), "alsa_input.tascam");
  same(chooseInput(inputs, "usb2"), "usb2");
  same(chooseInput(inputs, "gone"), "alsa_input.tascam");
  same(chooseInput([]), null);
});

Deno.test("the depths offered are those of the formats that can be recorded, once each, ascending", () => {
  same(depthsOf(input()), [16, 24]);
  same(depthsOf(input({ offered: { rates: [48000], formats: ["f32le", "other"] } })), []);
  same(depthsOf(input({ offered: { rates: [48000], formats: ["s32le", "s16le"] } })), [16, 32]);
});

Deno.test("the rates offered are ascending and said in kHz", () => {
  same(ratesOf(input()), [44100, 48000, 96000]);
  same([44100, 48000, 96000].map(rateText), ["44.1 kHz", "48 kHz", "96 kHz"]);
});

Deno.test("the choices start with the node's default and then what the input offers", () => {
  same(rateChoices(input()), [
    { value: "", text: "Default" },
    { value: "44100", text: "44.1 kHz" },
    { value: "48000", text: "48 kHz" },
    { value: "96000", text: "96 kHz" },
  ]);
  same(depthChoices(input()), [
    { value: "", text: "Default" },
    { value: "16", text: "16-bit" },
    { value: "24", text: "24-bit" },
  ]);
  same(rateChoices(null), [{ value: "", text: "Default" }]);
  same(depthChoices(undefined), [{ value: "", text: "Default" }]);
});

Deno.test("a choice survives a change of input only when the new input offers it", () => {
  const narrow = rateChoices(input({ offered: { rates: [48000], formats: ["s24le"] } }));
  same(keepChoice(narrow, "48000"), "48000");
  same(keepChoice(narrow, "96000"), "");
  same(keepChoice(narrow, ""), "");
});

Deno.test("an input is its description and its channels", () => {
  same(inputText(input()), "Tascam DR-40X (2 channels)");
  same(inputText(input({ description: "", name: "x", channels: 1 })), "x (1 channel)");
});

Deno.test("a start sends only what was chosen, as numbers", () => {
  same(startBody({ device: null, rate: "", bits: "" }), {});
  same(startBody({ device: "alsa_input.tascam", rate: "", bits: "" }), { device: "alsa_input.tascam" });
  same(startBody({ device: "a", rate: "96000", bits: "24" }), { device: "a", rate: 96000, bits: 24 });
});

Deno.test("a peak is linear in, dBFS out for the bar; silence has no level", () => {
  same([0.5, 1, 0.1].map((p) => Math.round(peakDb(p) * 10) / 10), [-6, 0, -20]);
  same([0.0, -1].map(peakDb), [null, null]);
});

Deno.test("a meter is empty at the floor and full at 0 dBFS, and never out of range", () => {
  same([null, -60, -90, -30, 0, 3].map(meterPercent), [0, 0, 0, 50, 100, 100]);
});

Deno.test("a session in progress shows the clock, a bar per channel, and no warning while all is well", () => {
  same(recordingView(recording({ clips: 0 }), fmt), {
    elapsed: "1:11",
    meters: [
      { label: "ch1", percent: 90, hot: false },
      { label: "ch2", percent: 0, hot: false },
    ],
    warn: false,
  });
});

Deno.test("a long session shows hours; a hot channel is marked", () => {
  const v = recordingView(recording({ frames: 3726 * 48000, peaks: [0.95] }), fmt);
  same(v.elapsed, "1:02:06");
  same(v.meters[0].hot, true);
});

Deno.test("the time is whole seconds of the session's own rate", () => {
  same(recordingView(recording({ frames: 96000 * 90 + 95999, format: { rate: 96000, channels: 2, bits: 24 } }), fmt).elapsed, "1:30");
});

Deno.test("clips, lost frames and a clock that is not the input's warn; a clock not known yet does not", () => {
  same(recordingView(recording(), fmt).warn, true); // 2 clips
  same(recordingView(recording({ clips: 0, dropped_frames: 3 }), fmt).warn, true);
  same(recordingView(recording({ clips: 0, clock: { verdict: "not_bit_exact", driver: "x", graph_rate: 44100 } }), fmt).warn, true);
  same(recordingView(recording({ clips: 0, clock: { verdict: "unknown" } }), fmt).warn, false);
});

Deno.test("the follower goes on while it records and is done when it does not", () => {
  same(followKind({ status: recording(), lines: [] }), "progress");
  same(followKind({ status: idle(), lines: [] }), "done");
});

Deno.test("what is said once a session is over is the source's words, then that the list will have it", () => {
  same(stoppedLines(["Session s1 ...", "  clips: 2"]), ["Session s1 ...", "  clips: 2", APPEARS_NOTE]);
  same(stoppedLines([]), [APPEARS_NOTE]);
});

Deno.test("each refusal has its words, and the node's sentence where it has the numbers", () => {
  same(refusalText(refused("already_recording")), "A recording is already running on the node.");
  same(refusalText(refused("not_recording")), "Nothing is recording any more.");
  same(refusalText(refused("no_input"))?.startsWith("The node has no input"), true);
  same(refusalText(refused("several_inputs")), "The node has several inputs: choose one.");
  same(refusalText(refused("no_such_input")), "That input is gone. Choose another.");
  for (const name of ["unsupported_format", "not_enough_space", "sink_at_other_rate"]) same(refusalText(refused(name)), "node says " + name);
});

Deno.test("a failure that is not one of the source's refusals has no words of its own", () => {
  same(refusalText(refused("failed")), null);
  same(refusalText({ kind: "unavailable", message: "no source", detail: { reason: "no_source" } }), null);
  same(refusalText({ kind: "unreachable", message: "The node did not answer.", detail: {} }), null);
  same(refusalText(null), null);
  same(refusalText(new Error("x")), null);
});
