/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Listen along follows a recording the node plays (#237 slice 3, ADR-064 S5): listen.js asks the listen
// route for the recording's parts and plays them through the gapless chain, at the node's position and
// across a part join; a recording the route refuses shows the route's words, one it can't answer for now
// says so while it lasts, and a part whose file is gone is refused. listen.js and core.js on an in-memory
// page; fetch is stubbed, <audio> is a fake the test drives, and the clock and timers move when told.
// Each test starts listening afresh (`start`), so each passes alone and in any order.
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
// Deno's own localStorage is kept on disk between runs (a saved "on" would restore as waiting), and a plain
// assignment does not replace it: defined over it, in memory.
Object.defineProperty(globalThis, "localStorage", {
  configurable: true,
  value: { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v) },
});
/** The timers asked for: they fire only when a test fires them. */
const timers: { fn: () => void; ms: number }[] = [];
g.setTimeout = (fn: () => void, ms: number) => timers.push({ fn, ms });
g.clearTimeout = () => {};

/** An <audio> element as far as the page uses it; setting `src` starts over, as the browser does. */
class FakeAudio {
  attrs = new Map<string, string>();
  currentTime = 0;
  paused = true;
  ended = false;
  readyState = 0;
  volume = 1;
  preload = "";
  error: { code: number } | null = null;
  listeners = new Map<string, ((e: unknown) => void)[]>();
  constructor() {
    made.push(this);
  }
  set src(url: string) {
    this.attrs.set("src", url);
    Object.assign(this, { paused: true, ended: false, readyState: 0, currentTime: 0, error: null });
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
  /**
   * The metadata came LEAD ms after the request, and it plays once asked to. Every start takes exactly the
   * lead, so the measured lead stays LEAD whatever ran before.
   */
  ready() {
    nowMs += LEAD;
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
const LEAD = 150; // listenLogic's LEAD_START_MS

const toggle = doc.el("button", { "data-listen": "" });
const note = doc.el("span", { "data-listen-note": "" });
doc.body.append(toggle, note);

type Answer = { status: number; body: unknown } | "hang";
const asked: string[] = [];
const answers = new Map<string, Answer>();
g.fetch = (path: string, init?: { method?: string; signal?: AbortSignal }) => {
  const method = init?.method ?? "GET";
  asked.push(method === "GET" ? path : method + " " + path);
  const a = answers.get(method + " " + path) ?? { status: 503, body: { error: "not stubbed" } };
  if (a === "hang") {
    // Answers nothing; only giving up ends it, as a fetch does.
    return new Promise((_, reject) => init?.signal?.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError"))));
  }
  return Promise.resolve(new Response(method === "HEAD" ? null : JSON.stringify(a.body), { status: a.status }));
};

const core = await import("../static/js/core.js");
const listen = await import("../static/js/listen.js");
listen.init();

const B = "sha256:" + "b".repeat(64);
const listenOf = (id: string) => "/api/recordings/" + id + "/listen";
const partOf = (id: string, n: number) => "/api/recordings/" + id + "/parts/" + n;
const twoParts = (id: string) => ({ status: 200, body: { parts: [{ url: partOf(id, 0), duration_ms: 60_000 }, { url: partOf(id, 1), duration_ms: 30_000 }], duration_ms: 90_000 } });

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

/**
 * Listening along starts afresh on `player`, with the node answering `stubbed` (by "METHOD path"): an
 * earlier test's listening is pressed off first (a fresh follower, its files let go of), then the press
 * that starts it, which asks for the recording's parts.
 */
async function start(player: unknown, stubbed: Record<string, Answer>) {
  if (toggle.getAttribute("aria-pressed") === "true") toggle.click();
  asked.splice(0);
  timers.splice(0);
  answers.clear();
  for (const [key, a] of Object.entries(stubbed)) answers.set(key, a);
  core.applyPlayer(player);
  toggle.click();
  await settle();
}

/** A position update of what plays, `later` ms later on the clock. */
const tick = async (hash: unknown, position_ms: number, later = 1_000) => {
  nowMs += later;
  core.handleServerEvent({ type: "PositionUpdate", hash, position_ms, duration_ms: 90_000 });
  await settle();
};
/** The elements holding a source, by address. */
const holding = (url: string) => made.filter((a) => a.getAttribute("src") === url);

Deno.test("a recording the listen route refuses: the toggle says the route's words, nothing is loaded, it is not asked again", async () => {
  const id = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";
  const words = "the audio of that recording is not on the node";
  await start(playing(id, 10_000), { ["GET " + listenOf(id)]: { status: 404, body: { error: words } } });
  assertEquals([note.textContent, note.hidden], [words, false]);
  await tick({ recording: id }, 11_000);
  assertEquals(asked, [listenOf(id)]); // once, and never /export/recording:…
  assertEquals(made.filter((a) => a.getAttribute("src")).length, 0);
});

Deno.test("a recording plays through the chain at the node's position, in step across the join of its parts, and the track comes back after it", async () => {
  const id = "2c3d4e5f-6071-4829-93a4-b5c6d7e8f9a0";
  await start(playing(id, 58_000), { ["GET " + listenOf(id)]: twoParts(id) });
  assertEquals([asked, note.textContent], [[listenOf(id)], ""]);
  // The parts came: part 0 is loaded at once, at the node's position plus the lead.
  const [first] = holding(partOf(id, 0));
  first.ready();
  assertEquals([first.paused, first.currentTime], [false, (58_000 + LEAD) / 1000]);
  first.at(59);
  await tick({ recording: id }, 59_000);
  // Under 15 s left: part 1 is loaded ahead into the other element, not playing yet.
  const [spare] = holding(partOf(id, 1));
  assertEquals([spare.paused, first.currentTime], [true, 59]);
  // The join (a background tab's slowed timer: the part's own end): the spare takes over, no reload.
  first.end();
  spare.ready();
  spare.at(0.4);
  assertEquals([spare.paused, holding(partOf(id, 0)).length], [false, 0]);
  // The node is past the join too: the same global position, so nothing is sought.
  await tick({ recording: id }, 60_400);
  spare.at(1.4);
  await tick({ recording: id }, 61_400);
  spare.at(2.4);
  await tick({ recording: id }, 62_400);
  assertEquals([spare.currentTime, spare.paused, asked], [2.4, false, [listenOf(id)]]);
  // The element stalls: 2 s behind is brought back at once to the node's global position, inside part 1.
  for (const ms of [63_400, 64_400]) await tick({ recording: id }, ms);
  assertEquals([spare.currentTime, holding(partOf(id, 1)).length], [(64_400 + LEAD - 60_000) / 1000, 1]);
  // The recording ended on the node: the held track comes back, and listening along follows it there.
  core.applyPlayer({ state: "playing", now: B, queue: [], output: "running", muted: false, position_ms: 151_000, duration_ms: 300_000, preview: null, recording: null });
  const [track] = holding("/export/" + encodeURIComponent(B));
  track.ready();
  assertEquals([track.paused, track.currentTime, holding(partOf(id, 1)).length], [false, (151_000 + LEAD) / 1000, 0]);
});

Deno.test("a listen route that can't answer for now: the toggle says so while it lasts, one try per update, and the recording plays once it answers", async () => {
  const id = "3d4e5f60-7182-4930-a4b5-c6d7e8f9a0b1";
  await start(playing(id, 10_000), { ["GET " + listenOf(id)]: { status: 503, body: { error: "the library did not answer" } } });
  assertEquals([note.textContent, note.hidden], ["Couldn't load that recording: the library did not answer (trying again)", false]);
  await tick({ recording: id }, 11_000);
  assertEquals(asked, [listenOf(id), listenOf(id)]); // asked again at the update, once
  assertEquals(made.filter((a) => a.getAttribute("src")).length, 0);
  answers.set("GET " + listenOf(id), twoParts(id));
  await tick({ recording: id }, 12_000);
  assertEquals([asked.length, note.textContent, holding(partOf(id, 0)).length], [3, "", 1]);
});

Deno.test("a listen answer that never comes is given up after LISTEN_TIMEOUT_MS: the toggle says so, and the next update asks again", async () => {
  const id = "4e5f6071-8293-4a41-b5c6-d7e8f9a0b1c2";
  await start(playing(id, 10_000), { ["GET " + listenOf(id)]: "hang" });
  assertEquals([asked, note.textContent], [[listenOf(id)], ""]);
  await tick({ recording: id }, 11_000);
  assertEquals(asked.length, 1); // still waiting for it: not asked twice
  const giveUp = timers.filter((t) => t.ms === 10_000);
  assertEquals(giveUp.length, 1);
  giveUp[0].fn();
  await settle();
  assertEquals(note.textContent, "Couldn't load that recording: the node took too long to answer (trying again)");
  answers.set("GET " + listenOf(id), twoParts(id));
  await tick({ recording: id }, 12_000);
  assertEquals([asked.length, note.textContent, holding(partOf(id, 0)).length], [2, "", 1]);
});

Deno.test("a part whose file is gone: the node is asked about it (a HEAD), and the recording is refused in a recording's words", async () => {
  const id = "5f607182-93a4-4b52-c6d7-e8f9a0b1c2d3";
  await start(playing(id, 10_000), { ["GET " + listenOf(id)]: twoParts(id), ["HEAD " + partOf(id, 0)]: { status: 404, body: null } });
  const [first] = holding(partOf(id, 0));
  first.error = { code: 4 }; // MEDIA_ERR_SRC_NOT_SUPPORTED: what a 404 on a media source reads as
  first.fire("error");
  await settle();
  assertEquals([asked, note.textContent, note.hidden], [[listenOf(id), "HEAD " + partOf(id, 0)], "That recording's file is gone from the node", false]);
  // Not tried again while the node plays it.
  await tick({ recording: id }, 11_000);
  assertEquals([asked.length, first.paused], [2, true]);
});
