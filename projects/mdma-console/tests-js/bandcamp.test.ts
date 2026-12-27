/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Settings > Bandcamp on utsikt: the page's loop, run against an in-memory DOM, a stubbed fetch, timers
// that run when the test says so and a schedule that draws when the test says so.
import { FakeDocument, type FakeElement } from "./ui/dom.ts";
import { type Answer, assertEquals, clock, fakeNode, markup, settle } from "./fakeNode.ts";
import { type Action, bandcampPage, init, type State, update } from "../static/js/bandcamp.ts";
import { handFrames } from "./handFrames.ts";

const ok = (body: unknown): Answer => ({ status: 200, body });
const SIGNED_IN = {
  connected: true,
  authenticated: true,
  cookies_valid: true,
  paused: false,
  downloads_active: 2,
  downloads_queued: 1,
  downloads_completed: 5,
  downloads_failed: 0,
  configured_username: "johlrogge",
};
const PAUSED = { ...SIGNED_IN, paused: true };
const STATUS = "GET /bandcamp/status";
const POLL_MS = 5000;

function page() {
  const doc = new FakeDocument();
  const root = doc.createElement("div");
  const body = doc.createElement("div");
  root.insertBefore(body, null);
  const draws: (() => void)[] = [];
  const said: string[] = [];
  const reported: unknown[] = [];
  const time = clock();
  const leave = bandcampPage(body, {
    doc,
    frames: handFrames(doc, (draw) => draws.push(draw)),
    say: (text) => said.push(text),
    report: (error) => reported.push(error),
    env: time.env,
  });
  const draw = () => draws.splice(0).forEach((d) => d());
  const button = (text: string): FakeElement => body.all("button").find((b) => b.text === text)!;
  const input = (id: string): FakeElement => body.all("input").find((i) => i.getAttribute("id") === id)!;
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
    time,
    leave,
    button,
    press: (text: string) => button(text).fire("click"),
    /** What a user does: press Enter in the form, or Save. */
    submit: () => doc.dispatch(body.all("form")[0]!, "submit"),
    username: () => input("bc-username"),
    cookies: () => input("bc-cookies"),
    /** What a user does: choose a file in the cookie field. */
    choose: (file: File) => {
      Object.defineProperty(input("bc-cookies"), "files", { value: [file], configurable: true });
      input("bc-cookies").fire("change");
    },
    status: () => body.all("div").find((d) => d.getAttribute("role") === "status")!.text,
    counts: () => body.all("div").find((d) => d.getAttribute("class") === "sub")!.text,
    labels: () => body.all("button").map((b) => b.text),
    held: () => body.all("button").map((b) => b.getAttribute("disabled") !== null),
    /** What the loop caught being thrown, as text. A page that works reports nothing. */
    reports: () => reported.map(String),
  };
}

const looks = (node: ReturnType<typeof fakeNode>) => node.sent.filter((s) => s.path === "/bandcamp/status").length;

/* ------------------------------------------------------------ status */

Deno.test("bandcamp: loading, then signed in, with the counts and the configured username", async () => {
  const node = fakeNode({ [STATUS]: ok(SIGNED_IN) }, [STATUS]);
  try {
    const p = page();
    p.draw();
    assertEquals(p.status(), "Loading…");
    assertEquals(p.counts(), "");
    assertEquals(p.labels(), ["Pause downloads", "Sync collection", "Save"]);
    assertEquals(p.held(), [true, true, false]);
    assertEquals(
      markup(p.body),
      "div(div.section(div.section-head(h2) div[status] div.sub div.btn-row(button.btn button.btn.primary) " +
        "div.section-head(h2) form.settings-form(div.field(label input small.sub) div.field(label input) " +
        "div.btn-row(button.btn))))",
    );
    assertEquals(p.body.all("h2").map((e) => e.text), ["Status", "Configuration"]);
    node.release(STATUS);
    await p.after();
    assertEquals(p.status(), "Signed in");
    assertEquals(p.counts(), "2 active · 1 queued · 5 completed · 0 failed");
    assertEquals(p.held(), [false, false, false]);
    assertEquals(p.button("Pause downloads").getAttribute("data-paused"), "false");
    assertEquals(p.username().value, "johlrogge");
    assertEquals(node.sent.map((s) => s.method + " " + s.path), [STATUS]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bandcamp: the fields keep their names, types and checks", async () => {
  const node = fakeNode({ [STATUS]: ok(SIGNED_IN) });
  try {
    const p = page();
    await p.after();
    const sorted = (o: object) => Object.fromEntries(Object.entries(o).sort());
    const attrs = (e: FakeElement) => sorted(Object.fromEntries(e.attributes));
    assertEquals(attrs(p.cookies()), sorted({
      id: "bc-cookies",
      type: "file",
      name: "cookies",
      accept: ".json,.txt,application/json,text/plain",
      "aria-describedby": "bc-cookies-hint",
    }));
    assertEquals(attrs(p.username()), sorted({
      id: "bc-username",
      type: "text",
      name: "username",
      autocomplete: "username",
      spellcheck: "false",
      required: "required", // utsikt v0.10.0 writes the word; HTML reads any value as on
      pattern: "[A-Za-z0-9_\\-]+",
      title: "Letters, digits, _ and - only",
    }));
    assertEquals(p.body.all("label").map((l) => [l.getAttribute("for"), l.text]), [
      ["bc-cookies", "Cookie file"],
      ["bc-username", "Username"],
    ]);
    assertEquals(p.body.all("small")[0]!.getAttribute("id"), "bc-cookies-hint");
    assertEquals(p.button("Save").getAttribute("type"), "submit");
  } finally {
    node.restore();
  }
});

Deno.test("bandcamp: an expired cookie file is said under the status", async () => {
  const node = fakeNode({ [STATUS]: ok({ connected: true, authenticated: false, cookies_valid: false }) });
  try {
    const p = page();
    await p.after();
    assertEquals(p.status(), "Not signed in");
    assertEquals(p.counts(), "0 active · 0 queued · 0 completed · 0 failed · Cookie file expired or invalid");
    assertEquals(p.held(), [false, false, false]);
  } finally {
    node.restore();
  }
});

Deno.test("bandcamp: a Bandcamp that is not running holds pause and sync, not the form", async () => {
  const node = fakeNode({ [STATUS]: { status: 503, body: { error: "bandcamp is down" } } });
  try {
    const p = page();
    await p.after();
    assertEquals(p.status(), "Bandcamp is not running");
    assertEquals(p.counts(), "");
    assertEquals(p.held(), [true, true, false]);
    p.press("Pause downloads");
    p.press("Sync collection");
    assertEquals(node.posts(), []);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bandcamp: an offline node says so, and the poll keeps looking", async () => {
  const node = fakeNode({ [STATUS]: "offline" });
  try {
    const p = page();
    await p.after();
    assertEquals(p.status(), "The node did not answer. Try again in a moment.");
    assertEquals(p.held(), [true, true, false]);
    node.answers[STATUS] = ok(SIGNED_IN);
    await p.time.pass(POLL_MS);
    p.draw();
    assertEquals(p.status(), "Signed in");
    assertEquals(looks(node), 2);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ pause, resume, sync */

Deno.test("bandcamp: pause, then resume, each looking at the status again", async () => {
  const node = fakeNode({ [STATUS]: ok(SIGNED_IN), "POST /bandcamp/pause": ok({}), "POST /bandcamp/resume": ok({}) });
  try {
    const p = page();
    await p.after();
    node.answers[STATUS] = ok(PAUSED);
    p.press("Pause downloads");
    await p.after();
    assertEquals(node.posts().map((s) => [s.path, s.body]), [["/bandcamp/pause", {}]]);
    assertEquals(looks(node), 2);
    assertEquals(p.labels(), ["Resume downloads", "Sync collection", "Save"]);
    assertEquals(p.button("Resume downloads").getAttribute("data-paused"), "true");
    node.answers[STATUS] = ok(SIGNED_IN);
    p.press("Resume downloads");
    await p.after();
    assertEquals(node.posts().map((s) => s.path), ["/bandcamp/pause", "/bandcamp/resume"]);
    assertEquals(p.labels(), ["Pause downloads", "Sync collection", "Save"]);
    assertEquals(p.said, []);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bandcamp: sync holds every button and sends once, then says how many and looks again", async () => {
  const SYNC = "POST /bandcamp/sync";
  const node = fakeNode({ [STATUS]: ok(SIGNED_IN), [SYNC]: ok({ success: true, total_items: 10, new_items: 3 }) }, [SYNC]);
  try {
    const p = page();
    await p.after();
    p.press("Sync collection");
    p.draw();
    assertEquals(p.held(), [true, true, true]);
    assertEquals(p.body.all("div")[0]!.getAttribute("aria-busy"), "true");
    p.press("Sync collection");
    p.press("Pause downloads");
    p.submit();
    assertEquals(node.posts().map((s) => s.path), ["/bandcamp/sync"]);
    // A poll that comes while it runs changes the status, not the hold.
    await p.time.pass(POLL_MS);
    p.draw();
    assertEquals(p.held(), [true, true, true]);
    node.release(SYNC);
    await p.after();
    assertEquals(p.said, ["Sync started: 3 new of 10 items"]);
    assertEquals(p.held(), [false, false, false]);
    assertEquals(p.body.all("div")[0]!.getAttribute("aria-busy"), "false");
    assertEquals(looks(node), 3);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bandcamp: a refused action says why and lets go of the buttons", async () => {
  const node = fakeNode({ [STATUS]: ok(SIGNED_IN), "POST /bandcamp/pause": "offline" });
  try {
    const p = page();
    await p.after();
    p.press("Pause downloads");
    await p.after();
    assertEquals(p.said, ["Couldn't pause downloads: The node did not answer. Try again in a moment."]);
    assertEquals(p.held(), [false, false, false]);
    assertEquals(looks(node), 2);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ the form */

Deno.test("bandcamp: a poll redraw keeps the typed text, the focus and the field, with no value write", async () => {
  const node = fakeNode({ [STATUS]: ok(SIGNED_IN) });
  try {
    const p = page();
    await p.after();
    const field = p.username();
    field.type("jo");
    p.draw();
    const writes = field.valueWrites;
    // The status changes, its configured username too, and Bandcamp goes down: the field stays as typed.
    for (const answer of [ok({ ...SIGNED_IN, configured_username: "someone" }), "offline" as const]) {
      node.answers[STATUS] = answer;
      await p.time.pass(POLL_MS);
      p.draw();
      assertEquals(p.username() === field, true);
      assertEquals(p.doc.activeElement === field, true);
      assertEquals(field.value, "jo");
      assertEquals(field.valueWrites, writes);
    }
    assertEquals(p.status(), "The node did not answer. Try again in a moment.");
    assertEquals(looks(node), 3);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bandcamp: saving sends the file and the trimmed username, then clears the file field", async () => {
  const SAVE = "POST /bandcamp/configure";
  const node = fakeNode({ [STATUS]: ok(SIGNED_IN), [SAVE]: ok({}) }, [SAVE]);
  try {
    const p = page();
    await p.after();
    p.username().type(" joakim ");
    p.choose(new File(["{}"], "cookies.json", { type: "application/json" }));
    const chosen = p.cookies();
    p.draw();
    const event = p.submit();
    assertEquals(event.defaultPrevented, true);
    p.draw();
    assertEquals(p.held(), [true, true, true]);
    p.submit();
    assertEquals(node.posts().map((s) => [s.path, s.body]), [[
      "/bandcamp/configure",
      { cookies: "file cookies.json", username: "joakim" },
    ]]);
    node.release(SAVE);
    await p.after();
    assertEquals(p.said, ["Configuration saved"]);
    assertEquals(p.cookies() === chosen, false);
    assertEquals(p.username().value, " joakim ");
    assertEquals(p.held(), [false, false, false]);
    assertEquals(looks(node), 2);
    // The file went with the save: the next one sends the username alone, which keeps the saved cookies.
    p.submit();
    node.release(SAVE);
    await p.after();
    assertEquals(node.posts()[1]!.body, { username: "joakim" });
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bandcamp: a refused save says why and keeps the file and the text", async () => {
  const SAVE = "POST /bandcamp/configure";
  const node = fakeNode({
    [STATUS]: ok(SIGNED_IN),
    [SAVE]: { status: 400, body: { error: "The cookie file has no Bandcamp cookies" } },
  });
  try {
    const p = page();
    await p.after();
    p.username().type("joakim");
    p.choose(new File(["x"], "cookies.txt", { type: "text/plain" }));
    const chosen = p.cookies();
    p.draw();
    p.submit();
    await p.after();
    assertEquals(p.said, ["Couldn't save the configuration: The cookie file has no Bandcamp cookies"]);
    assertEquals(p.cookies() === chosen, true);
    assertEquals(p.username().value, "joakim");
    assertEquals(p.held(), [false, false, false]);
    p.submit();
    await p.after();
    assertEquals(node.posts()[1]!.body, { cookies: "file cookies.txt", username: "joakim" });
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bandcamp: an untyped username follows a changed configured name", async () => {
  const node = fakeNode({ [STATUS]: ok(SIGNED_IN) });
  try {
    const p = page();
    await p.after();
    assertEquals(p.username().value, "johlrogge");
    node.answers[STATUS] = ok({ ...SIGNED_IN, configured_username: "someone" });
    await p.time.pass(POLL_MS);
    p.draw();
    assertEquals(p.username().value, "someone");
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bandcamp: the configured name stays through an outage, with no value write", async () => {
  const node = fakeNode({ [STATUS]: ok(SIGNED_IN) });
  try {
    const p = page();
    await p.after();
    const field = p.username();
    const writes = field.valueWrites;
    const outages: [Answer, string][] = [
      ["offline", "The node did not answer. Try again in a moment."],
      [{ status: 503, body: { error: "bandcamp is down" } }, "Bandcamp is not running"],
      [ok({ connected: false, configured_username: "" }), "Bandcamp is not running"],
      [ok({ ...SIGNED_IN, configured_username: "" }), "Signed in"],
    ];
    for (const [answer, status] of outages) {
      node.answers[STATUS] = answer;
      await p.time.pass(POLL_MS);
      p.draw();
      assertEquals(p.status(), status);
      assertEquals(p.username() === field, true);
      assertEquals(field.value, "johlrogge");
      assertEquals(field.valueWrites, writes);
    }
    node.answers[STATUS] = ok(SIGNED_IN);
    await p.time.pass(POLL_MS);
    p.draw();
    assertEquals(field.valueWrites, writes);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bandcamp: a save with only a new cookie file works while Bandcamp is down", async () => {
  const SAVE = "POST /bandcamp/configure";
  const node = fakeNode({ [STATUS]: ok(SIGNED_IN), [SAVE]: ok({}) });
  try {
    const p = page();
    await p.after();
    node.answers[STATUS] = { status: 503, body: { error: "bandcamp is down" } };
    await p.time.pass(POLL_MS);
    p.draw();
    assertEquals(p.status(), "Bandcamp is not running");
    assertEquals(p.username().value, "johlrogge"); // what `required` checks before the browser submits
    p.choose(new File(["{}"], "cookies.json", { type: "application/json" }));
    p.submit();
    await p.after();
    assertEquals(node.posts().map((s) => [s.path, s.body]), [[
      "/bandcamp/configure",
      { cookies: "file cookies.json", username: "johlrogge" },
    ]]);
    assertEquals(p.said, ["Configuration saved"]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ leaving */

Deno.test("bandcamp: leaving stops the poll, and a later answer changes nothing", async () => {
  const SYNC = "POST /bandcamp/sync";
  const node = fakeNode({ [STATUS]: ok(SIGNED_IN), [SYNC]: ok({ total_items: 1, new_items: 1 }) }, [SYNC]);
  try {
    const p = page();
    await p.after();
    assertEquals(p.time.waiting(), 1);
    p.press("Sync collection");
    p.leave();
    assertEquals(p.time.waiting(), 0);
    node.release(SYNC);
    await p.after();
    await p.time.pass(POLL_MS * 3);
    assertEquals(looks(node), 1);
    assertEquals(p.said, []);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ update, pure */

const signedIn = (): State => update(init().state, { type: "read", status: SIGNED_IN }).state;

Deno.test("update: init starts the poll", () => {
  assertEquals(init().effects, [{ type: "watch" }]);
});

Deno.test("update: one action at a time; an answer with none running does nothing", () => {
  const presses: Action[] = [{ type: "pausePressed" }, { type: "syncPressed" }, { type: "savePressed" }];
  for (const first of presses) {
    const running = update(signedIn(), first).state;
    for (const next of presses) assertEquals(update(running, next), { state: running, effects: [] });
  }
  for (const answer of [{ type: "sent", answer: {} }, { type: "refused", error: { status: 0 } }] as Action[]) {
    assertEquals(update(signedIn(), answer), { state: signedIn(), effects: [] });
  }
});

Deno.test("update: the typed username wins over the configured one, and is what a save sends", () => {
  const typed = update(signedIn(), { type: "typed", text: "  other " }).state;
  assertEquals(update(typed, { type: "savePressed" }).effects, [{ type: "configure", username: "other", cookies: null }]);
  assertEquals(update(signedIn(), { type: "savePressed" }).effects, [
    { type: "configure", username: "johlrogge", cookies: null },
  ]);
});

Deno.test("update: only a connected read with a name changes the known name", () => {
  const known = (s: State) => update(s, { type: "savePressed" }).effects;
  const reads: Action[] = [
    { type: "read", status: { connected: false, configured_username: "" } },
    { type: "read", status: { ...SIGNED_IN, configured_username: "" } },
    { type: "readFailed", error: { status: 503 } },
  ];
  for (const action of reads) {
    assertEquals(known(update(signedIn(), action).state), known(signedIn()));
  }
  const renamed = update(signedIn(), { type: "read", status: { ...SIGNED_IN, configured_username: "other" } }).state;
  assertEquals(known(renamed), [{ type: "configure", username: "other", cookies: null }]);
});
