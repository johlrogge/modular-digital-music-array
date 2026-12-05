// Play now is always offered and always plays; opening a row or a menu never touches playback.
// fetch is stubbed; the DOM does not exist, so only what needs none is exercised.
import { store, actions, setOf } from "../static/js/core.js";
import { trackMenuItems, collMenuItems, enterAction, PLAY_NOW_QUICK } from "../static/js/lists.js";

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

Deno.test("the set menu offers Play now first and primary in every player state", async () => {
  for (const [state, preview] of STATES) {
    let items;
    const calls = await requests(state, preview, () => {
      items = collMenuItems([track("sha256:a"), track("sha256:b")], "Album");
    });
    same([items[0][1], items[0][3]], ["Play now", "primary"]);
    same(items.map((i) => i[1]), ["Play now", "Queue next", "Queue last", "Replace queue"]);
    same(calls, []);
  }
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
