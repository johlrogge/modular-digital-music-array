// The gapless chain (gaplessChain.js): an item as parts played across the joins. Its pure helpers, then
// the chain itself on fake audio elements and a fake clock: the preload, the join, the global position,
// a seek across parts and the end. No page, no network, no real timers.
import {
  locate,
  globalPosition,
  PRELOAD_MS,
  HANDOFF_LEAD_MS,
  nextPart,
  preloadPart,
  handoffDelay,
  lengthsOf,
  gaplessChain,
} from "../static/js/gaplessChain.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

/* ------------------------------------------------------------ the pure helpers */

Deno.test("listen: a global position falls in the part that holds it, at the offset into it", () => {
  const lengths = [1000, 2500, 500];
  same(locate(lengths, 0), { index: 0, offset: 0 });
  same(locate(lengths, 999), { index: 0, offset: 999 });
  same(locate(lengths, 1000), { index: 1, offset: 0 });
  same(locate(lengths, 3499), { index: 1, offset: 2499 });
  same(locate(lengths, 3500), { index: 2, offset: 0 });
});

Deno.test("listen: a position before the start or past the end is clamped", () => {
  const lengths = [1000, 2500];
  same(locate(lengths, -50), { index: 0, offset: 0 });
  same(locate(lengths, 99999), { index: 1, offset: 2500 });
  same(locate([], 5), { index: 0, offset: 0 });
});

Deno.test("listen: a part of unknown length is skipped over by a seek", () => {
  same(locate([0, 2000], 0), { index: 1, offset: 0 });
  same(locate([1000, 0, 2000], 1000), { index: 2, offset: 0 });
});

Deno.test("listen: the global position is the parts before plus the offset", () => {
  const lengths = [1000, 2500, 500];
  same(globalPosition(lengths, 0, 300), 300);
  same(globalPosition(lengths, 2, 100), 3600);
  same(globalPosition(lengths, 1, 0), locate(lengths, 1000).offset + 1000);
});

Deno.test("gapless: the next part is the one after, and none after the last", () => {
  same(nextPart(3, 0), 1);
  same(nextPart(3, 1), 2);
  same(nextPart(3, 2), null);
  same(nextPart(1, 0), null);
});

Deno.test("gapless: the next part is loaded once the current one is near its end, and only once", () => {
  same(preloadPart(3, 0, null, PRELOAD_MS + 1), null);
  same(preloadPart(3, 0, null, PRELOAD_MS), 1);
  same(preloadPart(3, 0, null, 0), 1);
  same(preloadPart(3, 0, 1, 100), null);
  same(preloadPart(3, 1, 1, 100), 2); // what the spare holds is the part just played, not the next
  same(preloadPart(3, 2, null, 100), null);
});

Deno.test("gapless: the hand-off is timed to start the next part a lead before the end, never in the past", () => {
  same(handoffDelay(5000), 5000 - HANDOFF_LEAD_MS);
  same(handoffDelay(HANDOFF_LEAD_MS), 0);
  same(handoffDelay(3), 0);
  same(handoffDelay(-20), 0);
});

Deno.test("gapless: the lead is short, so the overlap at a join stays small and the tail is not cut", () => {
  same(HANDOFF_LEAD_MS, 20);
  const lengths = [1000, 2500];
  same(globalPosition(lengths, 1, 0), lengths[0]); // the next part starts where the last one ended
});

Deno.test("gapless: an unknown length is unbounded, so a track's file is never cut short or clamped to 0", () => {
  same(lengthsOf([{ url: "a", duration_ms: 1000 }, { url: "b", duration_ms: null }]), [1000, Infinity]);
  same(locate(lengthsOf([{ url: "t", duration_ms: null }]), 42_000), { index: 0, offset: 42_000 });
});

/* ------------------------------------------------------------ the chain, on fake elements */

/**
 * An <audio> element as far as the chain uses it. Setting `src` starts over as the browser does: no data,
 * paused, at 0. The test says when data arrives (`meta`), what time it is in the part (`at`), and fires
 * the events (`fire`).
 */
class FakeAudio {
  constructor() {
    this.attrs = new Map();
    this.currentTime = 0;
    this.paused = true;
    this.ended = false;
    this.readyState = 0;
    this.volume = 1;
    this.preload = "";
    this.error = null;
    this.plays = 0;
    this.listeners = new Map();
  }
  set src(url) {
    this.attrs.set("src", url);
    Object.assign(this, { paused: true, ended: false, readyState: 0, currentTime: 0, error: null });
  }
  get src() {
    return this.attrs.get("src") || "";
  }
  getAttribute(name) {
    return this.attrs.has(name) ? this.attrs.get(name) : null;
  }
  removeAttribute(name) {
    this.attrs.delete(name);
  }
  load() {
    Object.assign(this, { readyState: 0, ended: false, currentTime: 0 });
  }
  play() {
    this.paused = false;
    this.plays++;
    this.fire("play");
    return Promise.resolve();
  }
  pause() {
    if (this.paused) return;
    this.paused = true;
    this.fire("pause");
  }
  addEventListener(type, fn) {
    this.listeners.set(type, [...(this.listeners.get(type) || []), fn]);
  }
  fire(type) {
    (this.listeners.get(type) || []).forEach((fn) => fn({ target: this }));
  }
  /** The metadata came: it can seek. */
  meta() {
    this.readyState = 4;
    this.fire("loadedmetadata");
  }
  /** It has played to `s` seconds into its part. */
  at(s) {
    this.currentTime = s;
    this.fire("timeupdate");
  }
  /** It played to the end of its part. */
  end() {
    this.ended = true;
    this.paused = true;
    this.fire("ended");
  }
}

/** A clock that runs only when told: timers fire at `advance`. */
function fakeClock() {
  let now = 0;
  let id = 0;
  const timers = new Map();
  return {
    setTimer: (fn, ms) => (timers.set(++id, { fn, at: now + ms }), id),
    clearTimer: (t) => timers.delete(t),
    /** @param {number} ms */
    advance(ms) {
      now += ms;
      for (const [t, { fn, at }] of [...timers]) {
        if (at <= now) {
          timers.delete(t);
          fn();
        }
      }
    },
    pending: () => [...timers.values()].map((t) => t.at - now),
  };
}

const PARTS = [
  { url: "/api/recordings/r/parts/0", duration_ms: 60_000 },
  { url: "/api/recordings/r/parts/1", duration_ms: 30_000 },
  { url: "/api/recordings/r/parts/2", duration_ms: 10_000 },
];

function rig() {
  const made = [];
  const clock = fakeClock();
  const chain = gaplessChain({ make: () => (made.push(new FakeAudio()), made[made.length - 1]), setTimer: clock.setTimer, clearTimer: clock.clearTimer });
  /** The element that holds part `url`. */
  const holding = (n) => made.find((a) => a.getAttribute("src") === PARTS[n].url);
  return { made, clock, chain, holding };
}

Deno.test("chain: a load lands in the part the global position falls in, at the offset, once its metadata is in", () => {
  const { chain, made } = rig();
  same(made.map((a) => a.preload), ["auto", "auto"]);
  chain.load(PARTS, 75_000);
  same([chain.src, chain.paused, chain.readyState], [PARTS[1].url, true, 0]);
  made[0].meta();
  same([made[0].currentTime, chain.ms], [15, 75_000]);
});

Deno.test("chain: the next part is loaded into the spare PRELOAD_MS before the end, and only then", () => {
  const { chain, made } = rig();
  chain.load(PARTS, 0);
  made[0].meta();
  chain.play();
  made[0].at((60_000 - PRELOAD_MS - 1) / 1000);
  same(made[1].getAttribute("src"), null);
  made[0].at((60_000 - PRELOAD_MS) / 1000);
  same(made[1].getAttribute("src"), PARTS[1].url);
  same(made[1].paused, true); // loaded ahead, not playing
});

Deno.test("chain: the join starts the next part a lead before the end, swaps, and the global clock keeps rising", () => {
  const { chain, made, clock } = rig();
  chain.load(PARTS, 0);
  made[0].meta();
  chain.play();
  made[0].at(59);
  same(clock.pending(), [1000 - HANDOFF_LEAD_MS]);
  const before = chain.ms;
  clock.advance(1000 - HANDOFF_LEAD_MS);
  // The spare plays part 1; the outgoing element plays out its tail.
  same([made[1].paused, made[0].paused, chain.src], [false, false, PARTS[1].url]);
  same(chain.ms >= before, true);
  same(chain.ms, 60_000);
  made[1].at(5);
  same(chain.ms, 65_000);
  // The tail ends: that element is let go of, the chain plays on.
  made[0].end();
  same([made[0].getAttribute("src"), chain.paused, chain.ended], [null, false, false]);
});

Deno.test("chain: a background tab's slowed timer: the part's own end joins instead, loading the part when the spare had none", () => {
  const { chain, made, clock } = rig();
  chain.load(PARTS, 0);
  made[0].meta();
  chain.play();
  made[0].end(); // no timeupdate near the end came: nothing was loaded ahead
  same([chain.src, chain.paused, made[0].plays, clock.pending()], [PARTS[1].url, false, 2, []]);
  same(chain.ms, 60_000);
});

Deno.test("chain: the part's own end before the timer, with the next part loaded ahead: the spare takes over and the ended element is let go of", () => {
  const { chain, made, clock } = rig();
  chain.load(PARTS, 0);
  made[0].meta();
  chain.play();
  made[0].at(50);
  made[0].end();
  same([chain.src, made[1].paused, made[0].getAttribute("src"), clock.pending()], [PARTS[1].url, false, null, []]);
  same(chain.ms, 60_000);
});

Deno.test("chain: a part that failed to load ahead is loaded at the join, and only the playing element's error is passed on", () => {
  const { chain, made } = rig();
  const errors = [];
  chain.on("error", () => errors.push(chain.src));
  chain.load(PARTS, 0);
  made[0].meta();
  chain.play();
  made[0].at(50);
  made[1].fire("error"); // the spare's preload failed
  same([errors, made[1].getAttribute("src")], [[], null]);
  made[0].end();
  same([chain.src, made[0].getAttribute("src")], [PARTS[1].url, PARTS[1].url]);
  made[0].fire("error");
  same(errors, [PARTS[1].url]);
});

Deno.test("chain: a seek within the part moves the element; across parts it loads the part and plays on", () => {
  const { chain, made, holding } = rig();
  chain.load(PARTS, 0);
  made[0].meta();
  chain.play();
  chain.seek(30_000);
  same([made[0].currentTime, chain.ms], [30, 30_000]);
  chain.seek(95_000); // into part 2, at 5 s
  const el = holding(2);
  same([el === made[0], chain.paused, chain.src], [true, false, PARTS[2].url]);
  el.meta();
  same([el.currentTime, chain.ms], [5, 95_000]);
  // Back into part 0 while paused: loaded there, still paused.
  chain.pause();
  chain.seek(1_000);
  made[0].meta();
  same([chain.src, chain.paused, chain.ms], [PARTS[0].url, true, 1_000]);
});

Deno.test("chain: a seek before the metadata is in lands once it is", () => {
  const { chain, made } = rig();
  chain.load(PARTS, 0);
  chain.seek(20_000);
  same(made[0].currentTime, 0);
  made[0].meta();
  same(chain.ms, 20_000);
});

Deno.test("chain: ended only after the last part; a non-last part's end joins on", () => {
  const { chain, made, clock } = rig();
  chain.load(PARTS, 95_000);
  made[0].meta();
  chain.play();
  made[0].end();
  same([chain.ended, chain.paused, clock.pending()], [true, true, []]);
  same(made[0].plays, 1); // nothing after the last part
});

Deno.test("chain: a track is one part of unknown length: no preload, no join, its position is the element's", () => {
  const { chain, made, clock } = rig();
  chain.load([{ url: "/export/h", duration_ms: null }], 42_000);
  made[0].meta();
  chain.play();
  made[0].at(299);
  same([chain.ms, made[1].getAttribute("src"), clock.pending()], [299_000, null, []]);
  made[0].end();
  same(chain.ended, true);
});

Deno.test("chain: pause stops the hand-off timer; empty lets go of both elements", () => {
  const { chain, made, clock } = rig();
  chain.load(PARTS, 0);
  made[0].meta();
  chain.play();
  made[0].at(59);
  chain.pause();
  same(clock.pending(), []);
  chain.empty();
  same([made[0].getAttribute("src"), made[1].getAttribute("src"), chain.src], [null, null, null]);
});

Deno.test("chain: playing and seeked are passed on from the playing element only; the volume is both elements'", () => {
  const { chain, made } = rig();
  const heard = [];
  chain.on("playing", () => heard.push("playing"));
  chain.on("seeked", () => heard.push("seeked"));
  chain.load(PARTS, 0);
  made[1].fire("playing");
  made[0].fire("playing");
  made[0].fire("seeked");
  same(heard, ["playing", "seeked"]);
  chain.volume = 0.4;
  same([made[0].volume, made[1].volume, chain.volume], [0.4, 0.4, 0.4]);
});

/* ------------------------------------------------------------ the next track (#295) */

// Listen along offers the chain the track the node plays next (listenLogic's nextOf); the chain loads it
// into the spare PRELOAD_MS before the track ends (the rule a recording's parts use), starts it where
// the track ends, and plays on into it at the node's switch (join), without a reload.
const A = { url: "/export/a", duration_ms: null };
const B = { url: "/export/b", duration_ms: null };
const C = { url: "/export/c", duration_ms: null };
const AT = 300_000; // the node's length of track A
const after = (key, part) => ({ key, part, at: AT });

/** A plays at 280 s (PRELOAD_MS, 20 s, left), with metadata, playing. */
function playingA() {
  const r = rig();
  r.chain.load([A], 280_000);
  r.made[0].meta();
  r.chain.play();
  return r;
}

Deno.test("chain: the next track is loaded into the spare PRELOAD_MS before the track's end, by the parts' rule, and its start is timed at the end", () => {
  same(PRELOAD_MS, 20_000); // ADR-064 S3's 20 s, for a recording's parts too
  const { chain, made, clock } = rig();
  chain.load([A], 270_000);
  made[0].meta();
  chain.play();
  chain.follow(after("b", B));
  same([made[1].getAttribute("src"), chain.following], [null, "b"]); // offered early: not loaded yet
  made[0].at(279.999);
  same(made[1].getAttribute("src"), null);
  made[0].at(280);
  same([made[1].getAttribute("src"), made[1].paused, chain.following], [B.url, true, "b"]);
  same(clock.pending(), [20_000 - HANDOFF_LEAD_MS]);
  // Offered again on the next step: nothing is loaded twice.
  made[1].meta();
  chain.follow(after("b", B));
  same([made[1].readyState, made[1].getAttribute("src")], [4, B.url]);
});

Deno.test("chain: the track's end starts the next one, and the node's switch is joined without a reload", () => {
  const { chain, made, clock } = playingA();
  chain.follow(after("b", B));
  made[1].meta();
  same(chain.followingPlays, false);
  clock.advance(20_000 - HANDOFF_LEAD_MS);
  same([made[1].paused, made[1].plays, chain.src, chain.ms, chain.followingPlays], [false, 1, B.url, AT, true]);
  made[1].at(0.4);
  // The node switched to B: the chain is B's now, at B's own position, the same element playing on.
  chain.join([B], 400 + 150);
  same([chain.src, made[1].plays, made[1].currentTime, chain.ms, chain.following, chain.followingPlays], [B.url, 1, 0.4, 400, null, false]);
  // A's tail plays out and is let go of; B is unbounded again, nothing more to load.
  made[0].end();
  same([made[0].getAttribute("src"), chain.paused, clock.pending()], [null, false, []]);
});

Deno.test("chain: a switch before the track ends (Skip, or a browser behind) moves to the spare at the node's position and stops the rest of the track", () => {
  const { chain, made, clock } = playingA();
  chain.follow(after("b", B));
  made[1].meta();
  made[0].at(290);
  chain.join([B], 600);
  same([chain.src, made[1].paused, made[1].plays, made[1].currentTime], [B.url, false, 1, 0.6]);
  same([made[0].getAttribute("src"), made[0].paused, clock.pending(), chain.ms], [null, true, [], 600]);
});

Deno.test("chain: a switch while paused moves to the spare, paused", () => {
  const { chain, made } = playingA();
  chain.follow(after("b", B));
  made[1].meta();
  chain.pause();
  chain.join([B], 0);
  same([chain.src, chain.paused, made[1].plays], [B.url, true, 0]);
});

Deno.test("chain: another next track replaces the one in the spare; none lets it go and A is unbounded again", () => {
  const { chain, made, clock } = playingA();
  chain.follow(after("b", B));
  chain.follow(after("c", C));
  same([made[1].getAttribute("src"), chain.following, clock.pending()], [C.url, "c", [20_000 - HANDOFF_LEAD_MS]]);
  chain.follow(null);
  same([made[1].getAttribute("src"), chain.following, clock.pending()], [null, null, []]);
  made[0].end();
  same(chain.ended, true);
});

Deno.test("chain: a load of another item drops the next track, and a join with nothing followed is a load", () => {
  const { chain, made } = playingA();
  chain.follow(after("b", B));
  chain.load([C], 5_000);
  same([chain.src, made[1].getAttribute("src"), chain.following], [C.url, null, null]);
  chain.join([B], 1_000);
  made[0].meta();
  same([chain.src, made[0].currentTime, made[1].getAttribute("src")], [B.url, 1, null]);
});

Deno.test("chain: once the next track plays, another offer is not taken: the node's switch decides", () => {
  const { chain, made, clock } = playingA();
  chain.follow(after("b", B));
  clock.advance(20_000);
  chain.follow(after("c", C));
  chain.follow(null);
  same([chain.src, chain.following, made[1].paused], [B.url, "b", false]);
});

Deno.test("chain: a next track that failed to load ahead is loaded at the track's end", () => {
  const { chain, made } = playingA();
  chain.follow(after("b", B));
  made[1].fire("error");
  same(made[1].getAttribute("src"), null);
  made[0].end();
  same([chain.src, chain.paused, chain.ms], [B.url, false, AT]);
});

Deno.test("chain: a recording's parts are untouched by the next track: it comes after the last part", () => {
  const { chain, made } = rig();
  chain.load(PARTS, 0);
  made[0].meta();
  chain.play();
  made[0].at(50); // part 1 goes into the spare, as without a next track
  same(made[1].getAttribute("src"), PARTS[1].url);
  chain.follow({ key: "b", part: B, at: 100_000 });
  same([made[1].getAttribute("src"), chain.following], [PARTS[1].url, "b"]);
});
