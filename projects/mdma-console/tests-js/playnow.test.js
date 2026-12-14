// Play now is always offered and always plays; opening a row or a menu never touches playback.
// fetch is stubbed; the DOM does not exist, so only what needs none is exercised.
import { store, actions, setOf } from "../static/js/core.js";
import { trackMenuItems, enterAction, PLAY_NOW_QUICK } from "../static/js/lists.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const STATES = [
  ["idle", null],
  ["playing", null],
  ["paused", null],
  ["playing", { back_to: null }], // a preview over nothing
];
const track = (hash) => ({ hash, title: "T " + hash, artist: "A", album: "B", key: null });

/** Run `fn` with the player in `state` (and `preview`) and fetch recording; resolves to the [path, body] of each request. */
async function requests(state, preview, fn) {
  const calls = [];
  const saved = [globalThis.fetch, store.player];
  globalThis.fetch = (path, init) => {
    calls.push([path, init.body ? JSON.parse(init.body) : null]);
    return Promise.resolve(new Response("{}", { status: 200 }));
  };
  store.player = { ...store.player, state, preview };
  try {
    await fn();
  } catch (e) {
    // The toast after the answer needs a page; the request is what is asserted.
  } finally {
    [globalThis.fetch, store.player] = saved;
  }
  return calls;
}

Deno.test("the track menu offers Play now first and primary in every player state", async () => {
  for (const [state, preview] of STATES) {
    let items;
    const calls = await requests(state, preview, () => {
      items = trackMenuItems(null, track("sha256:a"), null);
    });
    same([items[0][0], items[0][1], items[0][3]], ["play", "Play now", "primary"]);
    same(calls, []); // opening the menu sends nothing
  }
});

Deno.test("the track menu offers Play locally (headphones) after the queue items; opening it sends nothing", async () => {
  for (const [state, preview] of STATES) {
    let items;
    const calls = await requests(state, preview, () => {
      items = trackMenuItems(null, track("sha256:a"), null);
    });
    const at = items.findIndex((i) => i[1] === "Play locally");
    same([at, items[at][0]], [4, "headphones"]);
    same(calls, []);
  }
});

/** Run `fn` with `t` in the catalogue (a track the console knows), then take it out again. */
async function inCatalogue(t, fn) {
  store.tracks.set(t.hash, t);
  try {
    return await fn();
  } finally {
    store.tracks.delete(t.hash);
  }
}

Deno.test("the track menu ends with Move to bin, in its own icon, below a separator; opening it sends nothing", async () => {
  const t = { ...track("sha256:a"), album: null, artist: null };
  await inCatalogue(t, async () => {
    let items;
    const calls = await requests("idle", null, () => {
      items = trackMenuItems(null, t, null);
    });
    same(items.slice(-2).map((i) => (i === "-" ? i : [i[0], i[1]])), ["-", ["bin", "Move to bin"]]);
    same(calls, []);
  });
});

Deno.test("a track the catalogue lacks (a placeholder line) is not offered Move to bin", () => {
  same(trackMenuItems(null, track("sha256:zz"), null).some((i) => i[1] === "Move to bin"), false);
});

Deno.test("choosing Move to bin deletes that one track at once, no confirm", async () => {
  const t = track("sha256:a");
  await inCatalogue(t, async () => {
    const calls = await requests("idle", null, () => trackMenuItems(null, t, null).at(-1)[2]());
    same(calls[0], ["/api/tracks/sha256%3Aa", null]);
  });
});

Deno.test("choosing Play now sends one queue request with action now, whatever the player does", async () => {
  for (const [state, preview] of STATES) {
    const calls = await requests(state, preview, () => trackMenuItems(null, track("sha256:a"), null)[0][2]());
    same(calls, [["/api/queue", { action: "now", hashes: ["sha256:a"] }]]);
  }
});

Deno.test("Play now on a set sends its hashes in order", async () => {
  const calls = await requests("playing", null, () => actions.playNow(setOf([track("sha256:a"), track("sha256:b")]), "Album"));
  same(calls, [["/api/queue", { action: "now", hashes: ["sha256:a", "sha256:b"] }]]);
});

Deno.test("Shift+Enter plays now, plain Enter only opens the menu", () => {
  same(enterAction(true), "play-now");
  same(enterAction(false), "open");
});

Deno.test("the row's quick button says Play now and names its key", () => {
  same(PLAY_NOW_QUICK, { label: "Play now", title: "Play now (Shift+Enter)" });
});
