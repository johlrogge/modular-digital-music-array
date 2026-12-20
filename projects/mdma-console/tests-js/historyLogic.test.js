// Recently played (ADR-017 §2.10): the pages of GET /api/history, the cursor "More" sends, the rows
// drawn from them, and when a start of play reloads them. The loader takes the fetch as a parameter;
// nothing here needs a DOM.
import { reason } from "../static/js/errors.js";
import { HISTORY_PAGE, historyUrl, historyLoader, historyRows, playedText, startedAPlay } from "../static/js/historyLogic.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const play = (hash, at_ms) => ({ hash, at_ms });
const failure = (status) => Object.assign(new Error("HTTP " + status), { status });

/** A get() that answers `pages` in turn and records the paths it was asked for. */
function node(pages) {
  const paths = [];
  const get = (path) => {
    paths.push(path);
    const page = pages[paths.length - 1];
    return page instanceof Error ? Promise.reject(page) : Promise.resolve(page);
  };
  return { get, paths };
}

Deno.test("the first page asks for fifty from the newest, More continues after the last play shown", () => {
  same(HISTORY_PAGE, 50);
  same(historyUrl(null), "/api/history?limit=50");
  same(historyUrl(play("sha256:ab", 1700000000123)), "/api/history?limit=50&before=1700000000123&before_hash=sha256%3Aab");
});

Deno.test("More pages with the cursor the node gave, and the pages add up newest first", async () => {
  const n = node([
    { plays: [play("a", 300), play("b", 200)], next: play("b", 200) },
    { plays: [play("c", 100)], next: null },
  ]);
  const h = historyLoader(n.get);
  same(h.state().more, false); // nothing loaded: nothing to continue
  await h.reload();
  same(h.state().rows, [play("a", 300), play("b", 200)]);
  same(h.state().more, true);
  await h.more();
  same(n.paths, ["/api/history?limit=50", "/api/history?limit=50&before=200&before_hash=b"]);
  same(h.state().rows.map((r) => r.hash), ["a", "b", "c"]);
  same(h.state().more, false);
  await h.more(); // nothing older: no request
  same(n.paths.length, 2);
});

Deno.test("a reload starts over from the newest and drops what was shown", async () => {
  const n = node([
    { plays: [play("a", 300)], next: play("a", 300) },
    { plays: [play("z", 900), play("a", 300)], next: null },
  ]);
  const h = historyLoader(n.get);
  await h.reload();
  await h.reload();
  same(n.paths, ["/api/history?limit=50", "/api/history?limit=50"]);
  same(h.state().rows.map((r) => r.hash), ["z", "a"]);
});

Deno.test("an answer that arrives after a reload is dropped, never mixed in", async () => {
  const waiting = [];
  const get = (path) => new Promise((resolve) => waiting.push([path, resolve]));
  const h = historyLoader(get);
  const first = h.reload();
  const second = h.reload();
  waiting[1][1]({ plays: [play("new", 2)], next: null });
  await second;
  waiting[0][1]({ plays: [play("old", 1)], next: play("old", 1) });
  await first;
  same(h.state().rows.map((r) => r.hash), ["new"]);
  same(h.state().more, false);
});

Deno.test("a failed first load shows no rows, says why, and Retry loads the first page again", async () => {
  const n = node([failure(502), { plays: [play("a", 300)], next: null }]);
  const h = historyLoader(n.get);
  await h.reload();
  same([h.state().rows, h.state().error.message, h.state().failed, h.state().loaded], [[], "HTTP 502", "reload", false]);
  await h.retry();
  same(n.paths, ["/api/history?limit=50", "/api/history?limit=50"]);
  same([h.state().rows.map((r) => r.hash), h.state().error, h.state().failed], [["a"], null, null]);
});

Deno.test("a failed reload keeps the rows, and Retry reloads from the newest (not More)", async () => {
  const n = node([
    { plays: [play("a", 300)], next: play("a", 300) },
    failure(503),
    { plays: [play("z", 900), play("a", 300)], next: null },
  ]);
  const h = historyLoader(n.get);
  await h.reload();
  await h.reload();
  same([h.state().rows.map((r) => r.hash), h.state().failed, h.state().more], [["a"], "reload", true]);
  await h.retry();
  same(n.paths[2], "/api/history?limit=50");
  same([h.state().rows.map((r) => r.hash), h.state().failed], [["z", "a"], null]);
});

Deno.test("a failed More keeps the rows, and Retry asks for the same page again", async () => {
  const n = node([
    { plays: [play("a", 300)], next: play("a", 300) },
    failure(502),
    { plays: [play("b", 200)], next: null },
  ]);
  const h = historyLoader(n.get);
  await h.reload();
  await h.more();
  same([h.state().rows.map((r) => r.hash), h.state().error.message, h.state().failed, h.state().more], [["a"], "HTTP 502", "more", true]);
  await h.retry();
  same(n.paths[1], n.paths[2]);
  same([h.state().rows.map((r) => r.hash), h.state().error, h.state().failed], [["a", "b"], null, null]);
});

Deno.test("a failure keeps the error itself: a 500 is told in errors.js's wording", async () => {
  const h = historyLoader(node([failure(500)]).get);
  await h.reload();
  same(reason(h.state().error), "The node hit a problem. Try again in a moment.");
});

Deno.test("Retry with nothing failed asks for nothing", async () => {
  const n = node([{ plays: [], next: null }]);
  const h = historyLoader(n.get);
  await h.reload();
  await h.retry();
  same(n.paths.length, 1);
});

Deno.test("rows are the tracks the catalogue knows, a placeholder for one it lacks, each with its play time", () => {
  const tracks = new Map([["a", { hash: "a", title: "Alpha", artist: "X" }]]);
  const rows = historyRows([play("a", 300), play("gone", 200), play("a", 100)], tracks);
  same(rows.map((r) => [r.hash, r.at, r.playedAt]), [["a", 0, 300], ["gone", 1, 200], ["a", 2, 100]]);
  same(rows[0].title, "Alpha");
  same(rows[1].title, null); // placeholderTrack: the row still shows, by its hash
});

Deno.test("the played-at text is the console's relative time", () => {
  const now = 10_000_000;
  same(playedText({ playedAt: now - 20_000 }, now), "just now");
  same(playedText({ playedAt: now - 5 * 60_000 }, now), "5 min ago");
  same(playedText({ playedAt: now - 3 * 3_600_000 }, now), "3 h ago");
});

Deno.test("a start of play reloads: another track, or the same one again from idle", () => {
  const idle = { state: "idle", now: null, preview: null };
  const a = { state: "playing", now: "a", preview: null };
  same(startedAPlay(idle, a), true);
  same(startedAPlay(a, { ...a, now: "b" }), true); // skip, or play now over a track
  same(startedAPlay({ state: "paused", now: "a", preview: null }, { ...a, now: "b" }), true);
  // The same track played again after it ended: idle in between.
  same(startedAPlay({ ...idle, now: null }, a), true);
  same(startedAPlay(null, a), true); // the first state the page sees, already playing
});

Deno.test("no reload for what is no new play: pause, resume, seek, stop, or a poll that changed nothing", () => {
  const a = { state: "playing", now: "a", preview: null };
  same(startedAPlay(a, { ...a }), false);
  same(startedAPlay(a, { ...a, state: "paused" }), false);
  same(startedAPlay({ ...a, state: "paused" }, a), false);
  same(startedAPlay(a, { state: "idle", now: null, preview: null }), false);
  same(startedAPlay(null, null), false);
});

Deno.test("no reload when a preview starts or ends: it records no play", () => {
  const a = { state: "playing", now: "a", preview: null };
  const previewing = { state: "playing", now: "p", preview: { back_to: "a" } };
  same(startedAPlay(a, previewing), false);
  same(startedAPlay(previewing, a), false); // back to the held track: not a start
  same(startedAPlay(previewing, { state: "idle", now: null, preview: null }), false); // back to nothing
  // A preview over nothing, and going back to it ending, never reloads either.
  same(startedAPlay({ state: "idle", now: null, preview: null }, previewing), false);
  same(startedAPlay(previewing, { ...previewing, now: "q" }), false); // a second preview replaces the first
});
