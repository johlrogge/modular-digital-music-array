/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Listen along follows a recording the node plays (#237 slice 3, ADR-064 S5): listen.js asks the listen
// route for the recording's parts and plays them through the gapless chain, at the node's position and
// across a part join; a recording the route refuses shows the route's words. listen.js and core.js on an
// in-memory page; fetch is stubbed, <audio> is a fake the test drives, and the clock moves when told.
import { Browser, install } from "./fakeBrowser.ts";
import { assertEquals, settle } from "./fakeNode.ts";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const doc = new Browser();
install(doc);
g.setInterval = () => 0;
let nowMs = 1_000;
performance.now = () => nowMs;
const kept = new Map<string, string>();
g.localStorage = { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v) };

/** An <audio> element as far as the page uses it; setting `src` starts over, as the browser does. */
class FakeAudio {
  attrs = new Map<string, string>();
  currentTime = 0;
  paused = true;
  ended = false;
  readyState = 0;
  volume = 1;
  preload = "";
  error = null;
  listeners = new Map<string, ((e: unknown) => void)[]>();
  constructor() {
    made.push(this);
  }
  set src(url: string) {
    this.attrs.set("src", url);
    Object.assign(this, { paused: true, ended: false, readyState: 0, currentTime: 0 });
  }
  getAttribute(name: string) {
    return this.attrs.get(name) ?? null;
  }
  removeAttribute(name: string) {
    this.attrs.delete(name);
  }
  load() {}
  play() {
    this.paused = false;
    this.fire("play");
    return Promise.resolve();
  }
  pause() {
    this.paused = true;
  }
  addEventListener(type: string, fn: (e: unknown) => void) {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), fn]);
  }
  fire(type: string) {
    (this.listeners.get(type) ?? []).forEach((fn) => fn({ target: this }));
  }
  /** The metadata came, and it plays once asked to. */
  ready() {
    this.readyState = 4;
    this.fire("loadedmetadata");
    if (!this.paused) this.fire("playing");
  }
  at(s: number) {
    this.currentTime = s;
    this.fire("timeupdate");
  }
  end() {
    Object.assign(this, { ended: true, paused: true });
    this.fire("ended");
  }
}
const made: FakeAudio[] = [];
g.Audio = FakeAudio;

const toggle = doc.el("button", { "data-listen": "" });
const note = doc.el("span", { "data-listen-note": "" });
doc.body.append(toggle, note);

const asked: string[] = [];
const answers = new Map<string, { status: number; body: unknown }>();
g.fetch = (path: string) => {
  asked.push(path);
  const a = answers.get(path) ?? { status: 503, body: { error: "not stubbed" } };
  return Promise.resolve(new Response(JSON.stringify(a.body), { status: a.status }));
};

const core = await import("../static/js/core.js");
const listen = await import("../static/js/listen.js");
listen.init();

const B = "sha256:" + "b".repeat(64);
const GONE = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";
const LIVE = "2c3d4e5f-6071-4829-93a4-b5c6d7e8f9a0";
const listenOf = (id: string) => "/api/recordings/" + id + "/listen";
const partOf = (id: string, n: number) => "/api/recordings/" + id + "/parts/" + n;

/** The player as the node answers while recording `id` plays at global `at` ms, held over B. */
const playing = (id: string, at: number) => ({
  state: "playing",
  now: { recording: id },
  queue: [],
  output: "running",
  muted: false,
  position_ms: at,
  duration_ms: 90_000,
  preview: { back_to: B, back_at_ms: 151_000, back_transport: "playing" },
  recording: null,
});
/** A position update of what plays, `ms` later on the clock. */
const tick = (hash: unknown, position_ms: number, later = 1_000) => {
  nowMs += later;
  core.handleServerEvent({ type: "PositionUpdate", hash, position_ms, duration_ms: 90_000 });
};
/** The elements holding a source, by address. */
const holding = (url: string) => made.filter((a) => a.getAttribute("src") === url);

Deno.test("a recording the listen route refuses: the toggle says the route's words, nothing is loaded, it is not asked again", async () => {
  const words = "the audio of that recording is not on the node";
  answers.set(listenOf(GONE), { status: 404, body: { error: words } });
  core.applyPlayer(playing(GONE, 10_000));
  toggle.click(); // listening along starts, inside the press
  await settle();
  assertEquals([note.textContent, note.hidden], [words, false]);
  tick({ recording: GONE }, 11_000);
  await settle();
  assertEquals(asked, [listenOf(GONE)]); // once, and never /export/recording:…
  assertEquals(made.filter((a) => a.getAttribute("src")).length, 0);
});

Deno.test("a recording plays through the chain at the node's position, in step across the join of its parts, and the track comes back after it", async () => {
  asked.splice(0);
  answers.set(listenOf(LIVE), { status: 200, body: { parts: [{ url: partOf(LIVE, 0), duration_ms: 60_000 }, { url: partOf(LIVE, 1), duration_ms: 30_000 }], duration_ms: 90_000 } });
  core.applyPlayer(playing(LIVE, 58_000));
  await settle();
  assertEquals([asked, note.textContent], [[listenOf(LIVE)], ""]);
  // The parts came: part 0 is loaded at once, at the node's position plus the lead (150 ms to start).
  const [first] = holding(partOf(LIVE, 0));
  first.ready();
  assertEquals([first.paused, first.currentTime], [false, 58.15]);
  first.at(58.9);
  tick({ recording: LIVE }, 59_000);
  // Under 15 s left: part 1 is loaded ahead into the other element, not playing yet.
  const [spare] = holding(partOf(LIVE, 1));
  assertEquals([spare.paused, first.currentTime], [true, 58.9]);
  // The join (a background tab's slowed timer: the part's own end): the spare takes over, no reload.
  first.end();
  spare.ready();
  spare.at(0.4);
  assertEquals([spare.paused, holding(partOf(LIVE, 0)).length], [false, 0]);
  // The node is past the join too: the same global position, so nothing is sought.
  tick({ recording: LIVE }, 60_400);
  spare.at(1.4);
  tick({ recording: LIVE }, 61_400);
  spare.at(2.4);
  tick({ recording: LIVE }, 62_400);
  assertEquals([spare.currentTime, spare.paused, asked], [2.4, false, [listenOf(LIVE)]]);
  // The element stalls: 2 s behind is brought back at once to the node's global position, inside part 1,
  // plus the lead (105 ms: the first start took no time on this clock, 150 + 0.3 × (0 − 150)).
  for (const ms of [63_400, 64_400]) tick({ recording: LIVE }, ms);
  assertEquals([spare.currentTime, holding(partOf(LIVE, 1)).length], [(64_400 + 105 - 60_000) / 1000, 1]);
  // The recording ended on the node: the held track comes back, and listening along follows it there.
  core.applyPlayer({ state: "playing", now: B, queue: [], output: "running", muted: false, position_ms: 151_000, duration_ms: 300_000, preview: null, recording: null });
  const [track] = holding("/export/" + encodeURIComponent(B));
  track.ready();
  assertEquals([track.paused, track.currentTime, holding(partOf(LIVE, 1)).length], [false, (151_000 + 105) / 1000, 0]);
});
