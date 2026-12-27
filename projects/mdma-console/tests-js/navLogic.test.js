// The nav slot's decisions: checking a status, the words, the announcements, the Home dot, placement,
// and the poll -> status -> model flow of one entry driven through a fake host.
import { ACTION_TIMEOUT_MS, MAX_FAILS, MAX_POLL_S, SILENT, announcement, announcer, anchorOf, createNavEntry, describeStatus, entriesAfter, entryView, homeDot, lineFid, navEntries, navStatusOf, reconcile, refreshNavOf, whatOf } from "../static/js/navLogic.js";
import { byString } from "../static/js/host.js";
import { createPoller } from "../static/js/poll.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const act = { id: "eject", icon: "eject", label: "Eject MUSIC" };

Deno.test("byString orders by a string key, stably for equal keys", () => {
  same([{ n: "b" }, { n: "a" }, { n: "c" }].sort(byString((x) => x.n)).map((x) => x.n), ["a", "b", "c"]);
});

Deno.test("navStatusOf: unknown activity is idle, junk is an empty idle status", () => {
  same(navStatusOf({ activity: "exploding" }).activity, "idle");
  same(navStatusOf(null), { activity: "idle", lines: [] });
  same(navStatusOf("x"), { activity: "idle", lines: [] });
  same(navStatusOf({ activity: "ok" }).activity, "ok");
});

Deno.test("navStatusOf: drops unknown fields, clamps progress and poll_s", () => {
  const s = navStatusOf({ activity: "busy", progress: 7, poll_s: 1, bogus: 1, lines: [{ text: "a", progress: -3, extra: true }] });
  same(s, { activity: "busy", lines: [{ text: "a", activity: "idle", progress: 0 }], progress: 1, pollS: 2 });
  same(navStatusOf({ poll_s: 500 }).pollS, 60);
  same(navStatusOf({ progress: NaN, poll_s: "2" }), { activity: "idle", lines: [] });
});

Deno.test("navStatusOf: lines are capped at 8, text at 60, and need text", () => {
  const lines = Array.from({ length: 12 }, (_, i) => ({ text: "line " + i }));
  same(navStatusOf({ lines }).lines.length, 8);
  const long = "x".repeat(100);
  const l = navStatusOf({ lines: [{ text: long, detail: long }, { text: "" }, { detail: "no text" }, 5] }).lines;
  same(l.length, 1);
  same([l[0].text.length, l[0].detail.length], [60, 60]);
  same(navStatusOf({ empty: long, summary: long }).empty.length, 60);
});

Deno.test("navStatusOf: the summary is cut at 300", () => {
  same(navStatusOf({ summary: "s".repeat(400) }).summary.length, 300);
});

Deno.test("navStatusOf: an action needs a key, a valid id, a label and a nav action function", () => {
  const ok = navStatusOf({ lines: [{ key: "a", text: "A", action: act }] }).lines[0];
  same(ok.action, act);
  same(navStatusOf({ lines: [{ text: "A", action: act }] }).lines[0].action, undefined);
  same(navStatusOf({ lines: [{ key: "a", text: "A", action: { ...act, id: "Eject!" } }] }).lines[0].action, undefined);
  same(navStatusOf({ lines: [{ key: "a", text: "A", action: { ...act, label: "" } }] }).lines[0].action, undefined);
  same(navStatusOf({ lines: [{ key: "a", text: "A", action: act }] }, { hasAction: false }).lines[0].action, undefined);
});

Deno.test("navStatusOf: a key over 60 characters counts as no key, so no action", () => {
  const l = navStatusOf({ lines: [{ key: "k".repeat(61), text: "A", action: act }] }).lines[0];
  same([l.key, l.action], [undefined, undefined]);
  same(navStatusOf({ lines: [{ key: "k".repeat(60), text: "A", action: act }] }).lines[0].action, act);
});

Deno.test("navStatusOf: a repeated key loses its action, the first keeps it", () => {
  const l = navStatusOf({ lines: [{ key: "a", text: "A", action: act }, { key: "a", text: "B", action: act }] }).lines;
  same([!!l[0].action, !!l[1].action, l[1].text], [true, false, "B"]);
});

Deno.test("navStatusOf: an unknown icon name is kept (the page falls back), a missing one is empty", () => {
  same(navStatusOf({ lines: [{ key: "a", text: "A", action: { id: "x", label: "X" } }] }).lines[0].action.icon, "");
});

Deno.test("describeStatus: state words, details, empty line, summary wins", () => {
  const s = navStatusOf({ lines: [{ text: "MUSIC", detail: "Ready", activity: "ok" }, { text: "B", activity: "busy" }, { text: "C", activity: "attention" }, { text: "D" }] });
  same(describeStatus("Drives", s), "Drives: connected MUSIC, Ready; working B; needs attention C; D");
  same(describeStatus("Drives", navStatusOf({ empty: "No drives" })), "Drives: No drives");
  same(describeStatus("Drives", navStatusOf({})), "Drives");
  same(describeStatus("Drives", navStatusOf({ summary: "All good", lines: [{ text: "x" }] })), "All good");
});

Deno.test("announcement: the transition table", () => {
  same(announcement("Drives", "idle", "busy"), "Drives: busy");
  same(announcement("Drives", "ok", "busy"), "Drives: busy");
  same(announcement("Drives", "busy", "attention"), "Drives: needs attention");
  same(announcement("Drives", "ok", "attention"), "Drives: needs attention");
  same(announcement("Drives", "busy", "ok"), "Drives: done");
  same(announcement("Drives", "busy", "idle"), "Drives: done");
  same(announcement("Drives", "idle", "ok"), null);
  same(announcement("Drives", "attention", "ok"), null);
  same(announcement("Drives", "attention", "idle"), null);
  same(announcement("Drives", "ok", "ok"), null);
  same(announcement("Drives", "busy", "busy"), null);
  same(announcement("Drives", undefined, "ok"), null);
  same(announcement("Drives", undefined, "busy"), "Drives: busy");
});

Deno.test("the announcer clears, then sets the text after a delay; a newer text replaces a pending one", () => {
  const first = announcer({ text: "old", seq: 0 }, { type: "say", text: "Drives: busy" });
  same(first, { state: { text: "", seq: 1 }, effects: [{ type: "wait", seq: 1, text: "Drives: busy", ms: 50 }] });
  const second = announcer(first.state, { type: "say", text: "Drives: done" });
  same([second.state, second.effects.map((e) => [e.seq, e.text])], [{ text: "", seq: 2 }, [[2, "Drives: done"]]]);
  // The first wait ends after the second text was said: it shows nothing.
  same(announcer(second.state, { type: "shown", seq: 1, text: "Drives: busy" }).state, { text: "", seq: 2 });
  same(announcer(second.state, { type: "shown", seq: 2, text: "Drives: done" }), { state: { text: "Drives: done", seq: 2 }, effects: [] });
  // The same words again clear the region first, so they are announced again.
  same(announcer({ text: "Drives: done", seq: 2 }, { type: "say", text: "Drives: done" }).state, { text: "", seq: 3 });
  same(SILENT, { text: "", seq: 0 });
});

Deno.test("homeDot: busy, waiting or attention, not ok or idle", () => {
  same(homeDot([]), false);
  same(homeDot(["ok", "idle"]), false);
  same(homeDot(["ok", "busy"]), true);
  same(homeDot(["attention"]), true);
  same(homeDot(["ok", "waiting"]), true);
});

Deno.test("waiting: a known activity with its own words and announcement", () => {
  same(navStatusOf({ activity: "waiting", lines: [{ text: "MUSIC", activity: "waiting" }] }), { activity: "waiting", lines: [{ text: "MUSIC", activity: "waiting" }] });
  same(describeStatus("Drives", navStatusOf({ lines: [{ text: "MUSIC", detail: "Plan ready", activity: "waiting" }] })), "Drives: waiting for you MUSIC, Plan ready");
  same(announcement("Drives", "idle", "waiting"), "Drives: waiting for you");
  same(announcement("Drives", "busy", "waiting"), "Drives: waiting for you");
  same(announcement("Drives", "attention", "waiting"), "Drives: waiting for you");
  same(announcement("Drives", "waiting", "waiting"), null);
  same(announcement("Drives", "waiting", "busy"), "Drives: busy");
  same(announcement("Drives", "waiting", "attention"), "Drives: needs attention");
  same(announcement("Drives", "waiting", "ok"), null);
  same(announcement("Drives", "waiting", "idle"), null);
  same(entryView({ pkg: "p", id: "i", title: "Drives", icon: "usb", href: "#" }, { status: navStatusOf({ activity: "waiting" }), busy: [] }).activity, "waiting");
});

Deno.test("refreshNavOf: asks only the entries of that extension, and not a stopped one", async () => {
  const r = rig(() => Promise.resolve({ activity: "ok" }));
  r.entry.start();
  await flush();
  const asked = [];
  const items = new Map([
    ["mdma-usb/drives", { info: { pkg: "mdma-usb" }, entry: { refresh: () => asked.push("usb-1") } }],
    ["mdma-usb/other", { info: { pkg: "mdma-usb" }, entry: { refresh: () => asked.push("usb-2") } }],
    ["mdma-x/y", { info: { pkg: "mdma-x" }, entry: { refresh: () => asked.push("x") } }],
    ["mdma-usb/gone", { info: { pkg: "mdma-usb" }, entry: null }],
  ]);
  refreshNavOf(items, "mdma-usb");
  same(asked, ["usb-1", "usb-2"]);
  r.entry.stop();
});

Deno.test("entry.refresh: polls again at once, coalesced, and is a no-op once stopped", async () => {
  let calls = 0;
  const r = rig(() => (calls++, Promise.resolve({ activity: "ok" })));
  r.entry.start();
  await flush();
  same(calls, 1);
  r.entry.refresh();
  await flush();
  same(calls, 2);
  r.entry.stop();
  const after = calls;
  r.entry.refresh();
  await flush();
  same(calls, after);
});

const ext = (pkg, state, contributes, nav = {}) => ({ pkg, state, contributes, parts: { nav }, host: { pkg } });
const nav = (id, after, extra = {}) => ({ slot: "nav", id, after, icon: "usb", title: "T " + id, ...extra });

Deno.test("navEntries: live and not running, by package then id; broken has none", () => {
  const part = { status() {} };
  const list = navEntries([ext("mdma-b", "live", [nav("y", "bin"), nav("x", "bin")], { x: part }), ext("mdma-a", "not_running", [nav("z", "home", { poll_s: 5 })]), ext("mdma-c", "broken", [nav("w", "bin")])]);
  same(list.map((i) => i.pkg + "/" + i.id), ["mdma-a/z", "mdma-b/x", "mdma-b/y"]);
  same(list.map((i) => i.pollS), [5, 10, 10]);
  same(list.map((i) => i.part === part), [false, true, false]);
  same(list[0].href, "#/ext/mdma-a/z");
});

Deno.test("placement: a known anchor, else just before Settings", () => {
  same(anchorOf("recordings"), "recordings");
  same(anchorOf("nowhere"), "settings");
  same(anchorOf("settings"), "settings");
  const list = navEntries([ext("mdma-a", "live", [nav("a", "recordings"), nav("b", "nowhere"), nav("c", "recordings")])]);
  same(entriesAfter(list, "recordings").map((i) => i.id), ["a", "c"]);
  same(entriesAfter(list, "settings").map((i) => i.id), ["b"]);
  same(entriesAfter(list, "home"), []);
});

Deno.test("reconcile: new entries are created, gone ones disposed, changed ones replaced, same ones kept", () => {
  const e1 = ext("mdma-a", "live", [nav("a", "bin")], { a: {} });
  const e2 = ext("mdma-b", "live", [nav("b", "bin")], { b: {} });
  const first = navEntries([e1, e2]);
  const prev = new Map(first.map((i) => [i.pkg + "/" + i.id, { info: i }]));
  const fresh = reconcile(new Map(), first);
  same([fresh.keep, fresh.create.map((i) => i.id), fresh.dispose], [[], ["a", "b"], []]);
  const r = reconcile(prev, navEntries([e1, e2]));
  same([r.keep.length, r.create.length, r.dispose], [2, 0, []]);
  e2.state = "not_running"; // the same extension changed state
  const r2 = reconcile(prev, navEntries([e1, e2]));
  same([r2.keep.map((i) => i.id), r2.create.map((i) => i.id), r2.dispose], [["a"], ["b"], ["mdma-b/b"]]);
  const r3 = reconcile(prev, navEntries([e1]));
  same([r3.keep.map((i) => i.id), r3.create, r3.dispose], [["a"], [], ["mdma-b/b"]]);
  e2.state = "live";
  const reloaded = ext("mdma-a", "live", [nav("a", "bin")], { a: {} }); // a new tag: another entry object
  const r4 = reconcile(prev, navEntries([reloaded, e2]));
  same([r4.create.map((i) => i.id), r4.dispose.includes("mdma-a/a")], [["a"], true]);
});

Deno.test("entryView: lines capped at 4 with +N more, busy button, empty line", () => {
  const info = { pkg: "mdma-usb", id: "drives", title: "Drives", icon: "usb", href: "#/ext/mdma-usb/drives" };
  const status = navStatusOf({ activity: "ok", lines: Array.from({ length: 6 }, (_, i) => ({ key: "k" + i, text: "L" + i, action: act })) });
  const v = entryView(info, { status, busy: ["k1"] }, { current: true });
  same([v.lines.length, v.more, v.current, v.activity], [4, 2, true, "ok"]);
  same(v.lines.map((l) => l.busy), [false, true, false, false]);
  same(entryView(info, { status: navStatusOf({ empty: "No drives" }), busy: [] }).empty, "No drives");
  same(entryView(info, { status, busy: [] }).empty, "");
  same(entryView(info, null).lines, []);
});

Deno.test("entryView: a busy line keeps its action and a focusable id, so focus survives the redraw", () => {
  const info = { pkg: "mdma-usb", id: "drives", title: "Drives", icon: "usb", href: "#/ext/mdma-usb/drives" };
  const status = navStatusOf({ lines: [{ key: "k0", text: "L", action: act }] });
  const idle = entryView(info, { status, busy: [] }).lines[0];
  const busy = entryView(info, { status, busy: ["k0"] }).lines[0];
  same([busy.busy, !!busy.action, busy.fid], [true, true, lineFid("mdma-usb/drives", "k0")]);
  same(busy.fid, idle.fid);
});

Deno.test("entryView: not running says so, with no activity", () => {
  const info = { pkg: "mdma-usb", id: "drives", title: "Drives", icon: "usb", href: "#/ext/mdma-usb/drives" };
  const v = entryView(info, null, { notRunning: true });
  same([v.notRunning, v.activity, v.lines.map((l) => l.text), v.description], [true, "idle", ["Not running"], "Drives: Not running"]);
});

Deno.test("whatOf lowers the first letter", () => same(whatOf("Eject NO NAME"), "eject NO NAME"));

// A fake host whose poller is the real one, with timers the test fires by hand.
function fakeEnv() {
  const timers = [];
  return {
    timers,
    hidden: () => false,
    onVisibility: () => () => {},
    setTimer: (fn, ms) => (timers.push({ fn, ms }), timers.length),
    clearTimer: (t) => void (timers[t - 1] = null),
    pending: () => timers.filter(Boolean).length,
    fire: async () => {
      const t = timers.filter(Boolean).pop();
      timers[timers.indexOf(t)] = null;
      t.fn();
      await flush();
    },
    last: () => timers.filter(Boolean).pop(),
  };
}
// The poller and the entry chain a few promise steps (fetch, then the callbacks, then the next schedule);
// ten turns of the microtask queue is more than any chain here needs, and a turn is cheap.
const flush = async () => {
  for (let i = 0; i < 10; i++) await Promise.resolve();
};

function rig(statusFn, actionFn, pollS = 10) {
  const env = fakeEnv(); // the poll interval
  const tm = fakeEnv(); // the time limits on status() and action()
  const toasts = [];
  const pollers = [];
  const host = {
    createPoller: (opts) => {
      const p = createPoller({ ...opts, env });
      const stop = () => p.stop();
      pollers.push({ opts, stop });
      return { start: () => p.start(), poke: (o) => p.poke(o), stop };
    },
    toast: (t) => toasts.push(t),
    failure: (what, e) => "Couldn't " + what + ": " + e.message,
  };
  const seen = [];
  const part = { status: statusFn, action: actionFn };
  const info = { pkg: "mdma-usb", id: "drives", title: "Drives", icon: "usb", pollS, part };
  const entry = createNavEntry({ info, host, onChange: (model, said) => seen.push({ model, said }), setTimer: tm.setTimer, clearTimer: tm.clearTimer });
  return { entry, env, tm, seen, toasts, pollers };
}

Deno.test("entry: starting asks for the status at once and keeps the normalised model; the first status is silent", async () => {
  const r = rig(() => Promise.resolve({ activity: "busy", lines: [{ text: "MUSIC" }], junk: 1 }));
  r.entry.start();
  await flush();
  same(r.entry.model().status, { activity: "busy", lines: [{ text: "MUSIC", activity: "idle" }] });
  same(r.seen.map((s) => s.said), [null]);
  same(r.env.last().ms, 10000);
  r.entry.stop();
});

Deno.test("entry: a first status that needs attention is announced", async () => {
  const r = rig(() => Promise.resolve({ activity: "attention" }));
  r.entry.start();
  await flush();
  same(r.seen.map((s) => s.said), ["Drives: needs attention"]);
  r.entry.stop();
});

Deno.test("entry: only a change of activity is announced, busy to ok says done", async () => {
  const answers = ["busy", "busy", "ok"];
  const r = rig(() => Promise.resolve({ activity: answers.shift() }));
  r.entry.start();
  await flush();
  await r.env.fire();
  await r.env.fire();
  same(r.seen.map((s) => s.said), [null, null, "Drives: done"]);
  r.entry.stop();
});

Deno.test("entry: the plugin's poll_s hint changes the interval and leaves exactly one timer", async () => {
  const answers = [{ activity: "busy", poll_s: 2 }, { activity: "busy", poll_s: 2 }, { activity: "idle" }];
  const r = rig(() => Promise.resolve(answers.shift()));
  r.entry.start();
  await flush();
  same([r.env.last().ms, r.env.pending(), r.pollers.length], [2000, 1, 2]);
  await r.env.fire();
  same([r.env.last().ms, r.env.pending(), r.pollers.length], [2000, 1, 2]);
  await r.env.fire();
  same([r.env.last().ms, r.env.pending(), r.pollers.length], [10000, 1, 3]);
  r.entry.stop();
  same(r.env.pending(), 0);
});

Deno.test("entry: failures keep the last status; the third shows it muted with No answer; polling goes on slower, and an answer mends it", async () => {
  let n = 0;
  const r = rig(
    () => (n++ === 0 ? Promise.resolve({ activity: "ok", lines: [{ key: "a", text: "A", action: act }] }) : Promise.reject(new Error("down"))),
    () => Promise.resolve(),
  );
  const err = console.error;
  console.error = () => {};
  try {
    r.entry.start();
    await flush();
    for (let i = 1; i < MAX_FAILS; i++) {
      await r.env.fire();
      same(r.entry.model().status.activity, "ok");
      same(r.entry.model().status.lines[0].action, act);
    }
    await r.env.fire();
    same(r.entry.model().status, { activity: "attention", lines: [{ text: "A", activity: "idle" }, { text: "No answer", activity: "attention" }] });
    same(r.seen.at(-1).said, "Drives: needs attention");
    same([r.env.last().ms, r.env.pending()], [MAX_POLL_S * 1000, 1]);
    n = 0;
    await r.env.fire();
    same(r.entry.model().status.activity, "ok");
    same(r.entry.model().status.lines[0].action, act);
    same(r.env.last().ms, 10000);
  } finally {
    console.error = err;
    r.entry.stop();
  }
});

Deno.test("entry: a status that never answers is a failure after max(10 s, the interval)", async () => {
  const r = rig(() => new Promise(() => {}), undefined, 30);
  const err = console.error;
  console.error = () => {};
  try {
    r.entry.start();
    await flush();
    same(r.tm.last().ms, 30000);
    for (let i = 0; i < MAX_FAILS; i++) {
      await r.tm.fire(); // the limit
      if (i < MAX_FAILS - 1) await r.env.fire(); // the next ask
    }
    same(r.entry.model().status, { activity: "attention", lines: [{ text: "No answer", activity: "attention" }] });
  } finally {
    console.error = err;
    r.entry.stop();
  }
});

Deno.test("entry: the time limit of a status is 10 s when the interval is shorter", async () => {
  const r = rig(() => new Promise(() => {}), undefined, 2);
  r.entry.start();
  await flush();
  same(r.tm.last().ms, 10000);
  r.entry.stop();
});

Deno.test("entry: an action marks its line busy until it settles, then asks the status again once", async () => {
  let release;
  let asked = 0;
  const calls = [];
  const r = rig(
    () => (asked++, Promise.resolve({ activity: "ok", lines: [{ key: "a", text: "A", action: act }] })),
    (id, key, host) => (calls.push([id, key, typeof host.toast]), new Promise((res) => (release = res))),
  );
  r.entry.start();
  await flush();
  same(asked, 1);
  const done = r.entry.act("eject", "a", "Eject A");
  same(r.entry.model().busy, ["a"]);
  await r.entry.act("eject", "a", "Eject A"); // a second press while pending does nothing
  same(calls.length, 1);
  const drawn = r.seen.length;
  release();
  await done;
  await flush();
  same(r.entry.model().busy, []);
  same(calls, [["eject", "a", "function"]]);
  same(asked, 2);
  if (r.seen.length <= drawn) throw new Error("the entry was not drawn again");
  r.entry.stop();
});

Deno.test("entry: stop() during an action asks nothing afterwards", async () => {
  let release;
  let asked = 0;
  const r = rig(
    () => (asked++, Promise.resolve({ activity: "ok", lines: [{ key: "a", text: "A", action: act }] })),
    () => new Promise((res) => (release = res)),
  );
  r.entry.start();
  await flush();
  const done = r.entry.act("eject", "a", "Eject A");
  await flush(); // the action is called a turn later, inside its time limit
  r.entry.stop();
  release();
  await done;
  await flush();
  same(asked, 1);
});

Deno.test("entry: stop() during a status tells nobody", async () => {
  let answer;
  const r = rig(() => new Promise((res) => (answer = res)));
  r.entry.start();
  await flush();
  r.entry.stop();
  answer({ activity: "busy" });
  await flush();
  same(r.seen.length, 0);
});

Deno.test("entry: a refused action toasts the console's wording and frees the button", async () => {
  const r = rig(
    () => Promise.resolve({ activity: "ok", lines: [{ key: "a", text: "A", action: act }] }),
    () => Promise.reject(new Error("in use")),
  );
  r.entry.start();
  await flush();
  await r.entry.act("eject", "a", "Eject A");
  same(r.toasts, ["Couldn't eject A: in use"]);
  same(r.entry.model().busy, []);
  r.entry.stop();
});

Deno.test("entry: an action that never answers times out, toasts, and frees the line", async () => {
  const r = rig(
    () => Promise.resolve({ activity: "ok", lines: [{ key: "a", text: "A", action: act }] }),
    () => new Promise(() => {}),
  );
  r.entry.start();
  await flush();
  const done = r.entry.act("eject", "a", "Eject A");
  same([r.tm.last().ms, r.entry.model().busy], [ACTION_TIMEOUT_MS, ["a"]]);
  await r.tm.fire();
  await done;
  same(r.toasts, ["Couldn't eject A: it took too long"]);
  same(r.entry.model().busy, []);
  r.entry.stop();
});

Deno.test("entry: no action function means no actions in the model", async () => {
  const r = rig(() => Promise.resolve({ activity: "ok", lines: [{ key: "a", text: "A", action: act }] }));
  r.entry.start();
  await flush();
  same(r.entry.model().status.lines[0].action, undefined);
  r.entry.stop();
});

Deno.test("entry: stop ends the polling", async () => {
  const r = rig(() => Promise.resolve({ activity: "ok" }));
  r.entry.start();
  await flush();
  r.entry.stop();
  same(r.env.last(), undefined);
});
