/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Settings > Add music on utsikt: the page's loop, run against an in-memory DOM, a stubbed fetch, timers
// that run when the test says so and a schedule that draws when the test says so.
import { FakeDocument, type FakeElement } from "./ui/dom.ts";
import { type Answer, assertEquals, clock, fakeNode, markup, settle } from "./fakeNode.ts";
import { type Action, addMusicPage, init, type State, update } from "../static/js/addmusic.ts";
import { handFrames } from "./handFrames.ts";

const ok = (body: unknown): Answer => ({ status: 200, body });
const INBOX = "GET /api/inbox";
const INGEST = "POST /api/inbox/ingest";
const DELETE = "POST /api/inbox/delete";
const INGEST_ALL = "POST /ingest-all";
const POLL_MS = 2000;
const ACCEPT = [".flac", ".mp3", ".zip"];

const inbox = (files: unknown[] = [], done: unknown[] = [], max_bytes = 1000) => ok({ files, done, accept: ACCEPT, max_bytes });
const idle = (path: string) => ({ path, state: "idle" });
const TWO = inbox([idle("a.flac"), idle("b.flac")]);

/** One confirm the page asked for. */
interface Asked {
  title: string;
  text: string;
  ok: string;
  yes: () => unknown;
}

/** The page; `say` throws when `sayThrows`, as a broken toast would. */
function page({ sayThrows = false } = {}) {
  const doc = new FakeDocument();
  const root = doc.createElement("div");
  const body = doc.createElement("div");
  root.insertBefore(body, null);
  const draws: (() => void)[] = [];
  const said: string[] = [];
  const reported: unknown[] = [];
  const asked: Asked[] = [];
  const time = clock();
  const leave = addMusicPage(body, {
    doc,
    frames: handFrames(doc, (draw) => draws.push(draw)),
    say: (text) => {
      if (sayThrows) throw new Error("toast broke");
      said.push(text);
    },
    report: (error) => reported.push(error),
    confirm: (title, text, ok, yes) => asked.push({ title, text, ok, yes }),
    env: time.env,
  });
  const draw = () => draws.splice(0).forEach((d) => d());
  const button = (label: string): FakeElement | undefined =>
    body.all("button").find((b) => b.text === label || b.getAttribute("aria-label") === label);
  const lists = () => body.all("div").filter((d) => d.getAttribute("role") === "list");
  const list = (label: string) => lists().find((l) => l.getAttribute("aria-label") === label);
  const input = () => body.all("input")[0]!;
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
    input,
    press: (label: string) => button(label)!.fire("click"),
    /** What a user does: choose files in the upload field. */
    choose: (...files: File[]) => {
      Object.defineProperty(input(), "files", { value: files, configurable: true });
      input().fire("change");
    },
    /** Each row of a list as its title and its note. */
    rows: (label: string) =>
      (list(label)?.children ?? []).map((r) => {
        const title = (r as FakeElement).all("span").find((s) => s.getAttribute("class") === "ttl")!;
        const note = title.all("small")[0]?.text ?? "";
        return [title.text.slice(0, title.text.length - note.length), note];
      }),
    /** The labels of a row's buttons, with whether each is held. */
    actions: (label: string) =>
      (list(label)?.children ?? []).map((r) =>
        (r as FakeElement).all("button").map((b) => b.getAttribute("aria-label") + (b.getAttribute("disabled") !== null ? " (held)" : ""))
      ),
    results: () => body.all("div").find((d) => d.getAttribute("role") === "status")!,
    heading: () => body.all("h2")[0]!.text,
    empty: () => body.all("div").filter((d) => d.getAttribute("class") === "empty").map((d) => d.text),
    held: (label: string) => button(label)!.getAttribute("disabled") !== null,
    /** What the loop caught being thrown, as text. A page that works reports nothing. */
    reports: () => reported.map(String),
  };
}

const file = (name: string, size = 10) => new File(["x".repeat(size)], name, { type: "audio/flac" });
const reads = (node: ReturnType<typeof fakeNode>) => node.sent.filter((s) => s.path === "/api/inbox").length;
const puts = (node: ReturnType<typeof fakeNode>) => node.sent.filter((s) => s.method === "PUT").map((s) => [s.path, s.body]);

/* ------------------------------------------------------------ the inbox */

Deno.test("add music: loading, then the inbox with its count, the field's accept and the markup", async () => {
  const node = fakeNode({ [INBOX]: TWO }, [INBOX]);
  try {
    const p = page();
    p.draw();
    assertEquals(p.empty(), ["Loading…"]);
    assertEquals(p.heading(), "Inbox");
    assertEquals(p.held("Ingest all"), true);
    assertEquals(p.input().getAttribute("accept"), null);
    node.release(INBOX);
    await p.after();
    assertEquals(p.heading(), "Inbox 02");
    assertEquals(p.rows("Inbox"), [["a.flac", ""], ["b.flac", ""]]);
    assertEquals(p.actions("Inbox"), [["Ingest a.flac", "Remove a.flac"], ["Ingest b.flac", "Remove b.flac"]]);
    assertEquals(p.held("Ingest all"), false);
    const field = p.input();
    assertEquals(
      [...field.attributes].sort(),
      [["accept", ".flac,.mp3,.zip"], ["id", "add-music-files"], ["multiple", "multiple"], ["name", "files"], ["type", "file"]],
    );
    assertEquals(
      markup(p.body),
      "div(div.section(label.field(input) div[status]) " +
        "div.section(div(div.section-head(h2(span.kicker))) " +
        "div(div.list[list](div[listitem](span.ico(svg.i(use)) span.ttl div.btn-row(button.btn.ghost(svg.i.sm(use)) button.btn.danger(svg.i.sm(use)))) " +
        "div[listitem](span.ico(svg.i(use)) span.ttl div.btn-row(button.btn.ghost(svg.i.sm(use)) button.btn.danger(svg.i.sm(use)))))) " +
        "div.btn-row.spaced(button.btn.primary(svg.i.sm(use)))))",
    );
    assertEquals(p.body.all("label")[0]!.getAttribute("for"), "add-music-files");
    assertEquals(p.body.all("label")[0]!.text, "Upload music files or a ZIP");
    assertEquals(p.body.all("use").map((u) => u.getAttribute("href")), [
      "#i-upload", "#i-download", "#i-trash", "#i-upload", "#i-download", "#i-trash", "#i-download",
    ]);
    assertEquals(p.time.waiting(), 0); // nothing converts: the poll rests
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("add music: an empty inbox says so and holds Ingest all", async () => {
  const node = fakeNode({ [INBOX]: inbox() });
  try {
    const p = page();
    await p.after();
    assertEquals(p.empty(), ["The inbox is emptyUploaded files wait here until they are ingested."]);
    assertEquals(p.heading(), "Inbox 00");
    assertEquals(p.held("Ingest all"), true);
    p.press("Ingest all");
    assertEquals(node.posts(), []);
  } finally {
    node.restore();
  }
});

Deno.test("add music: converting rows have no actions and the poll runs until they are done", async () => {
  const converting = inbox([
    { path: "a.flac", state: "converting" },
    { path: "b.flac", state: "queued" },
    { path: "c.flac", state: "retrying", attempt: 2, error: "busy" },
    { path: "d.flac", state: "failed", error: "bad header" },
  ]);
  const node = fakeNode({ [INBOX]: converting });
  try {
    const p = page();
    await p.after();
    assertEquals(p.rows("Inbox"), [
      ["a.flac", "Ingesting…"],
      ["b.flac", "Waiting to be ingested"],
      ["c.flac", "Retrying after attempt 2: busy"],
      ["d.flac", "Failed: bad header"],
    ]);
    assertEquals(p.actions("Inbox"), [[], [], [], ["Ingest d.flac", "Remove d.flac"]]);
    assertEquals(p.body.all("use").slice(0, 4).map((u) => u.getAttribute("href")), ["#i-upload", "#i-upload", "#i-upload", "#i-close"]);
    await p.time.pass(POLL_MS);
    assertEquals(reads(node), 2);
    node.answers[INBOX] = inbox([], [
      { path: "a.flac", hash: "h1", warnings: [] },
      { path: "b.flac", hash: "h2", warnings: ["no artist"] },
      { path: "c.flac", hash: "h3", warnings: [], already_in_library: true },
    ]);
    await p.time.pass(POLL_MS);
    p.draw();
    assertEquals(reads(node), 3);
    assertEquals(p.rows("Recently ingested"), [
      ["a.flac", "Added to the library"],
      ["b.flac", "no artist"],
      ["c.flac", "Already in the library, removed from the inbox"],
    ]);
    assertEquals(p.body.all("div").filter((d) => d.getAttribute("class") === "sub").map((d) => d.text), ["Recently ingested"]);
    await p.time.pass(POLL_MS * 3);
    assertEquals(reads(node), 3); // done: the poll rests
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("add music: a poll redraw keeps the focus on a row's button, also when rows come before it", async () => {
  const node = fakeNode({ [INBOX]: inbox([{ path: "b.flac", state: "converting" }, idle("c.flac")]) });
  try {
    const p = page();
    await p.after();
    const focused = p.button("Remove c.flac")!;
    focused.focus();
    node.answers[INBOX] = inbox([idle("a.flac"), { path: "b.flac", state: "converting" }, idle("c.flac")]);
    await p.time.pass(POLL_MS);
    p.draw();
    assertEquals(p.rows("Inbox").map(([name]) => name), ["a.flac", "b.flac", "c.flac"]);
    assertEquals(p.button("Remove c.flac") === focused, true);
    assertEquals(p.doc.activeElement === focused, true);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("add music: more rows than shown are counted", async () => {
  const files = Array.from({ length: 203 }, (_, i) => idle("f" + i + ".flac"));
  const node = fakeNode({ [INBOX]: inbox(files) });
  try {
    const p = page();
    await p.after();
    assertEquals(p.rows("Inbox").length, 200);
    assertEquals(p.heading(), "Inbox 203");
    assertEquals(p.body.all("div").filter((d) => d.getAttribute("class") === "sub").map((d) => d.text), ["and 3 more"]);
  } finally {
    node.restore();
  }
});

Deno.test("add music: a failed load says why, and Try again loads again", async () => {
  const node = fakeNode({ [INBOX]: "offline" });
  try {
    const p = page();
    await p.after();
    assertEquals(p.empty(), ["Couldn't load the inboxThe node did not answer. Try again in a moment."]);
    assertEquals(p.heading(), "Inbox");
    assertEquals(p.held("Ingest all"), true);
    assertEquals(p.time.waiting(), 0);
    node.answers[INBOX] = TWO;
    p.press("Try again");
    p.draw();
    assertEquals(p.empty(), ["Loading…"]);
    await p.after();
    assertEquals(p.rows("Inbox").length, 2);
    assertEquals(reads(node), 2);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ upload */

Deno.test("add music: an upload sends one file at a time, holds the field, then lists the results", async () => {
  const A = "PUT /api/inbox/files/a%20b.flac";
  const Z = "PUT /api/inbox/files/set.zip";
  const node = fakeNode({ [INBOX]: inbox(), [A]: ok({ path: "a b.flac" }), [Z]: ok({ path: "set", files: ["set/1.flac", "set/2.flac"] }) }, [A, Z]);
  try {
    const p = page();
    await p.after();
    const chosen = p.input();
    p.choose(file("a b.flac"), file("set.zip"));
    p.draw();
    assertEquals(p.input() === chosen, true);
    assertEquals(p.input().getAttribute("disabled"), "disabled");
    assertEquals(p.results().text, "Uploading 1 of 2: a b.flac…");
    assertEquals(puts(node), [["/api/inbox/files/a%20b.flac", "file a b.flac"]]);
    p.choose(file("other.flac")); // a choice while a batch runs sends nothing
    node.release(A);
    await p.after();
    assertEquals(puts(node).map(([path]) => path), ["/api/inbox/files/a%20b.flac", "/api/inbox/files/set.zip"]);
    assertEquals(p.rows("Upload results"), [["a b.flac", "Added to the inbox"]]);
    assertEquals(p.empty(), ["Uploading 2 of 2: set.zip…", "The inbox is emptyUploaded files wait here until they are ingested."]);
    assertEquals(reads(node), 1);
    node.release(Z);
    await p.after();
    assertEquals(p.rows("Upload results"), [["a b.flac", "Added to the inbox"], ["set.zip", "Added 2 files to the inbox"]]);
    assertEquals(p.results().all("use").map((u) => u.getAttribute("href")), ["#i-check", "#i-check"]);
    assertEquals(p.input() === chosen, false); // a new field: the choice is cleared
    assertEquals(p.input().getAttribute("disabled"), null);
    assertEquals(reads(node), 2); // the inbox is read again
    assertEquals(node.sent.filter((s) => s.method === "PUT").length, 2);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("add music: a file over the node's limit is refused here, in the node's words, and the rest go", async () => {
  const B = "PUT /api/inbox/files/b.flac";
  const node = fakeNode({ [INBOX]: inbox([], [], 100), [B]: ok({ path: "b.flac" }) });
  try {
    const p = page();
    await p.after();
    p.choose(file("big.flac", 101), file("b.flac", 100));
    await p.after();
    assertEquals(puts(node), [["/api/inbox/files/b.flac", "file b.flac"]]);
    assertEquals(p.rows("Upload results"), [
      ["big.flac", "a file may have at most 100 bytes, this one has 101"],
      ["b.flac", "Added to the inbox"],
    ]);
    assertEquals(p.results().all("use").map((u) => u.getAttribute("href")), ["#i-close", "#i-check"]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("add music: a failed upload is that file's row, and the next file still goes", async () => {
  const A = "PUT /api/inbox/files/a.txt";
  const B = "PUT /api/inbox/files/b.flac";
  const node = fakeNode({
    [INBOX]: inbox(),
    [A]: { status: 415, body: { error: "not an audio file" } },
    [B]: "offline",
  });
  try {
    const p = page();
    await p.after();
    p.choose(file("a.txt"), file("b.flac"));
    await p.after();
    assertEquals(p.rows("Upload results"), [["a.txt", "not an audio file"], ["b.flac", "The node did not answer. Try again in a moment."]]);
    assertEquals(p.input().getAttribute("disabled"), null);
    assertEquals(p.said, []);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("add music: choosing nothing sends nothing", async () => {
  const node = fakeNode({ [INBOX]: inbox() });
  try {
    const p = page();
    await p.after();
    p.choose();
    await p.after();
    assertEquals(node.sent.length, 1);
    assertEquals(p.input().getAttribute("disabled"), null);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ ingest and remove */

Deno.test("add music: ingest one holds its row's buttons, sends once, says so and reads the list again", async () => {
  const node = fakeNode({ [INBOX]: TWO, [INGEST]: ok({ success: true, path: "a.flac" }) }, [INGEST]);
  try {
    const p = page();
    await p.after();
    p.press("Ingest a.flac");
    p.draw();
    assertEquals(p.actions("Inbox"), [["Ingest a.flac (held)", "Remove a.flac (held)"], ["Ingest b.flac", "Remove b.flac"]]);
    p.press("Ingest a.flac");
    p.press("Remove a.flac");
    assertEquals(node.posts().map((s) => [s.path, s.body]), [["/api/inbox/ingest", { path: "a.flac" }]]);
    assertEquals(p.asked.length, 0);
    node.answers[INBOX] = inbox([idle("a.flac"), idle("b.flac"), idle("c.flac")]);
    node.release(INGEST);
    await p.after();
    assertEquals(p.said, ["Ingested a.flac"]);
    assertEquals(reads(node), 2);
    assertEquals(p.actions("Inbox")[0], ["Ingest a.flac", "Remove a.flac"]);
    assertEquals(p.rows("Inbox").length, 3);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("add music: a failed ingest says why and lets go of the row", async () => {
  // What the console sends when the gateway can't reach the library: 503, the gateway's words.
  const down = { status: 503, body: { error: "library service unreachable: send failed: Closed" } };
  const node = fakeNode({ [INBOX]: TWO, [INGEST]: down });
  try {
    const p = page();
    await p.after();
    p.press("Ingest b.flac");
    await p.after();
    assertEquals(p.said, ["Couldn't ingest b.flac: The node can't do that right now. Try again in a moment."]);
    assertEquals(p.actions("Inbox")[1], ["Ingest b.flac", "Remove b.flac"]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("add music: Ingest all is held while it runs and hides the rows' actions, then says how it went", async () => {
  const node = fakeNode({
    [INBOX]: inbox([idle("a.flac"), idle("b.flac"), { path: "c.flac", state: "converting" }]),
    [INGEST_ALL]: ok([{ success: true, path: "a.flac" }, { success: true, pending: true, path: "b.flac" }]),
  }, [INGEST_ALL]);
  try {
    const p = page();
    await p.after();
    p.press("Ingest all");
    p.draw();
    assertEquals(p.held("Ingest all"), true);
    const row = p.body.all("div").find((d) => d.getAttribute("class") === "btn-row spaced")!;
    assertEquals(row.getAttribute("aria-busy"), "true");
    assertEquals(p.actions("Inbox"), [[], [], []]);
    p.press("Ingest all");
    assertEquals(node.posts().map((s) => [s.path, s.body]), [["/ingest-all", null]]);
    // A poll that comes while it runs keeps the hold.
    node.answers[INBOX] = inbox([idle("a.flac"), { path: "b.flac", state: "converting" }]);
    await p.time.pass(POLL_MS);
    p.draw();
    assertEquals(reads(node), 2);
    assertEquals(p.held("Ingest all"), true);
    assertEquals(p.actions("Inbox"), [[], []]);
    node.answers[INBOX] = inbox();
    node.release(INGEST_ALL);
    await p.after();
    assertEquals(p.said, ["Ingested 1 file, ingesting 1"]);
    assertEquals(row.getAttribute("aria-busy"), "false");
    assertEquals(p.empty(), ["The inbox is emptyUploaded files wait here until they are ingested."]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("add music: a failed Ingest all says why and lets go", async () => {
  const node = fakeNode({ [INBOX]: TWO, [INGEST_ALL]: "offline" });
  try {
    const p = page();
    await p.after();
    p.press("Ingest all");
    await p.after();
    assertEquals(p.said, ["Couldn't ingest: The node did not answer. Try again in a moment."]);
    assertEquals(p.held("Ingest all"), false);
    assertEquals(p.actions("Inbox")[0], ["Ingest a.flac", "Remove a.flac"]);
  } finally {
    node.restore();
  }
});

Deno.test("add music: remove asks first, then removes, says so and reads the list again", async () => {
  const node = fakeNode({ [INBOX]: TWO, [DELETE]: ok({}) }, [DELETE]);
  try {
    const p = page();
    await p.after();
    p.press("Remove a.flac");
    p.draw();
    assertEquals(p.asked.map(({ title, text, ok }) => [title, text, ok]), [[
      "Remove a.flac?",
      "This permanently deletes the file from the inbox. It can't be undone.",
      "Remove",
    ]]);
    assertEquals(node.posts(), []);
    assertEquals(p.actions("Inbox")[0], ["Ingest a.flac", "Remove a.flac"]);
    node.answers[INBOX] = inbox([idle("b.flac")]);
    p.asked[0]!.yes();
    p.draw();
    assertEquals(p.actions("Inbox")[0], ["Ingest a.flac (held)", "Remove a.flac (held)"]);
    assertEquals(node.posts().map((s) => [s.path, s.body]), [["/api/inbox/delete", { path: "a.flac" }]]);
    node.release(DELETE);
    await p.after();
    assertEquals(p.said, ["Removed a.flac"]);
    assertEquals(p.rows("Inbox"), [["b.flac", ""]]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("add music: a cancelled remove sends nothing and holds nothing", async () => {
  const node = fakeNode({ [INBOX]: TWO, [DELETE]: ok({}) });
  try {
    const p = page();
    await p.after();
    p.press("Remove b.flac");
    await p.after();
    assertEquals(p.asked.length, 1); // never answered: Cancel
    assertEquals(node.posts(), []);
    assertEquals(p.actions("Inbox")[1], ["Ingest b.flac", "Remove b.flac"]);
    assertEquals(p.said, []);
    p.press("Remove b.flac");
    assertEquals(p.asked.length, 2); // it can be asked again
  } finally {
    node.restore();
  }
});

Deno.test("add music: a remove confirmed while Ingest all runs is refused, said, and the list is read after", async () => {
  const node = fakeNode({ [INBOX]: TWO, [DELETE]: ok({}), [INGEST_ALL]: ok([{ success: true, path: "a.flac" }]) }, [INGEST_ALL]);
  try {
    const p = page();
    await p.after();
    p.press("Remove a.flac"); // the confirm opens
    p.press("Ingest all"); // the page behind it is still reachable
    p.asked[0]!.yes();
    await p.after();
    assertEquals(node.posts().map((s) => s.path), ["/ingest-all"]);
    assertEquals(p.said, ["Couldn't remove a.flac: Ingest all is running"]);
    node.answers[INBOX] = inbox([idle("b.flac")]);
    node.release(INGEST_ALL);
    await p.after();
    assertEquals(p.rows("Inbox"), [["b.flac", ""]]);
    assertEquals(p.actions("Inbox"), [["Ingest b.flac", "Remove b.flac"]]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("add music: a remove confirmed while the file is being ingested is refused and said", async () => {
  const node = fakeNode({ [INBOX]: TWO, [DELETE]: ok({}), [INGEST]: ok({ success: true, path: "a.flac" }) }, [INGEST]);
  try {
    const p = page();
    await p.after();
    p.press("Remove a.flac");
    p.press("Ingest a.flac");
    p.asked[0]!.yes();
    await p.after();
    assertEquals(node.posts().map((s) => s.path), ["/api/inbox/ingest"]);
    assertEquals(p.said, ["Couldn't remove a.flac: it is already being ingested or removed"]);
    node.release(INGEST);
    await p.after();
    assertEquals(reads(node), 2);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("add music: a removed file that the node still lists is read again, not left held", async () => {
  // A full disk is the library's lasting fault: the console sends 502 with its words.
  const node = fakeNode({ [INBOX]: TWO, [DELETE]: { status: 502, body: { error: "disk full" } } });
  try {
    const p = page();
    await p.after();
    p.press("Remove a.flac");
    p.asked[0]!.yes();
    await p.after();
    assertEquals(p.said, ["Couldn't remove a.flac: disk full"]);
    assertEquals(reads(node), 2);
    assertEquals(p.actions("Inbox")[0], ["Ingest a.flac", "Remove a.flac"]);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ faults */

Deno.test("add music: a throw while a request ends reaches report", async () => {
  const node = fakeNode({ [INBOX]: TWO, [INGEST]: ok({ success: true, path: "a.flac" }), [INGEST_ALL]: ok([]) });
  try {
    const p = page({ sayThrows: true });
    await p.after();
    p.press("Ingest a.flac");
    await p.after();
    assertEquals(p.reports(), ["Error: toast broke"]);
    p.press("Ingest all");
    await p.after();
    assertEquals(p.reports(), ["Error: toast broke", "Error: toast broke"]);
  } finally {
    node.restore();
  }
});

Deno.test("add music: a throw in an upload batch reaches report", async () => {
  const node = fakeNode({ [INBOX]: inbox() });
  try {
    const p = page();
    await p.after();
    const broken = { get name(): string {
      throw new Error("unreadable file");
    }, size: 1 } as unknown as File;
    p.choose(broken);
    await p.after();
    assertEquals(p.reports(), ["Error: unreadable file"]);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ leaving */

Deno.test("add music: leaving stops the poll, and later answers and confirms do nothing", async () => {
  const A = "PUT /api/inbox/files/a.flac";
  const node = fakeNode({ [INBOX]: inbox([{ path: "x.flac", state: "converting" }, idle("y.flac")]), [A]: ok({ path: "a.flac" }), [DELETE]: ok({}) }, [A]);
  try {
    const p = page();
    await p.after();
    assertEquals(p.time.waiting(), 1);
    p.press("Remove y.flac");
    p.choose(file("a.flac"));
    p.leave();
    assertEquals(p.time.waiting(), 0);
    p.asked[0]!.yes();
    node.release(A);
    await p.after();
    await p.time.pass(POLL_MS * 3);
    assertEquals(reads(node), 1);
    assertEquals(node.posts(), []);
    assertEquals(p.said, []);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ update, pure */

const read = (state: State, files: unknown[]): State =>
  update(state, { type: "read", data: { files, done: [], accept: ACCEPT, max_bytes: 1000 } as never }).state;
const ready = (): State => read(init().state, [idle("a.flac")]);
const stays = (state: State, action: Action) => assertEquals(update(state, action), { state, effects: [] });

Deno.test("update: init watches the inbox", () => {
  assertEquals(init().effects, [{ type: "watch" }]);
});

Deno.test("update: one Ingest all at a time, none with nothing to ingest, none while loading", () => {
  stays(init().state, { type: "ingestAllPressed" });
  stays(read(init().state, []), { type: "ingestAllPressed" });
  const running = update(ready(), { type: "ingestAllPressed" });
  assertEquals(running.effects, [{ type: "ingestAll" }]);
  stays(running.state, { type: "ingestAllPressed" });
  stays(running.state, { type: "ingestPressed", path: "a.flac" });
  stays(running.state, { type: "removePressed", path: "a.flac" });
});

Deno.test("update: one action per file; another file is free", () => {
  const ingesting = update(ready(), { type: "ingestPressed", path: "a.flac" });
  assertEquals(ingesting.effects, [{ type: "ingest", path: "a.flac" }]);
  stays(ingesting.state, { type: "ingestPressed", path: "a.flac" });
  stays(ingesting.state, { type: "removePressed", path: "a.flac" });
  assertEquals(update(ingesting.state, { type: "removePressed", path: "b.flac" }).effects, [{ type: "confirmRemove", path: "b.flac" }]);
  const done = update(ingesting.state, { type: "acted", path: "a.flac" });
  assertEquals(done.effects, [{ type: "look" }]);
  assertEquals(update(done.state, { type: "ingestPressed", path: "a.flac" }).effects, [{ type: "ingest", path: "a.flac" }]);
});

Deno.test("update: one upload batch at a time; an empty choice is none", () => {
  stays(ready(), { type: "chose", files: [] });
  const f = file("a.flac");
  const batch = update(ready(), { type: "chose", files: [f] });
  assertEquals(batch.effects, [{ type: "upload", files: [f], maxBytes: 1000 }]);
  stays(batch.state, { type: "chose", files: [f] });
  const over = update(batch.state, { type: "uploadsDone" });
  assertEquals(over.effects, [{ type: "load" }]);
  assertEquals(over.state.batches, batch.state.batches + 1);
});

Deno.test("update: update decides a confirmed remove: sent when the file is free, refused aloud when not", () => {
  const removing = update(ready(), { type: "removeConfirmed", path: "a.flac" });
  assertEquals(removing.effects, [{ type: "remove", path: "a.flac" }]);
  assertEquals(removing.state.busy, ["a.flac"]);
  assertEquals(update(removing.state, { type: "removeConfirmed", path: "a.flac" }).effects, [
    { type: "say", text: "Couldn't remove a.flac: it is already being ingested or removed" },
  ]);
  const all = update(ready(), { type: "ingestAllPressed" }).state;
  assertEquals(update(all, { type: "removeConfirmed", path: "a.flac" }), {
    state: all,
    effects: [{ type: "say", text: "Couldn't remove a.flac: Ingest all is running" }],
  });
});

Deno.test("update: every finished action reads the list again", () => {
  assertEquals(update(ready(), { type: "acted", path: "a.flac" }), { state: ready(), effects: [{ type: "look" }] });
});
