// Queue hazards: a held or brushed key and an impatient double click must not queue a track twice.
// fetch is stubbed; the DOM does not exist, so only what needs none is exercised.
import { actions, setOf, ofPlaylist, queueBusy, setQueueClock, resetQueueGuard, SETTLE_MS } from "../static/js/core.js";
import { queueKeyAction, trackMenuItems } from "../static/js/lists.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const key = (k, extra = {}) => ({ key: k, shiftKey: false, repeat: false, ctrlKey: false, metaKey: false, altKey: false, ...extra });

Deno.test("Shift+N queues next and Shift+L queues last", () => {
  same(queueKeyAction(key("N", { shiftKey: true })), "next");
  same(queueKeyAction(key("L", { shiftKey: true })), "last");
});

Deno.test("with Caps Lock on, Shift+N still works (it reports a lower case n) and a bare capital does not", () => {
  same(queueKeyAction(key("n", { shiftKey: true })), "next");
  same(queueKeyAction(key("l", { shiftKey: true })), "last");
  same(queueKeyAction(key("N")), null); // Caps Lock alone
});

Deno.test("a bare n or l does nothing", () => {
  for (const k of ["n", "l", "N", "L"]) same(queueKeyAction(key(k)), null);
});

Deno.test("a held Shift+N or Shift+L does not repeat", () => {
  same(queueKeyAction(key("N", { shiftKey: true, repeat: true })), null);
  same(queueKeyAction(key("L", { shiftKey: true, repeat: true })), null);
});

Deno.test("Shift+N with Ctrl, Alt or Meta is somebody else's chord", () => {
  for (const mod of ["ctrlKey", "altKey", "metaKey"]) same(queueKeyAction(key("N", { shiftKey: true, [mod]: true })), null);
});

Deno.test("Ctrl+Alt (a Windows AltGr) is no queue chord either", () => {
  same(queueKeyAction(key("N", { shiftKey: true, ctrlKey: true, altKey: true })), null);
  same(queueKeyAction(key("L", { shiftKey: true, ctrlKey: true, altKey: true })), null);
});

Deno.test("other keys with Shift do nothing", () => {
  same(queueKeyAction(key("M", { shiftKey: true })), null);
  same(queueKeyAction(key("Enter", { shiftKey: true })), null);
});

const track = (hash) => ({ hash, title: "T " + hash, artist: "A", album: "B", key: null });

/** Run `fn` with a fetch that answers when `release()` is called; resolves to the requests it saw. */
async function withHeldFetch(fn) {
  const calls = [];
  const waiting = [];
  const saved = globalThis.fetch;
  globalThis.fetch = (path, init) => {
    calls.push([path, init.body ? JSON.parse(init.body) : null]);
    return new Promise((resolve) => waiting.push(() => resolve(new Response("{}", { status: 200 }))));
  };
  try {
    await fn(calls, () => waiting.splice(0).forEach((release) => release()));
  } finally {
    globalThis.fetch = saved;
  }
}

/** A clock the test moves; installing it also forgets earlier requests. */
function fakeClock() {
  let t = 1000;
  setQueueClock(() => t);
  resetQueueGuard();
  return (ms) => (t += ms);
}

/** Await a queue action; its toast needs a page, the request is what is asserted. */
const settled = (p) => p.catch(() => {});

Deno.test("a repeat of a queue action on the same set is ignored while it is pending", async () => {
  const advance = fakeClock();
  await withHeldFetch(async (calls, release) => {
    const set = setOf([track("sha256:a")]);
    const first = actions.queueNext(set, "A");
    same(queueBusy(set, "next"), true);
    same(await actions.queueNext(setOf([track("sha256:a")]), "A"), false); // an equal set, built again
    same(await actions.queueNext(set, "A"), false);
    release();
    await settled(first);
    same(calls, [["/api/queue", { action: "next", hashes: ["sha256:a"] }]]);
    same(queueBusy(set, "next"), false); // answered: the menu shows nothing stale
    same(await actions.queueNext(set, "A"), false); // but the window still refuses a repeat
    same(calls.length, 1);
    advance(SETTLE_MS);
    same(queueBusy(set, "next"), false);
  });
});

Deno.test("a different action or a different set is not held back by a pending one", async () => {
  fakeClock();
  await withHeldFetch(async (calls, release) => {
    const a = setOf([track("sha256:a")]);
    const b = setOf([track("sha256:b")]);
    const pending = [actions.queueNext(a, "A"), actions.queueLast(a, "A"), actions.queueNext(b, "B")];
    same(queueBusy(a, "last"), true);
    same(queueBusy(a, "replace"), false);
    // The requests are sent after a turn of the event loop; give them one.
    await new Promise((resolve) => setTimeout(resolve, 0));
    same(calls.length, 3);
    release();
    await Promise.all(pending.map(settled));
  });
});

Deno.test("a playlist queued twice before the answer is one request, for every action", async () => {
  const advance = fakeClock();
  await withHeldFetch(async (calls, release) => {
    for (const run of [actions.queueNext, actions.queueLast, actions.playNow, actions.replaceQueue]) {
      const first = run(ofPlaylist("Warm up"), "Warm up");
      same(await run(ofPlaylist("Warm up"), "Warm up"), false);
      release();
      await settled(first);
      await new Promise((resolve) => setTimeout(resolve, 0));
      // playNow also refreshes the player: only the queue requests count.
      same(calls.splice(0).filter(([path]) => path.endsWith("/queue")).length, 1);
      advance(SETTLE_MS);
    }
  });
});

Deno.test("a playlist double click answered fast (the second click on a redrawn button) is still one request", async () => {
  const advance = fakeClock();
  await withHeldFetch(async (calls, release) => {
    const first = actions.queueNext(ofPlaylist("Warm up"), "Warm up");
    release();
    await settled(first);
    advance(150); // the second click of the double click
    same(await actions.queueNext(ofPlaylist("Warm up"), "Warm up"), false);
    same(calls.length, 1);
    advance(SETTLE_MS); // a deliberate repeat later works
    const again = actions.queueNext(ofPlaylist("Warm up"), "Warm up");
    release();
    await settled(again);
    same(calls.length, 2);
  });
});

Deno.test("after the answer and the settle window the same action works again", async () => {
  const advance = fakeClock();
  await withHeldFetch(async (calls, release) => {
    const set = setOf([track("sha256:a")]);
    const first = actions.queueLast(set, "A");
    release();
    await settled(first);
    advance(SETTLE_MS);
    const second = actions.queueLast(set, "A");
    release();
    await settled(second);
    same(calls.length, 2);
  });
});

Deno.test("the track menu shows a pending item disabled and busy, and the others as they were", async () => {
  fakeClock();
  await withHeldFetch(async (_calls, release) => {
    const t = track("sha256:a");
    const pending = actions.queueNext(setOf([t]), "T");
    const items = trackMenuItems(null, t, null);
    const byLabel = Object.fromEntries(items.filter((i) => i !== "-").map((i) => [i[1], i]));
    same([byLabel["Queue next (Shift+N)"][4], byLabel["Queue next (Shift+N)"][5]], [true, true]);
    same([byLabel["Queue last (Shift+L)"][4], byLabel["Queue last (Shift+L)"][5]], [false, false]);
    same([byLabel["Play now"][4], byLabel["Replace queue"][4]], [false, false]);
    release();
    await settled(pending);
  });
});
