// The Record panel's decisions and words: no page, no network, no timers.
import {
  NOT_INSTALLED,
  isNotInstalled,
  chooseInput,
  depthsOf,
  ratesOf,
  rateText,
  rateChoices,
  depthChoices,
  inputText,
  keepChoice,
  startBody,
  peakText,
  meterPercent,
  bytesText,
  verdictLine,
  recordingView,
  followKind,
  stoppedLines,
  APPEARS_NOTE,
  hasAppeared,
  listGiveUp,
  LIST_GIVE_UP_MS,
  startText,
  stopText,
} from "../static/js/captureLogic.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const apiError = (status, body) => Object.assign(new Error("api"), { status, body });
const input = (o = {}) => ({ name: "alsa_input.tascam", description: "Tascam DR-40X", channels: 2, offered: { rates: [96000, 44100, 48000], formats: ["s24le", "f32le", "s16le", "s24_32le"] }, ...o });
const view = (o = {}) => ({
  state: "recording",
  session: "s1",
  device: "tascam",
  elapsed_seconds: 71,
  part: 1,
  parts: 1,
  free_bytes: 5_000_000_000,
  dropped_frames: 0,
  peaks_dbfs: [-6, null],
  clips: 2,
  bit_exact: true,
  lines: ["Recording s1 from tascam (48000 Hz, 24-bit, 2 channels)", "  clips: 2", "  bit-exact: yes (driver = tascam)"],
  last: null,
  ...o,
});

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
  same(depthsOf(input({ offered: { rates: [48000], formats: ["f32le", "f64be"] } })), []);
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

Deno.test("a peak is dBFS to one decimal, or silent", () => {
  same(peakText(-6), "-6.0 dBFS");
  same(peakText(-0.25), "-0.3 dBFS");
  same(peakText(null), "silent");
});

Deno.test("a meter is empty at the floor and full at 0 dBFS, and never out of range", () => {
  same([null, -60, -90, -30, 0, 3].map(meterPercent), [0, 0, 0, 50, 100, 100]);
});

Deno.test("free space is in decimal units", () => {
  same([0, 999, 1500, 5_000_000_000, 1_200_000_000_000].map(bytesText), ["0 B", "999 B", "1.5 kB", "5.0 GB", "1.2 TB"]);
});

Deno.test("the clock verdict is the node's line without its indent", () => {
  same(verdictLine(view().lines), "bit-exact: yes (driver = tascam)");
  same(verdictLine(["Not recording"]), null);
});

Deno.test("a session in progress reads as elapsed, part, space, meters, clips and the verdict", () => {
  same(recordingView(view()), {
    elapsed: "1:11",
    part: "part 1 of 1",
    free: "5.0 GB free",
    meters: [
      { label: "ch1", text: "-6.0 dBFS", percent: 90, hot: false },
      { label: "ch2", text: "silent", percent: 0, hot: false },
    ],
    clips: "2 clips",
    clipped: true,
    dropped: null,
    verdict: "bit-exact: yes (driver = tascam)",
    notExact: false,
  });
});

Deno.test("a long session shows hours, and a hot channel and a lost frame are marked", () => {
  const v = recordingView(view({ elapsed_seconds: 3726, peaks_dbfs: [-0.5], dropped_frames: 3, clips: 0, bit_exact: false, part: 2, parts: 2 }));
  same(v.elapsed, "1:02:06");
  same(v.part, "part 2 of 2");
  same(v.meters[0].hot, true);
  same(v.dropped, "3 dropped frames");
  same(v.clipped, false);
  same(v.notExact, true);
});

Deno.test("a clock not known yet is not a warning", () => {
  const v = recordingView(view({ bit_exact: null, lines: ["  bit-exact: not known yet"] }));
  same(v.notExact, false);
  same(v.verdict, "bit-exact: not known yet");
});

Deno.test("a part count that is behind the part is shown at least as far as the part", () => {
  same(recordingView(view({ part: 3, parts: 1 })).part, "part 3 of 3");
});

Deno.test("the follower goes on while it records and is done when it does not", () => {
  same(followKind(view()), "progress");
  same(followKind(view({ state: "idle" })), "done");
});

Deno.test("a stop says how the session went and that the list will have it", () => {
  same(stoppedLines(view({ state: "idle", last: ["Session s1 from tascam: 1m11s of 48000 Hz, 24-bit, 2 channels in 1 part, stopped as asked", "  clips: 2"] })), [
    "Session s1 from tascam: 1m11s of 48000 Hz, 24-bit, 2 channels in 1 part, stopped as asked",
    "clips: 2",
    APPEARS_NOTE,
  ]);
  same(stoppedLines(view({ state: "idle" })), [APPEARS_NOTE]);
});

Deno.test("a status that found the session over tells it from the lines after 'Last session:'", () => {
  const lines = ["Not recording", "Last session:", "  Session s1 from tascam: 1m05s of 48000 Hz, 24-bit, 2 channels in 1 part, stopped: the disk is nearly full", "    clips: 0"];
  same(stoppedLines(view({ state: "idle", lines })), ["Session s1 from tascam: 1m05s of 48000 Hz, 24-bit, 2 channels in 1 part, stopped: the disk is nearly full", "clips: 0", APPEARS_NOTE]);
  same(stoppedLines(view({ state: "idle", lines: ["Not recording"] })), [APPEARS_NOTE]);
});

Deno.test("the list has the recording once it is longer than it was at the stop", () => {
  same(hasAppeared(3, [1, 2, 3]), false);
  same(hasAppeared(3, [1, 2, 3, 4]), true);
  same(hasAppeared(0, []), false);
});

Deno.test("the list is given up on after the allowed time, not before", () => {
  same(listGiveUp({ elapsed: LIST_GIVE_UP_MS - 1 }), false);
  same(listGiveUp({ elapsed: LIST_GIVE_UP_MS }), true);
});

Deno.test("a node without the plugin is told from one that cannot be reached", () => {
  same(isNotInstalled(apiError(503, { error: "the capture plugin isn't installed or running", reason: "no_capture_source" })), true);
  same(isNotInstalled(apiError(503, { error: "Gateway not available" })), false);
  same(isNotInstalled(apiError(404, { reason: "no_capture_source" })), false);
  same(isNotInstalled(null), false);
  same(NOT_INSTALLED[1].includes("mdma-capture"), true);
});

Deno.test("each refusal of a start has its words, and the node's sentence where it has the numbers", () => {
  const refusal = (reason, extra = {}) => apiError(409, { reason, error: "node says " + reason, ...extra });
  same(startText(refusal("already_recording")), "A recording is already running on the node.");
  same(startText(refusal("no_input")).startsWith("The node has no input"), true);
  same(startText(refusal("several_inputs")), "The node has several inputs: choose one.");
  same(startText(refusal("no_such_input")), "That input is gone. Choose another.");
  for (const reason of ["unsupported_format", "not_enough_space", "sink_at_other_rate"]) same(startText(refusal(reason)), "node says " + reason);
});

Deno.test("a stop with nothing to stop says so, and a failure with no reason is told as a failure", () => {
  same(stopText(apiError(409, { reason: "not_recording", error: "nothing is recording" })), "Nothing is recording any more.");
  same(stopText(apiError(502, { reason: "failed", error: "capture failed: pipewire is gone" })), "Couldn't stop recording: capture failed: pipewire is gone");
  same(startText(apiError(0)), "Couldn't start recording: The node did not answer.");
});
