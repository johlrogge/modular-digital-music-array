// The Drives extension against a fake host: the requests it sends, how it reads the answers, what it
// does about refusals, and the page it draws (ADR-049 sections 6, 7.2, 11).
import { cancelImport, createDrives, dismissJob, ejectDevice, ejectByKey, listDevices, loadDrives, perform, planImport, startImport } from "../drivesApi.js";
import { BUSY_MS, IDLE_MS, drivesPage } from "../drivesPage.js";
import { init } from "../main.js";
import { fakeHost, refusal } from "../../../mdma-console/tests-js/fixtures/fakeHost.js";
import { navStatusOf } from "../../../mdma-console/static/js/navLogic.js";
import { copying, devicesAnswer, devicesAnswerJson, ejected, entry, job, planned, statusAnswer, statusAnswerJson } from "./fixtures.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

/** A node: answers the two polls from `devices` and `status`, and anything else with `others` (or the status). */
function node({ devices = [entry("sda1")], status = null, lines = [], others = {} } = {}) {
  return (request) => {
    const key = request.type + ":" + request.op;
    if (key in others) return others[key];
    if (key === "Devices:ListDevices") return devicesAnswer(devices);
    if (key === "Devices:Eject") return { type: "Devices", data: { op: "Ejected", device: request.device, name: "MUSIC" } };
    if (key.startsWith("Import:")) return statusAnswer(status, lines);
    throw new Error("unexpected " + key);
  };
}

const asked = (host) => host.calls.map((c) => c.request);
const tick = () => new Promise((r) => setTimeout(r, 0));

// ---- the requests and the envelopes -----------------------------------------------------------------

Deno.test("the requests are the source protocol's, tagged as it tags them", () => {
  same(listDevices(), { type: "Devices", op: "ListDevices" });
  same(planImport("sda1"), { type: "Import", op: "Plan", device: "sda1" });
  same(startImport("sda1", 3), { type: "Import", op: "Start", device: "sda1", plan_id: 3 });
  same(cancelImport(), { type: "Import", op: "Cancel" });
  same(dismissJob(4), { type: "Import", op: "Dismiss", job: 4 });
  same(ejectDevice("sda1"), { type: "Devices", op: "Eject", device: "sda1" });
});

Deno.test("the answers the tests use are the envelopes the protocol writes", () => {
  // (fixtures/*_answer.json are read and written again by the Rust types in console_part.rs)
  same(devicesAnswer(devicesAnswerJson.data.devices), devicesAnswerJson);
  same(statusAnswer(statusAnswerJson.data.status, statusAnswerJson.data.lines), statusAnswerJson);
});

Deno.test("loadDrives asks for the list and the job, and unwraps both and the words for the job", async () => {
  const host = fakeHost({ script: node({ status: copying(), lines: ["copying 3/9 files"] }) });
  const loaded = await loadDrives(host);
  same(asked(host), [{ type: "Devices", op: "ListDevices" }, { type: "Import", op: "Status" }]);
  same(loaded.devices.length, 1);
  same(loaded.status.phase, "copying");
  same(loaded.lines, ["copying 3/9 files"]);
  same(await loadDrives(fakeHost({ script: node() })), { devices: [entry("sda1")], status: null, lines: [] });
  // an answer of a node from before `lines` has none
  const old = { type: "Import", data: { op: "Status", status: null } };
  same((await loadDrives(fakeHost({ script: node({ others: { "Import:Status": old } }) }))).lines, []);
});

Deno.test("an answer that is not the one asked for is an error, not a silent empty list", async () => {
  const host = fakeHost({ script: node({ others: { "Devices:ListDevices": { type: "Import", data: { op: "Status", status: null } } } }) });
  let failed = false;
  await loadDrives(host).catch(() => (failed = true));
  same(failed, true);
});

// ---- sharing the node's answers ---------------------------------------------------------------------

Deno.test("loads in flight are shared, and a fresh answer is reused for a second", async () => {
  let t = 0;
  const host = fakeHost({ script: node() });
  const drives = createDrives(host, { now: () => t });
  await Promise.all([drives.load(), drives.load(), drives.load()]);
  same(host.calls.length, 2); // one list, one status
  t = 500;
  await drives.load();
  same(host.calls.length, 2);
  t = 1500;
  await drives.load();
  same(host.calls.length, 4);
  await drives.load({ fresh: true });
  same(host.calls.length, 6);
});

Deno.test("an answer that was asked for before a fresher one came does not overwrite it", async () => {
  let release;
  const gate = new Promise((r) => (release = r));
  let lists = 0;
  const host = fakeHost({
    script: async (request) => {
      if (request.op === "ListDevices") return ++lists === 1 ? (await gate, devicesAnswer([])) : devicesAnswer([entry("sda1")]);
      return statusAnswer(null);
    },
  });
  const drives = createDrives(host);
  const heard = [];
  drives.onLoaded((loaded) => heard.push(loaded.devices.length));
  const slow = drives.load();
  const fresh = await drives.load({ fresh: true });
  same(fresh.devices.length, 1);
  release();
  const late = await slow;
  same(late.devices.length, 1); // what it is told is the fresher answer
  same(drives.last().devices.length, 1);
  same(heard, [1]); // and nobody hears the old one
});

Deno.test("onLoaded hears every applied answer until it is stopped", async () => {
  const drives = createDrives(fakeHost({ script: node() }));
  const heard = [];
  const stop = drives.onLoaded((loaded) => heard.push(loaded.devices.length));
  await drives.load({ fresh: true });
  stop();
  await drives.load({ fresh: true });
  same(heard, [1]);
});

// ---- the menu entry ---------------------------------------------------------------------------------

Deno.test("nav status: a drive, then the same drive copying asks for a faster poll", async () => {
  const idle = await createDrives(fakeHost({ script: node() })).navStatus();
  same([idle.activity, "poll_s" in idle], ["ok", false]);
  const busy = await createDrives(fakeHost({ script: node({ status: copying() }) })).navStatus();
  same([busy.activity, busy.poll_s, busy.lines[0].detail], ["busy", 2, "Copying 3 of 9"]);
  same(navStatusOf(busy).pollS, 2);
});

Deno.test("nav status: a failure the node says was seen is ok, and a refusal of the poll is the console's to count", async () => {
  const failed = job("failed", { error: "no driver", job: 4 });
  same((await createDrives(fakeHost({ script: node({ status: failed }) })).navStatus()).activity, "attention");
  same((await createDrives(fakeHost({ script: node({ status: { ...failed, acknowledged: true } }) })).navStatus()).activity, "ok");

  const down = createDrives(fakeHost({ script: node({ others: { "Devices:ListDevices": refusal("unreachable") } }) }));
  let kind = "";
  await down.navStatus().catch((e) => (kind = e.kind));
  same(kind, "unreachable");
});

Deno.test("nav action eject: ejects the drive of the line and says it can be unplugged", async () => {
  const host = fakeHost({ script: node() });
  await createDrives(host).navAction("eject", "sda1");
  same(asked(host).at(-1), { type: "Devices", op: "Eject", device: "sda1" });
  // (a node from before power-off says nothing of it)
  same(host.toasts, ["MUSIC is ejected; safe to remove (couldn't power it off)."]);
  same(host.confirmed, []);
});

Deno.test("eject toast: powered off, left on purpose, or failed, as the node's answer says", async () => {
  const answering = (power) => fakeHost({ script: node({ others: { "Devices:Eject": { type: "Devices", data: { op: "Ejected", device: "sda1", name: "MUSIC", power } } } }) });
  const toastFor = async (power) => {
    const host = answering(power);
    await createDrives(host).navAction("eject", "sda1");
    return host.toasts;
  };
  same(await toastFor({ result: "done" }), ["MUSIC is ejected and powered off; safe to remove."]);
  // a card reader stays on the bus on purpose: no fault wording
  same(await toastFor({ result: "skipped", reason: "a card reader" }), ["MUSIC is ejected; safe to remove."]);
  same(await toastFor({ result: "failed" }), ["MUSIC is ejected; safe to remove (couldn't power it off)."]);
});

Deno.test("nav action eject while an import runs asks first; no stops it", async () => {
  const no = fakeHost({ script: node({ status: copying() }), confirms: [false] });
  await createDrives(no).navAction("eject", "sda1");
  same(no.confirmed.length, 1);
  same(asked(no).some((r) => r.op === "Eject"), false);

  const yes = fakeHost({ script: node({ status: copying() }), confirms: [true] });
  await createDrives(yes).navAction("eject", "sda1");
  same(asked(yes).at(-1), { type: "Devices", op: "Eject", device: "sda1" });
});

Deno.test("eject looks again before it decides on the question, whatever was drawn", async () => {
  // what the page drew: idle. What the node says now: copying.
  let now = null;
  const host = fakeHost({ script: (request) => node({ status: now })(request), confirms: [false] });
  const drives = createDrives(host);
  await drives.load({ fresh: true });
  now = copying();
  const result = await drives.eject("sda1");
  same([result.ok, host.confirmed.length], [false, 1]);
  same(asked(host).some((r) => r.op === "Eject"), false);
  // the same function the menu uses
  same((await ejectByKey(host, "sdz9", { reload: drives.load, model: drives.model })).gone, true);
});

Deno.test("nav action eject: a drive already gone is a note, a refusal is thrown for the console to word", async () => {
  const gone = fakeHost({ script: node({ devices: [] }) });
  await createDrives(gone).navAction("eject", "sda1");
  same(gone.toasts, ["That drive is already gone."]);
  same(asked(gone).some((r) => r.op === "Eject"), false);

  const vanished = fakeHost({ script: node({ others: { "Devices:Eject": refusal("not_found") } }) });
  await createDrives(vanished).navAction("eject", "sda1");
  same(vanished.toasts, ["MUSIC is no longer connected."]);

  const busy = refusal("busy", { message: "cannot eject sda1 now: an import of a drive is still running; try again in a moment", retryAfter: 3 });
  const held = fakeHost({ script: node({ others: { "Devices:Eject": busy } }) });
  let thrown = null;
  await createDrives(held).navAction("eject", "sda1").catch((e) => (thrown = e));
  same(thrown === busy, true);

  const other = fakeHost({ script: node() });
  await createDrives(other).navAction("something-else", "sda1");
  same(other.calls.length, 0);
});

// ---- the page's actions -----------------------------------------------------------------------------

const drive = { key: "sda1", label: "MUSIC", running: false, planId: null, job: 4 };

Deno.test("perform: plan, start with the plan that was read, cancel, dismiss the job", async () => {
  const host = fakeHost({ script: node() });
  same((await perform(host, drive, "plan")).ok, true);
  same((await perform(host, { ...drive, planId: 3 }, "start")).ok, true);
  same((await perform(host, drive, "cancel")).ok, true);
  same((await perform(host, drive, "dismiss")).ok, true);
  same(asked(host), [planImport("sda1"), startImport("sda1", 3), cancelImport(), dismissJob(4)]);
});

Deno.test("perform: a start with no plan is not sent", async () => {
  const host = fakeHost({ script: node() });
  const r = await perform(host, drive, "start");
  same([r.ok, r.notice, host.calls.length], [false, "There is no plan to start. Plan the import again.", 0]);
});

Deno.test("perform: planning a drive while another's plan waits asks first", async () => {
  const no = fakeHost({ script: node(), confirms: [false] });
  const r = await perform(no, { ...drive, dropsPlanOf: "STICK" }, "plan");
  same([r.ok, no.calls.length, no.confirmed[0].body.includes("STICK")], [false, 0, true]);
  const yes = fakeHost({ script: node(), confirms: [true] });
  await perform(yes, { ...drive, dropsPlanOf: "STICK" }, "plan");
  same(asked(yes), [planImport("sda1")]);
});

Deno.test("perform: busy is worded with the node's sentence and waits as long as the node said", async () => {
  const busy = refusal("busy", { message: "busy: a render is running; try again when it is done", retryAfter: 12 });
  const r = await perform(fakeHost({ script: node({ others: { "Import:Plan": busy } }) }), drive, "plan");
  same([r.ok, r.retrySeconds, r.notice, r.gone], [false, 12, "Couldn't plan the import: busy: a render is running; try again when it is done", false]);
});

Deno.test("perform: not_found is the drive being gone", async () => {
  const r = await perform(fakeHost({ script: node({ others: { "Import:Plan": refusal("not_found", { message: "no attached device is named sda1" }) } }) }), drive, "plan");
  same([r.ok, r.gone, r.notice, r.retrySeconds], [false, true, "MUSIC is no longer connected.", null]);
});

Deno.test("perform: a node that cannot be reached waits 5 s; a stale plan or dismiss says what the node said", async () => {
  const down = await perform(fakeHost({ script: node({ others: { "Import:Plan": refusal("unreachable") } }) }), drive, "plan");
  same([down.retrySeconds, down.notice], [5, "Couldn't plan the import: The node did not answer."]);
  const stale = await perform(fakeHost({ script: node({ others: { "Import:Start": refusal("conflict", { message: "plan 3 is not the plan that was made (7); plan again" }) } }) }), { ...drive, planId: 3 }, "start");
  same([stale.ok, stale.retrySeconds, stale.notice], [false, null, "Couldn't start the import: plan 3 is not the plan that was made (7); plan again"]);
  const late = await perform(fakeHost({ script: node({ others: { "Import:Dismiss": refusal("conflict", { message: "job 4 is not the last job (5); look again" }) } }) }), drive, "dismiss");
  same(late.notice, "Couldn't dismiss it: job 4 is not the last job (5); look again");
});

Deno.test("perform: eject of a drive that works asks, and a no sends nothing", async () => {
  const host = fakeHost({ script: node(), confirms: [false] });
  const r = await perform(host, { ...drive, running: true }, "eject");
  same([r.ok, r.notice, host.calls.length, host.confirmed[0].destructive], [false, null, 0, true]);
});

Deno.test("perform: every state-changing action asks the menu to look at once, once", async () => {
  for (const [id, d] of [["plan", drive], ["start", { ...drive, planId: 3 }], ["cancel", drive], ["dismiss", drive], ["eject", drive]]) {
    const host = fakeHost({ script: node() });
    await perform(host, d, id);
    same([id, host.refreshed], [id, 1]);
  }
});

Deno.test("perform: the menu looks again after a refusal too, but not when nothing was sent", async () => {
  const refused = fakeHost({ script: node({ others: { "Import:Start": refusal("conflict", { message: "plan 3 is not the plan that was made (7); plan again" }) } }) });
  await perform(refused, { ...drive, planId: 3 }, "start");
  same(refused.refreshed, 1);
  const declined = fakeHost({ script: node(), confirms: [false] });
  await perform(declined, { ...drive, running: true }, "eject");
  await perform(declined, drive, "start"); // no plan to start
  same(declined.refreshed, 0);
});

Deno.test("an eject from the menu asks the menu to look at once too", async () => {
  const host = fakeHost({ script: node() });
  await createDrives(host).navAction("eject", "sda1");
  same(host.refreshed, 1);
});

// ---- the page ---------------------------------------------------------------------------------------

/** The timers a poller and the page ask for, to be fired by hand; the clock is theirs too. */
function clock() {
  const c = {
    at: 0,
    timers: [],
    setTimer(fn, ms) {
      const t = { fn, ms, cleared: false, fired: false };
      c.timers.push(t);
      return t;
    },
    clearTimer(t) {
      t.cleared = true;
    },
    now: () => c.at,
    hidden: () => false,
    onVisibility: () => () => {},
    /** The timers still waiting. */
    live: () => c.timers.filter((t) => !t.cleared && !t.fired),
    /** Fire the timer waiting with `ms`. */
    fire(ms) {
      const t = c.live().find((x) => x.ms === ms);
      if (!t) throw new Error("no timer waits " + ms + " ms: " + JSON.stringify(c.live().map((x) => x.ms)));
      t.fired = true;
      t.fn();
    },
  };
  return c;
}

/** Every node of a fake host's tree, depth first. */
function* walk(node) {
  if (Array.isArray(node)) for (const n of node) yield* walk(n);
  else if (node && typeof node === "object") {
    yield node;
    yield* walk(node.kids);
  }
}
const buttonsOf = (root) => [...walk(root.kids)].filter((n) => n.tag === "button");
const textsOf = (root) => [...walk(root.kids)].map((n) => n.attrs?.text).filter(Boolean);
const labels = (root) => buttonsOf(root).map((b) => b.attrs.text);
const press = (root, label) => buttonsOf(root).find((b) => b.attrs.text === label).attrs.onclick();

async function mount(script, { confirms, clk = clock() } = {}) {
  const host = fakeHost({ script, confirms, env: clk });
  const drives = createDrives(host);
  const root = { kids: [] };
  const cleanup = drivesPage(host, drives, root, clk);
  await tick();
  return { host, drives, root, cleanup, clk };
}

Deno.test("page: shows the drive and offers the import; the click plans it", async () => {
  const { host, root, cleanup } = await mount(node());
  same(labels(root), ["Import into inbox", "Eject"]);
  same(textsOf(root).includes("Ready"), true);
  same(buttonsOf(root).map((b) => b.attrs["data-k"]), ["sda1:plan", "sda1:eject"]);
  press(root, "Import into inbox");
  await tick();
  same(asked(host).filter((r) => r.op === "Plan"), [planImport("sda1")]);
  cleanup();
});

Deno.test("page: a plan that waits shows the node's lines and Start import sends the plan id", async () => {
  const { host, root, cleanup } = await mount(node({ status: planned(), lines: ["5 new (50 bytes)"] }));
  same(textsOf(root).includes("5 new (50 bytes)"), true);
  same(labels(root), ["Start import", "Not now", "Eject"]);
  press(root, "Start import");
  await tick();
  same(asked(host).filter((r) => r.op === "Start"), [startImport("sda1", 3)]);
  cleanup();
});

Deno.test("page: the plan's words are one block, the headline first and each detail on its own line", async () => {
  const words = ["6 new tracks to copy (590 MB) into usb/MUSIC in the inbox", "1 duplicate on the drive, copied once", "2 unreadable or unsupported, skipped"];
  const { root, cleanup } = await mount(node({ status: planned(), lines: words }));
  const said = [...walk(root.kids)].find((n) => n.attrs?.class === "said");
  const parts = said.kids.filter(Boolean);
  same(parts.map((k) => [k.attrs.class, k.attrs.text]), [["said-head", words[0]], ["said-line", words[1]], ["said-line", words[2]]]);
  same(parts.some((k) => k.attrs.style !== undefined), false);
  cleanup();
});

Deno.test("page: copying shows progress and Cancel import; the plugin's text never becomes markup", async () => {
  const { host, root, cleanup } = await mount(node({ status: copying(), lines: ["<img src=x onerror=alert(1)>"] }));
  same(labels(root), ["Cancel import", "Eject"]);
  const nodes = [...walk(root.kids)];
  same(nodes.some((n) => n.attrs && "html" in n.attrs), false);
  same(textsOf(root).includes("<img src=x onerror=alert(1)>"), true);
  const bar = nodes.find((n) => n.attrs?.role === "progressbar");
  same(bar.attrs["aria-label"], "MUSIC progress");
  press(root, "Cancel import");
  await tick();
  same(asked(host).some((r) => r.op === "Cancel"), true);
  cleanup();
});

Deno.test("page: a failed import offers Dismiss, which tells the node; once seen the error is gone", async () => {
  const failed = job("failed", { error: "failed to mount sda1: no driver", job: 4 });
  let status = failed;
  const { host, root, cleanup } = await mount((request) => {
    if (request.op === "Dismiss") {
      status = { ...status, acknowledged: true };
      return statusAnswer(status);
    }
    return node({ status })(request);
  });
  same(textsOf(root).includes("failed to mount sda1: no driver"), true);
  same(labels(root), ["Import again", "Dismiss", "Eject"]);
  press(root, "Dismiss");
  await tick();
  same(asked(host).filter((r) => r.op === "Dismiss"), [dismissJob(4)]);
  same(labels(root), ["Import again", "Eject"]);
  same(textsOf(root).includes("failed to mount sda1: no driver"), false);
  cleanup();
});

Deno.test("page: every button that changes something asks the menu to look at once", async () => {
  for (const [script, label] of [
    [node(), "Import into inbox"],
    [node({ status: planned() }), "Start import"],
    [node({ status: planned() }), "Not now"],
    [node({ status: copying() }), "Cancel import"],
    [node({ status: job("failed", { error: "x", job: 4 }) }), "Dismiss"],
    [node(), "Eject"],
  ]) {
    const { host, root, cleanup } = await mount(script);
    press(root, label);
    await tick();
    same([label, host.refreshed], [label, 1]);
    cleanup();
  }
});

Deno.test("page: an ejected drive says it is safe to remove and offers no button", async () => {
  const { root, cleanup } = await mount(node({ devices: [ejected("sda1")] }));
  same(textsOf(root).includes("Ejected, safe to remove"), true);
  same(labels(root), []);
  cleanup();
});

Deno.test("page: a busy refusal is said in the node's words, the buttons wait, then are free and the page looks again", async () => {
  const busy = refusal("busy", { message: "busy: a render is running; try again when it is done", retryAfter: 30 });
  const { host, root, cleanup, clk } = await mount(node({ others: { "Import:Plan": busy } }));
  press(root, "Import into inbox");
  await tick();
  same(textsOf(root).includes("Couldn't plan the import: busy: a render is running; try again when it is done"), true);
  same(buttonsOf(root).map((b) => b.attrs["aria-disabled"]), ["true", "true"]);
  // a click while it waits is ignored
  const before = host.calls.length;
  press(root, "Import into inbox");
  await tick();
  same(host.calls.length, before);
  // the time is up: free again, and one look at the node
  clk.at = 30_000;
  clk.fire(30_000);
  await tick();
  same(buttonsOf(root).map((b) => b.attrs["aria-disabled"]), [null, null]);
  same(host.calls.length > before, true);
  cleanup();
  same(clk.live().length, 0);
});

Deno.test("page: planning while a plan waits on another drive asks, and a no sends nothing", async () => {
  const two = node({ devices: [entry("sda1"), entry("sdb1", "STICK")], status: planned() });
  const { host, root, cleanup } = await mount(two, { confirms: [false] });
  same(textsOf(root).includes("A plan for MUSIC is waiting; planning this drive drops it."), true);
  press(root, "Import into inbox");
  await tick();
  same(host.confirmed.length, 1);
  same(asked(host).some((r) => r.op === "Plan"), false);
  cleanup();
});

Deno.test("page: no drives says what to do; a node that does not answer says so, and mends when it does", async () => {
  const none = await mount(node({ devices: [] }));
  same(textsOf(none.root).includes("No drives connected. Plug a USB drive or a card into the node."), true);
  none.cleanup();

  let down = true;
  const { root, cleanup, clk } = await mount((request) => (down ? refusal("unreachable") : node()(request)));
  same(textsOf(root).some((t) => t.startsWith("Couldn't ask the node about the drives")), true);
  down = false;
  clk.fire(IDLE_MS);
  await tick();
  same(textsOf(root).some((t) => t.startsWith("Couldn't ask")), false);
  same(labels(root), ["Import into inbox", "Eject"]);
  cleanup();
});

Deno.test("page: it asks every 10 s while idle and every 2 s while a job works, and back", async () => {
  let status = null;
  const { root, cleanup, clk } = await mount((request) => node({ status })(request));
  same(clk.live().map((t) => t.ms), [IDLE_MS]);
  status = copying();
  clk.fire(IDLE_MS);
  await tick();
  same(labels(root), ["Cancel import", "Eject"]);
  same(clk.live().map((t) => t.ms), [BUSY_MS]);
  clk.fire(BUSY_MS);
  await tick();
  same(clk.live().map((t) => t.ms), [BUSY_MS]); // still working: no new poller
  status = job("done", { imported: 9 });
  clk.fire(BUSY_MS);
  await tick();
  same(clk.live().map((t) => t.ms), [IDLE_MS]);
  cleanup();
  same(clk.live().length, 0);
});

Deno.test("page: an answer someone else asked for (the menu's poll) redraws it", async () => {
  let status = null;
  const { root, drives, cleanup } = await mount((request) => node({ status })(request));
  same(labels(root), ["Import into inbox", "Eject"]);
  status = copying();
  await drives.load({ fresh: true });
  same(labels(root), ["Cancel import", "Eject"]);
  cleanup();
});

Deno.test("page: cleanup stops the poll and the listening", async () => {
  const { host, drives, cleanup, clk } = await mount(node());
  cleanup();
  same(clk.live().length, 0);
  const before = host.calls.length;
  await drives.load({ fresh: true }); // a later answer reaches nobody, and nothing breaks
  same(host.calls.length, before + 2);
});

// ---- the module -------------------------------------------------------------------------------------

Deno.test("init returns the page and the nav part keyed by the manifest's ids", async () => {
  const host = fakeHost({ script: node() });
  const parts = init(host);
  same(Object.keys(parts), ["pages", "nav"]);
  same(typeof parts.pages.drives, "function");
  same(Object.keys(parts.nav.drives), ["status", "action"]);
  same((await parts.nav.drives.status()).lines[0].key, "sda1");
  await parts.nav.drives.action("eject", "sda1");
  same(asked(host).at(-1).op, "Eject");
});
