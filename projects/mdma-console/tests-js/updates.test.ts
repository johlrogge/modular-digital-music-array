/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Settings > Updates on utsikt: the page's loop, run against an in-memory DOM, a stubbed fetch, timers
// that run when the test says so and a schedule that draws when the test says so.
import { FakeDocument, type FakeElement } from "./ui/dom.ts";
import { type Answer, assertEquals, clock, fakeNode, markup, settle } from "./fakeNode.ts";
import { type Action, init, type State, update, updatesPage } from "../static/js/updates.ts";
import { handFrames } from "./handFrames.ts";

const PACKAGES = [
  { name: "mdma-console", version: "0.60.0_1", update_version: "0.61.0_1" },
  { name: "mdma-usb", version: "0.3.0_1", update_version: null, optional: true },
];
const UPDATED = [
  { name: "mdma-console", version: "0.61.0_1", update_version: null },
  { name: "mdma-usb", version: "0.3.0_1", update_version: null, optional: true },
];
const PLUGINS = [{ name: "mdma-bandcamp", version: "0.2.0", description: "Your Bandcamp collection" }];

const ok = (body: unknown): Answer => ({ status: 200, body });
const IDLE = ok({ state: "ok", job: { kind: "update" } });
const RUNNING = ok({ state: "running", job: { kind: "update" } });

/** The node's answers, by "<METHOD> <path>". A POST is answered in each test. */
const LISTING: Record<string, Answer> = {
  "GET /api/packages": ok(PACKAGES),
  "GET /api/plugins": ok(PLUGINS),
  "GET /api/update-status": IDLE,
};

function page(version = "0.60.0") {
  const doc = new FakeDocument();
  const root = doc.createElement("div");
  const body = doc.createElement("div");
  root.insertBefore(body, null);
  const draws: (() => void)[] = [];
  const said: string[] = [];
  const reported: unknown[] = [];
  const asked: (() => void)[] = [];
  let reloads = 0;
  let refreshes = 0;
  const time = clock();
  const leave = updatesPage(body, {
    doc,
    frames: handFrames(doc, (draw) => draws.push(draw)),
    say: (text) => said.push(text),
    report: (error) => reported.push(error),
    confirm: (yes) => asked.push(yes),
    reloadPage: () => reloads++,
    refreshExtensions: () => refreshes++,
    version,
    env: time.env,
    now: time.now,
  });
  const draw = () => draws.splice(0).forEach((d) => d());
  const button = (text: string): FakeElement | undefined => body.all("button").find((b) => b.text === text);
  const press = (text: string) => button(text)!.fire("click");
  /** Settles and draws. */
  const after = async () => {
    await settle();
    draw();
  };
  return {
    doc,
    body,
    draw,
    after,
    said,
    asked,
    time,
    leave,
    button,
    press,
    reloads: () => reloads,
    refreshes: () => refreshes,
    /** What the loop caught being thrown, as text. A page that works reports nothing. */
    reports: () => reported.map(String),
    summary: () => body.all("div").find((d) => d.getAttribute("role") === "status")!.text,
    problem: () => body.all("pre")[0]!.text,
    held: () => body.all("button").map((b) => b.getAttribute("disabled") !== null),
    labels: () => body.all("button").map((b) => b.text),
    lists: () => body.all("div").filter((d) => d.getAttribute("role") === "list").map((d) => d.getAttribute("aria-label")),
    rows: (label: string) =>
      body.all("div").find((d) => d.getAttribute("aria-label") === label)!.children.map((r) => (r as FakeElement).text),
  };
}

/* ------------------------------------------------------------ load */

Deno.test("updates: loading, then the packages with their updates and the plugins to install", async () => {
  const node = fakeNode(LISTING, ["GET /api/packages"]);
  try {
    const p = page();
    p.draw();
    assertEquals(p.body.all("div").filter((d) => d.getAttribute("class") === "empty").map((d) => d.text), ["Loading…", "Loading…"]);
    node.release("GET /api/packages");
    await p.after();
    assertEquals(p.summary(), "1 update available");
    assertEquals(p.lists(), ["Packages", "Optional plugins"]);
    assertEquals(p.rows("Packages"), ["mdma-console0.60.0_1 → 0.61.0_1", "mdma-usb0.3.0_1Optional"]);
    const console = p.body.all("span").find((s) => s.getAttribute("aria-label") !== null)!;
    assertEquals(console.getAttribute("aria-label"), "0.60.0_1, update to 0.61.0_1");
    assertEquals(p.rows("Optional plugins"), ["mdma-bandcamp0.2.0 · Your Bandcamp collectionInstall"]);
    assertEquals(p.button("Install")!.getAttribute("aria-label"), "Install mdma-bandcamp");
    assertEquals(p.labels(), ["Check for updates", "Update all", "Install"]);
    assertEquals(p.held(), [false, false, false]);
    assertEquals(p.body.all("h2").map((e) => e.text), ["Optional plugins"]);
    assertEquals(p.problem(), "");
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("updates: empty lists say so, and Update all is left out when nothing has an update", async () => {
  const node = fakeNode({ ...LISTING, "GET /api/packages": ok([]), "GET /api/plugins": ok([]) });
  try {
    const p = page();
    await p.after();
    assertEquals(p.body.text, "No updates found. Check for newer versions.No MDMA packages installedNothing on this node can be updated.Check for updates");
    assertEquals(p.labels(), ["Check for updates"]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("updates: failed lists say why, and each Try again loads its own list again", async () => {
  const node = fakeNode({ ...LISTING, "GET /api/packages": "offline", "GET /api/plugins": "offline" });
  try {
    const p = page();
    await p.after();
    assertEquals(p.summary(), "");
    assertEquals(
      p.body.text,
      "Couldn't load the packagesThe node did not answer. Try again in a moment.Try againCheck for updates" +
        "Optional pluginsCouldn't load the optional pluginsThe node did not answer. Try again in a moment.Try again",
    );
    node.answers["GET /api/plugins"] = LISTING["GET /api/plugins"]!;
    p.body.all("button").filter((b) => b.text === "Try again")[1]!.fire("click");
    await p.after();
    assertEquals(p.lists(), ["Optional plugins"]);
    assertEquals(node.sent.filter((s) => s.path === "/api/packages").length, 1);
    node.answers["GET /api/packages"] = LISTING["GET /api/packages"]!;
    p.press("Try again");
    p.draw();
    assertEquals(p.body.all("div").find((d) => d.getAttribute("class") === "empty")!.text, "Loading…");
    await p.after();
    assertEquals(p.lists(), ["Packages", "Optional plugins"]);
    assertEquals(p.summary(), "1 update available");
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

// Before utsikt, the page moved the focus to the summary when the pressed button was about to go. The
// focus now goes to the nearest button instead, and the summary, a status region, still says the news.
Deno.test("updates: Try again on the packages leaves the focus on Check for updates, not on the body", async () => {
  const node = fakeNode({ ...LISTING, "GET /api/packages": "offline" });
  try {
    const p = page();
    await p.after();
    const retry = p.button("Try again")!;
    p.doc.activeElement = retry;
    node.answers["GET /api/packages"] = LISTING["GET /api/packages"]!;
    retry.fire("click");
    p.draw();
    assertEquals(p.doc.activeElement === p.button("Check for updates"), true);
    await p.after();
    assertEquals(p.doc.activeElement === p.button("Check for updates"), true);
    assertEquals(p.summary(), "1 update available");
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ check for updates */

Deno.test("updates: Check for updates holds every button, sends once, then reads the lists again", async () => {
  const node = fakeNode({ ...LISTING, "POST /check-updates": ok({}) }, ["POST /check-updates"]);
  try {
    const p = page();
    await p.after();
    p.press("Check for updates");
    p.draw();
    assertEquals(p.held(), [true, true, true]);
    assertEquals(p.body.all("div")[0]!.getAttribute("aria-busy"), "true");
    p.press("Check for updates");
    p.press("Update all");
    p.press("Install");
    assertEquals(node.posts().map((s) => s.path), ["/check-updates"]);
    assertEquals(p.asked.length, 0);
    node.answers["GET /api/packages"] = ok(UPDATED);
    node.release("POST /check-updates");
    await p.after();
    assertEquals(p.held(), [false, false]);
    assertEquals(p.summary(), "No updates found. Check for newer versions.");
    assertEquals(p.labels(), ["Check for updates", "Install"]);
    assertEquals(node.sent.filter((s) => s.path === "/api/packages").length, 2);
    assertEquals(p.said, []);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("updates: a failed check toasts why and releases the buttons", async () => {
  const node = fakeNode(LISTING);
  try {
    const p = page();
    await p.after();
    p.press("Check for updates");
    await p.after();
    assertEquals(p.said, ["Couldn't check for updates: The node did not answer. Try again in a moment."]);
    assertEquals(p.held(), [false, false, false]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ Update all */

Deno.test("updates: Update all asks first, and Cancel sends nothing", async () => {
  const node = fakeNode({ ...LISTING, "POST /update-all": ok({}) });
  try {
    const p = page();
    await p.after();
    p.press("Update all");
    await p.after();
    assertEquals(p.asked.length, 1);
    assertEquals(node.posts(), []);
    assertEquals(p.held(), [false, false, false]);
  } finally {
    node.restore();
  }
});

Deno.test("updates: Update all polls through the console's restart, and done reloads the page", async () => {
  const node = fakeNode({ ...LISTING, "POST /update-all": ok({}) });
  try {
    const p = page();
    await p.after();
    p.press("Update all");
    p.asked[0]!();
    await p.after();
    assertEquals(node.posts().map((s) => s.path), ["/update-all"]);
    assertEquals(p.summary(), "Updating…");
    assertEquals(p.held(), [true, true, true]);
    node.answers["GET /api/update-status"] = RUNNING;
    await p.time.pass(1500);
    node.answers["GET /api/packages"] = "offline"; // the console restarts
    await p.time.pass(1500 * 2);
    node.answers["GET /api/packages"] = { status: 404, body: { error: "not found" } }; // not up yet
    await p.time.pass(1500);
    assertEquals([p.reloads(), p.time.waiting()], [0, 1]);
    node.answers["GET /api/packages"] = ok(UPDATED);
    node.answers["GET /api/update-status"] = IDLE;
    await p.time.pass(1500);
    p.draw();
    assertEquals([p.reloads(), p.time.waiting()], [1, 0]);
    assertEquals(p.problem(), "");
    assertEquals(p.said, []);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("updates: a refused Update all toasts why and releases the buttons", async () => {
  const node = fakeNode({ ...LISTING, "POST /update-all": { status: 409, body: { error: "a job is running" } } });
  try {
    const p = page();
    await p.after();
    p.press("Update all");
    p.asked[0]!();
    await p.after();
    assertEquals(p.said, ["Couldn't update: a job is running"]);
    assertEquals(p.held(), [false, false, false]);
    assertEquals(p.time.waiting(), 0);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("updates: a job that fails says why with its log, and the buttons are released", async () => {
  const node = fakeNode({ ...LISTING, "POST /update-all": ok({}) });
  try {
    const p = page();
    await p.after();
    p.press("Update all");
    p.asked[0]!();
    await p.after();
    node.answers["GET /api/update-status"] = ok({ state: "failed", job: { kind: "update" }, code: 1, log_tail: ["no space", "abort"] });
    await p.time.pass(1500);
    p.draw();
    assertEquals(p.problem(), "Couldn't update: xbps-install failed with exit code 1\nno space\nabort");
    assertEquals(p.held(), [false, false, false]);
    assertEquals([p.reloads(), p.time.waiting()], [0, 0]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("updates: a job never heard of again is given up, with where its log is", async () => {
  const node = fakeNode({ ...LISTING, "POST /update-all": ok({}) });
  try {
    const p = page();
    await p.after();
    p.press("Update all");
    p.asked[0]!();
    await p.after();
    node.answers["GET /api/packages"] = "offline";
    await p.time.pass(180000);
    p.draw();
    assertEquals(p.problem(), "");
    await p.time.pass(1500);
    p.draw();
    assertEquals(p.problem(), "Couldn't update: taking too long, see /var/log/mdma-update/all.log");
    assertEquals(p.held(), [false, false, false]);
    assertEquals([p.reloads(), p.time.waiting()], [0, 0]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ plugin installs */

const INSTALL = "POST /api/plugins/mdma-bandcamp/install";
const WITH_PLUGIN = [...PACKAGES, { name: "mdma-bandcamp", version: "0.2.0_1", update_version: null, optional: true }];

Deno.test("updates: a plugin install that leaves the console as it was refreshes the extensions, not the page", async () => {
  const node = fakeNode({ ...LISTING, [INSTALL]: ok({}) });
  try {
    const p = page();
    await p.after();
    p.press("Install");
    await p.after();
    assertEquals(node.posts().map((s) => s.path), ["/api/plugins/mdma-bandcamp/install"]);
    assertEquals(p.summary(), "Installing mdma-bandcamp…");
    assertEquals(p.held(), [true, true, true]);
    node.answers["GET /api/packages"] = ok(WITH_PLUGIN);
    node.answers["GET /api/update-status"] = ok({ state: "ok", job: { kind: "install", package: "mdma-bandcamp" } });
    node.answers["GET /api/plugins"] = ok([]);
    await p.time.pass(1500);
    await p.after();
    assertEquals([p.reloads(), p.refreshes(), p.time.waiting()], [0, 1, 0]);
    assertEquals(p.rows("Packages").length, 3);
    assertEquals(p.lists(), ["Packages"]);
    assertEquals(p.held(), [false, false]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("updates: a plugin install that updated the console reloads the page", async () => {
  const node = fakeNode({ ...LISTING, [INSTALL]: ok({}) });
  try {
    const p = page("0.60.0");
    await p.after();
    p.press("Install");
    await p.after();
    // The install pulled in a newer console: the list of the poll that says done shows it.
    node.answers["GET /api/packages"] = ok([...UPDATED, WITH_PLUGIN[2]]);
    node.answers["GET /api/update-status"] = ok({ state: "ok", job: { kind: "install", package: "mdma-bandcamp" } });
    await p.time.pass(1500);
    assertEquals([p.reloads(), p.refreshes()], [1, 0]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ the last job, on load */

Deno.test("updates: a job that runs when the page loads is followed, with the buttons held", async () => {
  const node = fakeNode({ ...LISTING, "GET /api/update-status": RUNNING });
  try {
    const p = page();
    await p.after();
    assertEquals(p.summary(), "Updating…");
    assertEquals(p.held(), [true, true, true]);
    p.press("Check for updates");
    assertEquals(node.posts(), []);
    node.answers["GET /api/packages"] = ok(UPDATED);
    node.answers["GET /api/update-status"] = IDLE;
    await p.time.pass(1500);
    assertEquals(p.reloads(), 1);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("updates: a last job that failed is said on load, with its log", async () => {
  const last = { state: "failed", job: { kind: "install", package: "mdma-usb" }, code: null, log_tail: ["power lost"] };
  const node = fakeNode({ ...LISTING, "GET /api/update-status": ok(last) });
  try {
    const p = page();
    await p.after();
    assertEquals(p.problem(), "Couldn't install mdma-usb: interrupted (reboot or crash)\npower lost");
    assertEquals(p.held(), [false, false, false]);
    assertEquals(p.time.waiting(), 0);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("updates: a failed ask for the last job on load is said, not dropped", async () => {
  const node = fakeNode({ ...LISTING, "GET /api/update-status": { status: 500, body: { error: "no status file" } } });
  try {
    const p = page();
    await p.after();
    assertEquals(p.problem(), "Couldn't read how the last job went: no status file");
    assertEquals(p.held(), [false, false, false]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("updates: a node where no job has run (null) says nothing about one", async () => {
  const node = fakeNode({ ...LISTING, "GET /api/update-status": ok(null) });
  try {
    const p = page();
    await p.after();
    assertEquals([p.problem(), p.summary()], ["", "1 update available"]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ leaving */

Deno.test("updates: a click after leaving sends nothing", async () => {
  const node = fakeNode({ ...LISTING, "POST /check-updates": ok({}) });
  try {
    const p = page();
    await p.after();
    const check = p.button("Check for updates")!;
    p.leave();
    check.fire("click");
    await p.after();
    assertEquals(node.posts(), []);
    // Leaving drew the page empty (pageRoots.ts), and the click draws nothing.
    assertEquals(markup(p.body), "div");
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("updates: leaving the page stops the polling", async () => {
  const node = fakeNode({ ...LISTING, "POST /update-all": ok({}) });
  try {
    const p = page();
    await p.after();
    p.press("Update all");
    p.asked[0]!();
    await p.after();
    node.answers["GET /api/update-status"] = RUNNING;
    await p.time.pass(1500);
    assertEquals(p.time.waiting(), 1);
    p.leave();
    const sent = node.sent.length;
    await p.time.pass(60000);
    assertEquals([p.time.waiting(), node.sent.length, p.reloads()], [0, sent, 0]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("updates: leaving stops the polling even when drawing the page empty throws, and says what threw", async () => {
  const node = fakeNode({ ...LISTING, "POST /update-all": ok({}) });
  try {
    const p = page();
    await p.after();
    p.press("Update all");
    p.asked[0]!();
    await p.after();
    node.answers["GET /api/update-status"] = RUNNING;
    await p.time.pass(1500);
    assertEquals(p.time.waiting(), 1);
    p.body.removeChild = () => {
      throw new Error("the page refused");
    };
    p.leave();
    const sent = node.sent.length;
    await p.time.pass(60000);
    assertEquals([p.time.waiting(), node.sent.length, p.reloads()], [0, sent, 0]);
    assertEquals(p.reports(), ["Error: the page refused"]);
  } finally {
    node.restore();
  }
});

Deno.test("updates: an answer after leaving does nothing", async () => {
  const node = fakeNode({ ...LISTING, "POST /update-all": ok({}) }, ["POST /update-all"]);
  try {
    const p = page();
    await p.after();
    p.press("Update all");
    p.asked[0]!();
    await p.after();
    p.leave();
    node.release("POST /update-all");
    await p.after();
    await p.time.pass(60000);
    assertEquals([p.time.waiting(), node.sent.filter((s) => s.method === "GET").length], [0, 3]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("updates: a confirm answered after leaving sends nothing", async () => {
  const node = fakeNode({ ...LISTING, "POST /update-all": ok({}) });
  try {
    const p = page();
    await p.after();
    p.press("Update all");
    p.leave();
    p.asked[0]!();
    await p.after();
    assertEquals(node.posts(), []);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ update, pure */

const loaded = (): State => {
  let state = init("0.60.0").state;
  for (const action of [
    { type: "loaded", list: "packages", gen: 0, rows: [{ name: "a", version: "1", update: "2", optional: false }] },
    { type: "loaded", list: "plugins", gen: 0, rows: [] },
  ] as Action[]) state = update(state, action).state;
  return state;
};

function assertStays(state: State, action: Action): void {
  assertEquals(update(state, action), { state, effects: [] });
}

Deno.test("update: the first packages answer asks for the last job, once", () => {
  const first = update(init("0.60.0").state, { type: "loadFailed", list: "packages", gen: 0, why: "x" });
  assertEquals(first.effects, [{ type: "askStatus" }]);
  const retried = update(first.state, { type: "retried", list: "packages" });
  assertEquals(update(retried.state, { type: "loaded", list: "packages", gen: 1, rows: [] }).effects, []);
});

Deno.test("update: an answer to an older load is dropped", () => {
  const checking = update(loaded(), { type: "checkPressed" });
  const reloading = update(checking.state, { type: "sent" }).state;
  assertStays(reloading, { type: "loaded", list: "packages", gen: 0, rows: [] });
  assertStays(reloading, { type: "loadFailed", list: "plugins", gen: 0, why: "x" });
});

Deno.test("update: while an action runs, a press, a confirm, a retry or a resumed job does nothing", () => {
  const busy = update(loaded(), { type: "checkPressed" }).state;
  assertStays(busy, { type: "checkPressed" });
  assertStays(busy, { type: "updateAllPressed" });
  assertStays(busy, { type: "confirmed" });
  assertStays(busy, { type: "installPressed", name: "x" });
  assertStays(busy, { type: "status", last: { state: "running" } });
  const failed = update(loaded(), { type: "loadFailed", list: "plugins", gen: 0, why: "x" }).state;
  assertEquals(update(failed, { type: "retried", list: "plugins" }).effects, [{ type: "load", list: "plugins", gen: 1 }]);
  assertStays(update(failed, { type: "checkPressed" }).state, { type: "retried", list: "plugins" });
});

Deno.test("update: the outcome of a job with no job running changes nothing", () => {
  const idle = loaded();
  assertStays(idle, { type: "sent" });
  assertStays(idle, { type: "refused", error: { status: 500 } });
  assertStays(idle, { type: "jobDone", rows: [] });
  assertStays(idle, { type: "jobFailed", said: "x", tail: [] });
  assertStays(idle, { type: "jobLost" });
  assertStays(update(idle, { type: "checkPressed" }).state, { type: "jobLost" });
});

Deno.test("update: a started update follows the packages that wait for one", () => {
  const started = update(update(loaded(), { type: "confirmed" }).state, { type: "sent" });
  assertEquals(started.effects, [{ type: "follow", job: { kind: "update" }, pending: [{ name: "a", version: "1", update: "2", optional: false }] }]);
});
