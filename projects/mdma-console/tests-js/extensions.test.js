// The extension loader: what it imports, how a broken plugin is kept apart, and how a refresh adds and
// drops extensions. The list, the importer and the host are injected; nothing here needs a page.
import { browserImporter, createExtensions, extUrl } from "../static/js/extensions.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const info = (pkg, extra = {}) => ({ pkg, tag: "aaaa1111", module: "main.js", state: "live", contributes: [], missing: [], ...extra });

/**
 * A loader over a list the test changes (`world.list`) and modules by package (`world.modules[pkg]`:
 * an object with init, or an Error to throw when imported). Records what was imported and which
 * extensions' lives ended.
 */
function setup() {
  const world = { list: [], modules: {}, imported: [], ended: [], hosts: [], clock: 0, fail: false, gate: null, timers: [], fetches: 0 };
  const reg = createExtensions({
    fetchList: async () => {
      world.fetches++;
      if (world.fail) throw new Error("offline");
      const answer = world.list; // read when asked: a later change to world.list is not in this answer
      if (world.gate) await world.gate;
      return answer;
    },
    // A scheduler by hand: nothing fires until the test says so (world.timers[i].fn()).
    setTimer: (fn, ms) => {
      const t = { fn, ms, live: true };
      world.timers.push(t);
      return t;
    },
    clearTimer: (t) => {
      t.live = false;
    },
    loadTimeoutMs: 10000,
    importer: async (pkg, tag, module) => {
      world.imported.push([pkg, tag, module]);
      const m = world.modules[pkg];
      if (m instanceof Error) throw m;
      return m;
    },
    makeHost: (pkg, life) => {
      life.onEnd(() => world.ended.push(pkg));
      world.hosts.push(pkg);
      return { pkg };
    },
    now: () => world.clock,
  });
  return { world, reg };
}

const working = (parts = {}) => ({ init: () => parts });

Deno.test("extUrl: builds /ext/<pkg>/<tag>/<module> and refuses anything else", () => {
  same(extUrl("mdma-usb", "0a1b2c3d", "main.js"), "/ext/mdma-usb/0a1b2c3d/main.js");
  for (const bad of [
    ["usb", "0a1b2c3d", "main.js"],
    ["mdma-usb/../x", "0a1b2c3d", "main.js"],
    ["mdma-usb", "../x", "main.js"],
    ["mdma-usb", "0a1b2c3d", "../main.js"],
    ["mdma-usb", "0a1b2c3d", "main.json"],
    ["mdma-usb", "0a1b2c3d", "https://evil/x.js"],
    ["mdma-usb", "", "main.js"],
  ]) {
    let threw = false;
    try {
      extUrl(...bad);
    } catch (e) {
      threw = true;
    }
    same([bad, threw], [bad, true]);
  }
});

Deno.test("browserImporter: refuses a bad address before importing anything", async () => {
  const e = await Promise.resolve()
    .then(() => browserImporter("mdma-usb", "../x", "main.js"))
    .catch((x) => x);
  same(e instanceof Error, true);
});

Deno.test("load: imports live and not running modules, inits them with their host, keeps their parts", async () => {
  const { world, reg } = setup();
  const page = () => {};
  world.list = [info("mdma-usb", { contributes: [{ slot: "page", id: "drives", title: "Drives" }] }), info("mdma-capture", { state: "not_running", missing: ["capture"] })];
  world.modules = { "mdma-usb": working({ pages: { drives: page } }), "mdma-capture": working({ panels: { record: () => {} } }) };
  await reg.refresh();
  same(world.imported, [["mdma-usb", "aaaa1111", "main.js"], ["mdma-capture", "aaaa1111", "main.js"]]);
  same(world.hosts, ["mdma-usb", "mdma-capture"]);
  same(reg.list().map((e) => [e.pkg, e.state]), [["mdma-capture", "not_running"], ["mdma-usb", "live"]]);
  same(reg.get("mdma-usb").parts.pages.drives === page, true);
  same(Object.keys(reg.get("mdma-capture").parts.panels), ["record"]);
  same(reg.get("mdma-capture").missing, ["capture"]);
});

Deno.test("load: a broken manifest is not imported and stays listed for About", async () => {
  const { world, reg } = setup();
  world.list = [info("mdma-usb", { state: "broken", problem: "needs a newer console" })];
  await reg.refresh();
  same(world.imported, []);
  same([reg.get("mdma-usb").state, reg.get("mdma-usb").problem], ["broken", "needs a newer console"]);
});

Deno.test("isolation: an import that fails, an init that throws and a module without init each break only themselves", async () => {
  const { world, reg } = setup();
  world.list = [info("mdma-a"), info("mdma-b"), info("mdma-c"), info("mdma-d")];
  world.modules = {
    "mdma-a": new Error("SyntaxError: nope"),
    "mdma-b": {
      init: () => {
        throw new Error("boom");
      },
    },
    "mdma-c": {},
    "mdma-d": working({ pages: { p: () => {} } }),
  };
  await reg.refresh();
  same(reg.list().map((e) => [e.pkg, e.state]), [["mdma-a", "broken"], ["mdma-b", "broken"], ["mdma-c", "broken"], ["mdma-d", "live"]]);
  same(reg.get("mdma-a").problem, "its code could not be loaded: SyntaxError: nope");
  same(reg.get("mdma-b").problem, "init() failed: boom");
  same(reg.get("mdma-c").problem, "its module has no init()");
  same(Object.keys(reg.get("mdma-d").parts.pages), ["p"]);
  same(Object.keys(reg.get("mdma-a").parts.pages), []);
});

Deno.test("isolation: an async init that rejects is broken too, and ready still resolves", async () => {
  const { world, reg } = setup();
  world.list = [info("mdma-a")];
  world.modules = { "mdma-a": { init: async () => Promise.reject(new Error("late")) } };
  await reg.refresh();
  await reg.ready;
  same(reg.get("mdma-a").problem, "init() failed: late");
});

Deno.test("init returning junk leaves empty parts, not a crash", async () => {
  const { world, reg } = setup();
  world.list = [info("mdma-a")];
  world.modules = { "mdma-a": working(42) };
  await reg.refresh();
  same(reg.get("mdma-a").parts, { pages: {}, nav: {}, panels: {} });
  same(reg.get("mdma-a").state, "live");
});

Deno.test("refresh: a new extension is added, one no longer listed is dropped and its life ends", async () => {
  const { world, reg } = setup();
  world.modules = { "mdma-a": working(), "mdma-b": working() };
  world.list = [info("mdma-a")];
  await reg.refresh();
  let changes = 0;
  reg.subscribe(() => changes++);
  world.list = [info("mdma-a"), info("mdma-b")];
  await reg.refresh();
  same(reg.list().map((e) => e.pkg), ["mdma-a", "mdma-b"]);
  same(world.imported.map((i) => i[0]), ["mdma-a", "mdma-b"]); // a was not imported again
  same(changes, 1);
  world.list = [info("mdma-b")];
  await reg.refresh();
  same(reg.list().map((e) => e.pkg), ["mdma-b"]);
  same(world.ended, ["mdma-a"]);
  same(changes, 2);
});

Deno.test("refresh: nothing changed means no notification and no import", async () => {
  const { world, reg } = setup();
  world.modules = { "mdma-a": working() };
  world.list = [info("mdma-a")];
  await reg.refresh();
  let changes = 0;
  reg.subscribe(() => changes++);
  await reg.refresh();
  same([changes, world.imported.length], [0, 1]);
});

Deno.test("refresh: a state change with the same code updates in place, an upgrade (new tag) reloads", async () => {
  const { world, reg } = setup();
  world.modules = { "mdma-a": working() };
  world.list = [info("mdma-a")];
  await reg.refresh();
  const first = reg.get("mdma-a");
  world.list = [info("mdma-a", { state: "not_running", missing: ["import"] })];
  await reg.refresh();
  same(reg.get("mdma-a") === first, true);
  same([first.state, first.missing], ["not_running", ["import"]]);
  same(world.imported.length, 1);
  world.list = [info("mdma-a", { tag: "bbbb2222" })];
  await reg.refresh();
  same(reg.get("mdma-a") === first, false);
  same(world.imported.map((i) => i[1]), ["aaaa1111", "bbbb2222"]);
  same(world.ended, ["mdma-a"]); // the old one's life ended
});

Deno.test("refresh: an extension that broke on load is not retried while it keeps its tag", async () => {
  const { world, reg } = setup();
  world.modules = { "mdma-a": new Error("bad") };
  world.list = [info("mdma-a")];
  await reg.refresh();
  await reg.refresh();
  same(world.imported.length, 1);
  same(reg.get("mdma-a").state, "broken");
  world.modules = { "mdma-a": working() };
  world.list = [info("mdma-a", { tag: "cccc3333" })]; // fixed by an upgrade
  await reg.refresh();
  same(reg.get("mdma-a").state, "live");
});

Deno.test("refresh: a list that cannot be fetched or is not a list keeps what is loaded, and ready resolves", async () => {
  const { world, reg } = setup();
  world.fail = true;
  await reg.refresh();
  await reg.ready;
  same(reg.list(), []);
  world.fail = false;
  world.modules = { "mdma-a": working() };
  world.list = [info("mdma-a")];
  await reg.refresh();
  world.fail = true;
  await reg.refresh();
  same(reg.list().map((e) => e.pkg), ["mdma-a"]);
  world.fail = false;
  world.list = { not: "a list" };
  await reg.refresh();
  same(reg.list().map((e) => e.pkg), ["mdma-a"]);
});

Deno.test("refresh: junk entries in the list are skipped, the rest load", async () => {
  const { world, reg } = setup();
  world.modules = { "mdma-a": working() };
  world.list = [null, 3, { pkg: 1 }, { pkg: "mdma-x", state: "weird" }, info("mdma-a")];
  await reg.refresh();
  same(reg.list().map((e) => e.pkg), ["mdma-a"]);
});

Deno.test("refresh: calls made while one runs share it", async () => {
  const { world, reg } = setup();
  world.modules = { "mdma-a": working() };
  world.list = [info("mdma-a")];
  const [a, b] = [reg.refresh(), reg.refresh()];
  same(a === b, true);
  await a;
  same(world.imported.length, 1);
});

Deno.test("refresh: one called while another runs gets one more run after it, so the newest list is read", async () => {
  const { world, reg } = setup();
  world.modules = { "mdma-a": working(), "mdma-b": working() };
  world.list = [info("mdma-a")];
  let open;
  world.gate = new Promise((resolve) => (open = resolve));
  const first = reg.refresh();
  world.list = [info("mdma-a"), info("mdma-b")]; // changed after the running one asked
  const second = reg.refresh();
  world.gate = null;
  open();
  await Promise.all([first, second]);
  same(reg.list().map((e) => e.pkg), ["mdma-a", "mdma-b"]);
  same(world.fetches, 2);
});

Deno.test("refresh: calls made while one runs and nothing changed cost one more run, not one each", async () => {
  const { world, reg } = setup();
  world.list = [];
  let open;
  world.gate = new Promise((resolve) => (open = resolve));
  const calls = [reg.refresh(), reg.refresh(), reg.refresh(), reg.refresh()];
  world.gate = null;
  open();
  await Promise.all(calls);
  same(world.fetches, 2);
});

Deno.test("refreshIfStale: shares a run that is going on without asking for another", async () => {
  const { world, reg } = setup();
  world.list = [];
  let open;
  world.gate = new Promise((resolve) => (open = resolve));
  const running = reg.refresh();
  const shared = reg.refreshIfStale(0);
  open();
  await Promise.all([running, shared]);
  same(world.fetches, 1);
});

Deno.test("refreshIfStale: a fetch that failed does not count as a refresh, so the next call tries again", async () => {
  const { world, reg } = setup();
  world.fail = true;
  await reg.refreshIfStale();
  world.fail = false;
  world.list = [];
  await reg.refreshIfStale();
  same(world.fetches, 2);
});

Deno.test("timeout: an init that never settles breaks only its extension, once the time is up", async () => {
  const { world, reg } = setup();
  world.modules = { "mdma-a": { init: () => new Promise(() => {}) }, "mdma-b": working({ pages: { p: () => {} } }) };
  world.list = [info("mdma-a"), info("mdma-b")];
  const done = reg.refresh();
  for (let i = 0; i < 20; i++) await Promise.resolve(); // let everything that can settle, settle
  same(reg.get("mdma-b").state, "live");
  const waiting = world.timers.filter((t) => t.live);
  same(waiting.map((t) => t.ms), [10000]); // b's was cleared when it finished
  waiting[0].fn();
  await done;
  same([reg.get("mdma-a").state, reg.get("mdma-a").problem], ["broken", "its code did not finish loading"]);
  same(reg.get("mdma-b").state, "live");
});

Deno.test("timeout: an import that never settles is broken the same way", async () => {
  const world = { list: [info("mdma-a")], timers: [] };
  const reg = createExtensions({
    fetchList: async () => world.list,
    importer: () => new Promise(() => {}),
    makeHost: () => ({}),
    setTimer: (fn, ms) => (world.timers.push({ fn, ms }), world.timers.length - 1),
    clearTimer: () => {},
    loadTimeoutMs: 5000,
  });
  const done = reg.refresh();
  for (let i = 0; i < 20; i++) await Promise.resolve();
  same(world.timers.map((t) => t.ms), [5000]);
  world.timers[0].fn();
  await done;
  same(reg.get("mdma-a").problem, "its code did not finish loading");
});

Deno.test("timeout: an init that finishes after the time is up does not mend the extension", async () => {
  const { world, reg } = setup();
  let finish;
  world.modules = { "mdma-a": { init: () => new Promise((resolve) => (finish = resolve)) } };
  world.list = [info("mdma-a")];
  const done = reg.refresh();
  for (let i = 0; i < 20; i++) await Promise.resolve();
  world.timers.find((t) => t.live).fn();
  await done;
  finish({ pages: { p: () => {} } });
  await Promise.resolve();
  same([reg.get("mdma-a").state, Object.keys(reg.get("mdma-a").parts.pages)], ["broken", []]);
});

Deno.test("refreshIfStale: at most once in 30 s", async () => {
  const { world, reg } = setup();
  world.modules = { "mdma-a": working(), "mdma-b": working() };
  world.list = [info("mdma-a")];
  await reg.refreshIfStale();
  world.list = [info("mdma-a"), info("mdma-b")];
  world.clock = 29999;
  await reg.refreshIfStale();
  same(reg.list().length, 1);
  world.clock = 30000;
  await reg.refreshIfStale();
  same(reg.list().length, 2);
});

Deno.test("ready resolves after the first load, so a page route can wait for it", async () => {
  const { world, reg } = setup();
  world.modules = { "mdma-a": working() };
  world.list = [info("mdma-a")];
  let ready = false;
  reg.ready.then(() => (ready = true));
  await Promise.resolve();
  same(ready, false);
  await reg.refresh();
  await reg.ready;
  same([ready, reg.get("mdma-a").state], [true, "live"]);
});

Deno.test("a listener that throws does not stop the others", async () => {
  const { world, reg } = setup();
  world.modules = { "mdma-a": working() };
  world.list = [info("mdma-a")];
  const quiet = console.error;
  console.error = () => {};
  try {
    let told = 0;
    reg.subscribe(() => {
      throw new Error("x");
    });
    const off = reg.subscribe(() => told++);
    await reg.refresh();
    same(told, 1);
    off();
  } finally {
    console.error = quiet;
  }
});
