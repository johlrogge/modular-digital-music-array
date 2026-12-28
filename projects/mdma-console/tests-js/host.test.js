// The host a console extension gets: how a refused request becomes a HostRequestError, what host.request
// sends, the wording of host.failure, and what the host is made of. Fetch and the console's functions
// are injected, so nothing here needs a page; `h` is given an in-memory document.
import { HostRequestError, createHost, createRequest, h, hostFailure, requestErrorFrom } from "../static/js/host.js";
import { fakeHost, refusal } from "./fixtures/fakeHost.js";
import { Browser, FakeNodeClass } from "./fakeBrowser.ts";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

/** The fields of an error a plugin reads. */
const fields = (e) => ({ status: e.status, kind: e.kind, detail: e.detail, retryAfter: e.retryAfter, message: e.message });

/** A fetch that answers `status` with `body` (a string is sent as it is) and records what it was asked. */
function answering(status, body, headers = {}) {
  const asked = [];
  const fetch = async (path, init) => {
    asked.push({ path, init });
    return { ok: status >= 200 && status < 300, status, text: async () => (typeof body === "string" ? body : JSON.stringify(body)), headers: { get: (n) => headers[n] ?? null } };
  };
  return { fetch, asked };
}

Deno.test("HostRequestError: a source refusal carries kind, detail and retry_after_secs", () => {
  const body = { error: "cannot eject sda1 now: an import is still running", kind: "busy", detail: { kind: "busy", device: "sda1" }, retry_after_secs: 7 };
  const e = requestErrorFrom(409, body, "7");
  same(fields(e), { status: 409, kind: "busy", detail: { kind: "busy", device: "sda1" }, retryAfter: 7, message: body.error });
  if (!(e instanceof Error) || e.name !== "HostRequestError") throw new Error("not a HostRequestError");
});

Deno.test("HostRequestError: a console edge refusal has its reason in detail and no retry", () => {
  const e = requestErrorFrom(403, { error: "no installed extension requires the capability import", kind: "forbidden", detail: { reason: "not_allowed", request: "import", capability: "import" } });
  same(fields(e), { status: 403, kind: "forbidden", detail: { reason: "not_allowed", request: "import", capability: "import" }, retryAfter: null, message: "no installed extension requires the capability import" });
});

Deno.test("HostRequestError: no source reads the Retry-After header when the body has no seconds", () => {
  const e = requestErrorFrom(503, { error: "no source can do that now", kind: "unavailable", detail: { reason: "no_source" } }, "5");
  same([e.kind, e.retryAfter], ["unavailable", 5]);
});

Deno.test("HostRequestError: a body that is not the contract is kind unknown with an empty detail", () => {
  same(fields(requestErrorFrom(502, "Bad Gateway")), { status: 502, kind: "unknown", detail: {}, retryAfter: null, message: "HTTP 502" });
  same(fields(requestErrorFrom(500, { kind: 7, detail: [1], error: "" })), { status: 500, kind: "unknown", detail: {}, retryAfter: null, message: "HTTP 500" });
});

Deno.test("host.request: a network failure is status 0, kind unreachable", async () => {
  const request = createRequest(async () => {
    throw new TypeError("Failed to fetch");
  });
  const e = await request({ type: "x" }).catch((x) => x);
  same(fields(e), { status: 0, kind: "unreachable", detail: {}, retryAfter: null, message: "The node did not answer." });
});

Deno.test("host.request: POSTs JSON {request, wait_ms} to /api/source-request and resolves with the success JSON", async () => {
  const { fetch, asked } = answering(200, { type: "devices", devices: [] });
  const out = await createRequest(fetch)({ type: "devices", request: "list" }, { waitMs: 5000 });
  same(out, { type: "devices", devices: [] });
  same(asked.length, 1);
  same(asked[0].path, "/api/source-request");
  same(asked[0].init.method, "POST");
  same(asked[0].init.headers, { "Content-Type": "application/json" });
  same(JSON.parse(asked[0].init.body), { request: { type: "devices", request: "list" }, wait_ms: 5000 });
});

Deno.test("host.request: without waitMs the body has no wait_ms", async () => {
  const { fetch, asked } = answering(200, {});
  await createRequest(fetch)({ type: "x" });
  same(JSON.parse(asked[0].init.body), { request: { type: "x" } });
});

Deno.test("host.request: a refusal rejects with the error of its body and header, never resolves", async () => {
  const { fetch } = answering(409, { error: "busy now", kind: "busy", detail: { what: "an import" } }, { "Retry-After": "3" });
  const e = await createRequest(fetch)({ type: "x" }).catch((x) => x);
  same(fields(e), { status: 409, kind: "busy", detail: { what: "an import" }, retryAfter: 3, message: "busy now" });
});

Deno.test("host.request: an answer that is not JSON is a refusal when it failed and an error when it succeeded", async () => {
  const failed = await createRequest(answering(502, "Bad Gateway").fetch)({}).catch((x) => x);
  same([failed.status, failed.kind, failed.message], [502, "unknown", "Bad Gateway"]);
  const odd = await createRequest(answering(200, "<html>").fetch)({}).catch((x) => x);
  same([odd.status, odd.kind], [200, "unknown"]);
});

Deno.test("host.failure: says what the node said for a HostRequestError, errors.js wording for the rest", () => {
  same(hostFailure("eject NO NAME", refusal("busy", { message: "cannot eject sda1 now: an import is still running" })), "Couldn't eject NO NAME: cannot eject sda1 now: an import is still running");
  same(hostFailure("eject NO NAME", refusal("unreachable")), "Couldn't eject NO NAME: The node did not answer.");
  same(hostFailure("save", { status: 404 }), "Couldn't save: That is no longer there.");
});

/** The console's functions as plain recorders. */
function core() {
  const log = [];
  let dialog = null;
  return {
    log,
    dialog: () => dialog,
    h: () => "h",
    fill: () => "fill",
    icon: () => "icon",
    toast: (t) => log.push(["toast", t]),
    confirmDlg: (title, text, ok, fn, opts) => (dialog = { title, text, ok, fn, opts }),
    lifetime: () => ({ gone: false, onEnd: () => {}, end: () => log.push("lifetime ended") }),
    createPoller: () => ({ start: () => {}, poke: () => {}, stop: () => log.push("poller stopped") }),
    followJob: () => ({ stop: () => log.push("job stopped"), running: () => true }),
    formatBytes: (n) => n + " B",
    formatDuration: (s) => s + " s",
    navigate: (hash) => log.push(["navigate", hash]),
    refreshNav: () => {},
  };
}

/** An extension's own lifetime, as the loader makes it. */
function ownLife() {
  const fns = [];
  return { onEnd: (fn) => fns.push(fn), end: () => fns.splice(0).forEach((fn) => fn()) };
}

Deno.test("createHost: a frozen v1 host with the documented members", () => {
  const host = createHost({ pkg: "mdma-usb", core: core(), fetch: async () => {}, life: ownLife() });
  same(Object.isFrozen(host), true);
  same([host.api, host.pkg], [1, "mdma-usb"]);
  same(Object.keys(host).sort(), ["api", "confirm", "createPoller", "failure", "fill", "followJob", "formatBytes", "formatDuration", "h", "icon", "lifetime", "navigate", "pkg", "refreshNav", "request", "toast"]);
});

Deno.test("createHost: confirm resolves true on OK and false when the dialog closes otherwise", async () => {
  const c = core();
  const host = createHost({ pkg: "mdma-usb", core: c, fetch: async () => {}, life: ownLife() });
  const yes = host.confirm({ title: "Eject?", body: "NO NAME", confirmLabel: "Eject", destructive: true });
  same([c.dialog().title, c.dialog().text, c.dialog().ok, c.dialog().opts.destructive], ["Eject?", "NO NAME", "Eject", true]);
  c.dialog().fn();
  same(await yes, true);
  const no = host.confirm({ title: "Eject?", body: "NO NAME", confirmLabel: "Eject" });
  same(c.dialog().opts.destructive, false);
  c.dialog().opts.onCancel();
  same(await no, false);
});

Deno.test("createHost: pollers, jobs and lifetimes it made stop when the extension's life ends", () => {
  const c = core();
  const life = ownLife();
  const host = createHost({ pkg: "mdma-usb", core: c, fetch: async () => {}, life });
  host.createPoller({});
  host.followJob({});
  host.lifetime();
  same(c.log, []);
  life.end();
  same(c.log.sort(), ["job stopped", "lifetime ended", "poller stopped"]);
});

Deno.test("createHost: refreshNav asks the console to poll this extension's nav entries, and is a no-op after the life ended", () => {
  const c = core();
  const asked = [];
  c.refreshNav = (pkg) => asked.push(pkg);
  const life = ownLife();
  const host = createHost({ pkg: "mdma-usb", core: c, fetch: async () => {}, life });
  host.refreshNav();
  host.refreshNav();
  same(asked, ["mdma-usb", "mdma-usb"]);
  life.end();
  host.refreshNav();
  same(asked.length, 2);
});

Deno.test("createHost: toast takes text, navigate and the formatters pass through", () => {
  const c = core();
  const host = createHost({ pkg: "mdma-usb", core: c, fetch: async () => {}, life: ownLife() });
  host.toast(5);
  host.navigate("#/ext/mdma-usb/drives");
  same(c.log, [["toast", "5"], ["navigate", "#/ext/mdma-usb/drives"]]);
  same([host.formatBytes(3), host.formatDuration(4)], ["3 B", "4 s"]);
});

Deno.test("HostRequestError: kind is one of the eleven refusal kinds, else unknown", () => {
  for (const kind of ["invalid", "not_found", "conflict", "busy", "unavailable", "forbidden", "too_large", "no_space", "unauthenticated", "rate_limited", "failed"]) {
    same(requestErrorFrom(400, { error: "x", kind }).kind, kind);
  }
  same(requestErrorFrom(418, { error: "x", kind: "teapot" }).kind, "unknown");
  same(requestErrorFrom(418, { error: "x", kind: "unreachable" }).kind, "unknown"); // only the console's own status 0 says that
  same(requestErrorFrom(418, { error: "x", kind: "unknown" }).kind, "unknown");
});

Deno.test("HostRequestError: seconds in the body beat the header; a negative number is no seconds", () => {
  same(requestErrorFrom(429, { error: "x", kind: "rate_limited", retry_after_secs: 9 }, "3").retryAfter, 9);
  same(requestErrorFrom(429, { error: "x", kind: "rate_limited", retry_after_secs: -4 }, "3").retryAfter, 3);
  same(requestErrorFrom(429, { error: "x", kind: "rate_limited", retry_after_secs: -4 }).retryAfter, null);
  same(requestErrorFrom(429, { error: "x", kind: "rate_limited", retry_after_secs: 0 }).retryAfter, 0);
  same(requestErrorFrom(429, { error: "x", kind: "rate_limited" }, "-1").retryAfter, null);
});

Deno.test("host.failure: a node that said no sentence gets errors.js wording, never HTTP <status>", () => {
  same(hostFailure("eject", requestErrorFrom(502, "")), "Couldn't eject: The node hit a problem.");
  same(hostFailure("eject", requestErrorFrom(504, {})), "Couldn't eject: The node can't do that right now. Try again in a moment.");
  same(hostFailure("eject", requestErrorFrom(503, {})), "Couldn't eject: The node can't do that right now. Try again in a moment.");
  same(hostFailure("eject", requestErrorFrom(404, { kind: "not_found" })), "Couldn't eject: That is no longer there.");
});

Deno.test("host.request: waitMs is sent only when it is a positive whole number", async () => {
  for (const [waitMs, sent] of [[5000, true], [0, false], [-1, false], [1.5, false], [NaN, false], ["5", false], [undefined, false]]) {
    const { fetch, asked } = answering(200, {});
    await createRequest(fetch)({ type: "x" }, { waitMs });
    same([waitMs, "wait_ms" in JSON.parse(asked[0].init.body)], [waitMs, sent]);
  }
});

/** A core whose h records what it was given. */
function recordingCore() {
  const c = core();
  c.hCalls = [];
  c.h = (tag, attrs, kids) => (c.hCalls.push({ tag, attrs, kids }), "el");
  return c;
}

Deno.test("host.h: drops an html attribute (plugin text goes in as text), keeps the rest", () => {
  const c = recordingCore();
  const host = createHost({ pkg: "mdma-usb", core: c, fetch: async () => {}, life: ownLife() });
  same(host.h("div", { html: "<img src=x onerror=1>", class: "a", text: "t" }, ["k"]), "el");
  same(c.hCalls, [{ tag: "div", attrs: { class: "a", text: "t" }, kids: ["k"] }]);
  host.h("p");
  host.h("p", null, "x");
  same(c.hCalls.slice(1).map((x) => x.attrs), [undefined, null]);
});

// host.js's `h` is the console's one element builder (#262 S5.10): host v1's plugin DOM. Pages are utsikt views.
/** Runs `fn` with the page's `Node` the fake's, as a page has it, and puts the global back. */
function withNode(fn) {
  const saved = Object.getOwnPropertyDescriptor(globalThis, "Node");
  globalThis.Node = FakeNodeClass;
  try {
    fn();
  } finally {
    if (saved) Object.defineProperty(globalThis, "Node", saved);
    else delete globalThis.Node;
  }
}

Deno.test("h: an element with its text, handlers and attributes, the kids in order, null and false skipped", () => withNode(() => {
  const doc = new Browser();
  const pressed = [];
  const e = h("button", { class: "btn", text: "Go", title: null, hidden: false, "data-n": 0, onclick: () => pressed.push("go") }, null, doc);
  same([e.tag, e.getAttribute("class"), e.textContent, e.getAttribute("title"), e.getAttribute("hidden"), e.getAttribute("data-n")], ["button", "btn", "Go", null, null, "0"]);
  e.click();
  same(pressed, ["go"]);
  const box = h("div", {}, [h("i", { text: "k" }, null, doc), null, false, undefined, 0, "", "t"], doc);
  same(box.children.map((c) => c.tag ?? c.data), ["i", "0", "", "t"]);
  same(h("p", null, null, doc).children.length, 0);
}));

Deno.test("h: a kid that is no node, an object too, is drawn as its text", () => withNode(() => {
  const box = h("div", {}, [{ toString: () => "told" }, true], new Browser());
  same(box.children.map((c) => c.data), ["told", "true"]);
}));

Deno.test("h: an html attribute is an attribute, never markup", () => withNode(() => {
  const e = h("div", { html: "<b>x</b>" }, null, new Browser());
  same([e.children.length, e.getAttribute("html")], [0, "<b>x</b>"]);
}));

/** Counts of the stops the core's items got. */
function countingCore() {
  const c = core();
  c.stops = { poller: 0, job: 0, life: 0 };
  c.createPoller = () => ({ start: () => {}, poke: () => {}, stop: () => c.stops.poller++ });
  c.jobs = [];
  c.followJob = (opts) => {
    const job = { opts, stop: () => c.stops.job++, running: () => true };
    c.jobs.push(job);
    return job;
  };
  c.lifetime = () => ({ gone: false, onEnd: () => {}, end: () => c.stops.life++ });
  return c;
}

Deno.test("host lifetimes: what was stopped, ended or finished is not kept, so visits do not pile up", () => {
  const c = countingCore();
  const life = ownLife();
  const host = createHost({ pkg: "mdma-usb", core: c, fetch: async () => {}, life });
  for (let i = 0; i < 50; i++) {
    host.createPoller({}).stop();
    host.lifetime().end();
    const job = host.followJob({ onDone: () => {} });
    c.jobs[i].opts.onDone(); // the job finished by itself
  }
  const live = host.createPoller({});
  host.lifetime();
  host.followJob({});
  life.end();
  // 50 stopped by the plugin once each, and the one left over stopped by the end of the extension
  same(c.stops, { poller: 51, job: 1, life: 51 });
  void live;
});

Deno.test("host lifetimes: a job that stopped or was lost is not stopped again at the end", () => {
  const c = countingCore();
  const life = ownLife();
  const host = createHost({ pkg: "mdma-usb", core: c, fetch: async () => {}, life });
  host.followJob({});
  host.followJob({});
  host.followJob({});
  c.jobs[0].opts.onFailed();
  c.jobs[1].opts.onLost("missing");
  life.end();
  same(c.stops.job, 1);
});

Deno.test("host lifetimes: the plugin's own callbacks still run when a job ends", () => {
  const c = countingCore();
  const host = createHost({ pkg: "mdma-usb", core: c, fetch: async () => {}, life: ownLife() });
  const told = [];
  host.followJob({ onDone: (a) => told.push(["done", a]), onFailed: (a) => told.push(["failed", a]), onLost: (w) => told.push(["lost", w]), onStop: () => told.push("stop") });
  const o = c.jobs[0].opts;
  o.onDone(1);
  o.onFailed(2);
  o.onLost("x");
  o.onStop();
  same(told, [["done", 1], ["failed", 2], ["lost", "x"], "stop"]);
});

Deno.test("createHost: a host made after the extension's life ended stops what it makes at once", () => {
  const c = countingCore();
  const life = { gone: true, onEnd: (fn) => fn() };
  const host = createHost({ pkg: "mdma-usb", core: c, fetch: async () => {}, life });
  host.createPoller({});
  same(c.stops.poller, 1);
});

Deno.test("fakeHost has every member createHost has (plus its recorders)", () => {
  const real = Object.keys(createHost({ pkg: "mdma-x", core: core(), fetch: async () => {}, life: ownLife() })).sort();
  const fake = Object.keys(fakeHost()).filter((k) => !["calls", "toasts", "confirmed", "navigated", "refreshed"].includes(k)).sort();
  same(fake, real);
});

Deno.test("fakeHost: a clock and timers can be given, so its pollers and jobs run on the test's time", async () => {
  const timers = [];
  const env = { setTimer: (fn, ms) => (timers.push({ fn, ms }), timers.length), clearTimer: () => {}, hidden: () => false, onVisibility: () => () => {} };
  const host = fakeHost({ env, now: () => 7 });
  const seen = [];
  const poller = host.createPoller({ fetch: async () => 1, onResult: (v) => seen.push(v), intervalMs: 1500 });
  poller.start();
  same(timers.map((t) => t.ms), [1500]);
  timers[0].fn();
  for (let i = 0; i < 10; i++) await Promise.resolve();
  same(seen, [1]);
  poller.stop();
});

Deno.test("fakeHost: records requests, answers from the script and rejects with any kind", async () => {
  const host = fakeHost({ script: [{ ok: 1 }, refusal("busy", { retryAfter: 4, detail: { what: "an import" } })] });
  same(await host.request({ type: "a" }, { waitMs: 10 }), { ok: 1 });
  const e = await host.request({ type: "b" }).catch((x) => x);
  same(fields(e), { status: 409, kind: "busy", detail: { what: "an import" }, retryAfter: 4, message: "refused: busy" });
  same(host.calls, [{ request: { type: "a" }, opts: { waitMs: 10 } }, { request: { type: "b" }, opts: {} }]);
  const extra = await host.request({ type: "c" }).catch((x) => x);
  same(extra instanceof Error && !(extra instanceof HostRequestError), true);
});

Deno.test("fakeHost: a script function answers by request, confirms and toasts are recorded", async () => {
  const host = fakeHost({ script: (r) => (r.type === "x" ? "yes" : refusal("not_found")), confirms: [false] });
  same(await host.request({ type: "x" }), "yes");
  same((await host.request({ type: "y" }).catch((e) => e)).status, 404);
  same([await host.confirm({ title: "t" }), await host.confirm({ title: "u" })], [false, true]);
  host.toast("hi");
  same(host.toasts, ["hi"]);
});
