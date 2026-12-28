/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The Bin on utsikt: the page's loop, run against an in-memory DOM, a stubbed fetch, timers that run
// when the test says so and a schedule that draws when the test says so.
import { FakeDocument, type FakeElement } from "./ui/dom.ts";
import { type Answer, assertEquals, clock, fakeNode, markup, settle } from "./fakeNode.ts";
import { type Action, binPage, initial, type State, update } from "../static/js/bin.ts";
import { handFrames } from "./handFrames.ts";

const ok = (body: unknown): Answer => ({ status: 200, body });
const refused = (status: number, body: unknown = { error: "no" }): Answer => ({ status, body });

const TRACKS = "GET /api/bin/tracks";
const PLAYLISTS = "GET /api/bin";
const SOURCES = "GET /api/sources?fresh=1";
const RECORDINGS = "GET /api/recordings/bin";
const NOW = Date.parse("2026-12-23T12:00:00Z");
const MIN = 60_000;

const track = { hash: "h1", artist: "Ann", title: "One", binned_at: new Date(NOW - 5 * MIN).toISOString(), bytes: 2048, playlist_refs: 2 };
const playlist = { id: "p1", name: "set", binned_at_ms: NOW - 3 * MIN, entry_count: 4 };
const recording = {
  id: "r1",
  short_id: "r1",
  name: "Live",
  title: "Live",
  artist: "Bo",
  genre: null,
  description: null,
  recorded: "2026-03-14 23:11",
  length: "2h04m",
  parts: [],
  device: "zoom",
  cut_short: false,
  state: "binned",
  cover_url: "/covers/ab",
};
const RECORDER = [{ type: "described", data: { name: "capture", capabilities: ["recordings"] } }];
const NO_RECORDER = [{ type: "described", data: { name: "usb", capabilities: ["drives"] } }];

/** A node with one of each in the bin. */
const FULL: Record<string, Answer> = {
  [TRACKS]: ok([track]),
  [PLAYLISTS]: ok([playlist]),
  [SOURCES]: ok(RECORDER),
  [RECORDINGS]: ok([recording]),
};
const EMPTY: Record<string, Answer> = { [TRACKS]: ok([]), [PLAYLISTS]: ok([]), [SOURCES]: ok(RECORDER), [RECORDINGS]: ok([]) };

/** One confirm the page asked for. */
interface Asked {
  title: string;
  text: string;
  ok: string;
  yes: () => unknown;
}

function page() {
  const doc = new FakeDocument();
  const root = doc.createElement("div");
  // The page's h1 (pageHead, outside the app): the focus goes there when a removed row had it and nothing else does.
  const heading = doc.createElement("h1");
  heading.setAttribute("tabindex", "-1");
  root.insertBefore(heading, null);
  const body = doc.createElement("div");
  root.insertBefore(body, null);
  const draws: (() => void)[] = [];
  const said: string[] = [];
  const reported: unknown[] = [];
  const asked: Asked[] = [];
  const reads = { library: 0, playlists: 0 };
  const time = clock();
  const leave = binPage(body, {
    doc,
    frames: handFrames(doc, (draw) => draws.push(draw)),
    say: (text) => said.push(text),
    report: (error) => reported.push(error),
    confirm: (title, text, ok, yes) => asked.push({ title, text, ok, yes }),
    library: () => (reads.library++, Promise.resolve()),
    playlists: () => (reads.playlists++, Promise.resolve()),
    now: () => NOW,
    env: time.env,
    heading,
    page: null,
  });
  const draw = () => draws.splice(0).forEach((d) => d());
  const button = (label: string): FakeElement | undefined =>
    body.all("button").find((b) => b.getAttribute("aria-label") === label || b.text === label);
  const sections = () => (body.children[1] as FakeElement).children as FakeElement[];
  return {
    doc,
    body,
    heading,
    draw,
    /** Settles and draws. */
    after: async () => {
      await settle();
      draw();
    },
    said,
    asked,
    reads,
    time,
    leave,
    button,
    press: (label: string) => button(label)!.click(),
    held: (label: string) => button(label)!.getAttribute("disabled") !== null,
    /** Each section's head, and its rows' titles or its note. */
    shown: () =>
      sections().map((s) => {
        const head = s.all("h2")[0]?.text ?? "";
        const rows = s.all("div").filter((d) => d.getAttribute("class")?.startsWith("bin-row"));
        const empty = s.all("div").filter((d) => d.getAttribute("class") === "empty").map((d) => d.text);
        return [head, ...rows.map((r) => r.all("span")[0]!.text), ...empty];
      }),
    /** The bar's buttons. */
    bar: () => (body.children[0] as FakeElement).all("button").map((b) => b.text),
    field: () => body.all("input")[0],
    form: () => body.all("form")[0],
    /** What the loop caught being thrown, as text. A page that works reports nothing. */
    reports: () => reported.map(String),
  };
}

const requests = (node: ReturnType<typeof fakeNode>) => node.sent.filter((s) => s.method !== "GET").map((s) => [s.method + " " + s.path, s.body]);

/* ------------------------------------------------------------ the sections */

Deno.test("bin: the three sections, each with its rows, then Empty bin, and the markup", async () => {
  const node = fakeNode(FULL, [TRACKS]);
  try {
    const p = page();
    p.draw();
    assertEquals(p.shown(), [["", "Loading…"], ["", "Loading…"], ["", "Loading…"]]);
    await p.after();
    assertEquals(p.bar(), []); // tracks have not answered: Empty bin waits for every section
    node.release(TRACKS);
    await p.after();
    assertEquals(p.shown(), [
      ["Tracks 01", "OneAnn · 5 min ago · 2.0 kB · in 2 playlists"],
      ["Playlists 01", "set3 min ago · 4 songs"],
      ["Recordings 01", "Livein the bin · Bo · 2026-03-14 23:11 · 2h04m"],
    ]);
    assertEquals(p.bar(), ["Empty bin"]);
    assertEquals(
      markup(p.body),
      "div(div.btn-row.bin-bar(button.btn.danger(svg.i.sm(use))) div(" +
        "div(div.section-head.spaced(h2(span.kicker)) div.list(div.bin-row(span.ttl.keep-small(small) div.btn-row(button.btn(svg.i.sm(use)) button.btn.danger(svg.i.sm(use)))))) " +
        "div(div.section-head.spaced(h2(span.kicker)) div.list(div.bin-row(span.ttl.keep-small(small) div.btn-row(button.btn(svg.i.sm(use)) button.btn.danger(svg.i.sm(use))) div.bin-ask))) " +
        "div(div.section-head.spaced(h2(span.kicker)) div.list(div.bin-row.rec-row(div.art(img) span.ttl.keep-small(small) div.btn-row(button.btn(svg.i.sm(use)) button.btn.danger(svg.i.sm(use))) div.rec-panel.idle-note[status])))))",
    );
    assertEquals(p.body.all("use").map((u) => u.getAttribute("href")), [
      "#i-trash", "#i-undo", "#i-trash", "#i-undo", "#i-trash", "#i-undo", "#i-trash",
    ]);
    assertEquals(p.button("Restore “set”")!.getAttribute("aria-expanded"), "false");
    assertEquals(p.button("Restore “One – Ann”")!.getAttribute("aria-expanded"), null);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: a recording's sleeve is its placeholder with the cover on top, and a cover that fails leaves the placeholder", async () => {
  const node = fakeNode(FULL);
  try {
    const p = page();
    await p.after();
    const art = p.body.all("div").find((d) => d.getAttribute("class") === "art")!;
    assertEquals(art.getAttribute("aria-hidden"), "true");
    assertEquals(art.style.getPropertyValue("--art-bg").includes("linear-gradient"), true);
    assertEquals(art.text, "L");
    const img = art.all("img")[0]!;
    assertEquals([img.getAttribute("src"), img.getAttribute("alt"), img.getAttribute("loading")], ["/covers/ab", "", "lazy"]);
    img.fire("error");
    p.draw();
    assertEquals(art.all("img"), []);
    assertEquals(art.style.getPropertyValue("--art-bg").includes("linear-gradient"), true);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: empty sections say so, and there is no Empty bin", async () => {
  const node = fakeNode(EMPTY);
  try {
    const p = page();
    await p.after();
    assertEquals(p.shown(), [
      ["Tracks 00", "No tracks in the binTracks you move to the bin wait here until you purge them."],
      ["Playlists 00", "No playlists in the binPlaylists you delete wait here until you purge them."],
      ["Recordings 00", "No recordings in the binRecordings you delete wait here until you purge them."],
    ]);
    assertEquals(p.bar(), []);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: a failed section says why, blocks Empty bin, and Try again reads only it again", async () => {
  const node = fakeNode({ ...FULL, [PLAYLISTS]: "offline" });
  try {
    const p = page();
    await p.after();
    assertEquals(p.shown()[1], ["Playlists", "Couldn't load playlistsThe node did not answer. Try again in a moment."]);
    assertEquals(p.bar(), []);
    node.answers[PLAYLISTS] = ok([playlist]);
    p.press("Try again");
    p.draw();
    assertEquals(p.shown()[1], ["", "Loading…"]);
    await p.after();
    assertEquals(p.shown()[1], ["Playlists 01", "set3 min ago · 4 songs"]);
    assertEquals(p.bar(), ["Empty bin"]);
    assertEquals(node.sent.filter((s) => s.path === "/api/bin/tracks").length, 1);
    assertEquals(node.sent.filter((s) => s.path === "/api/bin").length, 2);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: a failed recordings list, or a source that did not describe itself, blocks Empty bin", async () => {
  for (
    const [answers, why] of [
      [{ [RECORDINGS]: refused(503, { error: "no gateway" }) }, "Couldn't load recordings"],
      [{ [SOURCES]: ok([{ type: "undescribed", data: { name: "x" } }]) }, "Couldn't load recordingsNo answer from the recordings source"],
    ] as const
  ) {
    const node = fakeNode({ ...FULL, ...answers });
    try {
      const p = page();
      await p.after();
      const [head, text] = p.shown()[2]!;
      assertEquals([head, text!.startsWith(why)], ["Recordings", true]);
      assertEquals(p.button("Try again") !== undefined, true);
      assertEquals(p.bar(), []);
      assertEquals(p.reports(), []);
    } finally {
      node.restore();
    }
  }
});

Deno.test("bin: without a recordings source the section says Not running, the list is never asked, and it has nothing to empty", async () => {
  const node = fakeNode({ ...FULL, [SOURCES]: ok(NO_RECORDER) });
  try {
    const p = page();
    await p.after();
    assertEquals(p.shown()[2], ["Recordings", "Not runningThe recordings source is not running on this node."]);
    assertEquals(p.button("Try again"), undefined);
    assertEquals(node.sent.some((s) => s.path === "/api/recordings/bin"), false);
    assertEquals(p.bar(), ["Empty bin"]);
    p.press("Empty bin");
    assertEquals(p.asked.map((a) => a.text), ["Deletes for good: 1 track (2.0 kB), 1 playlist. This cannot be undone."]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: an answer that a newer read overtook is dropped", () => {
  let s: State = initial().state;
  const step = (a: Action) => (s = update(s, a).state);
  step({ type: "readFailed", kind: "tracks", at: 0, why: "down", absent: null });
  step({ type: "retried", kind: "tracks" });
  step({ type: "read", kind: "tracks", at: 0, list: [track], now: NOW });
  assertEquals(s.sections.tracks, { kind: "loading" });
  step({ type: "read", kind: "tracks", at: 1, list: [], now: NOW });
  assertEquals(s.sections.tracks, { kind: "ready", list: [] });
});

/* ------------------------------------------------------------ restore */

Deno.test("bin: Restore of a track is held while it runs, then says so, reads the library and the section again", async () => {
  const RESTORE = "POST /api/bin/tracks/h1/restore";
  const node = fakeNode({ ...FULL, [RESTORE]: ok({}) }, [RESTORE]);
  try {
    const p = page();
    await p.after();
    p.press("Restore “One – Ann”");
    p.press("Restore “One – Ann”");
    p.draw();
    assertEquals([p.held("Restore “One – Ann”"), p.held("Purge “One – Ann”"), p.held("Empty bin")], [true, true, true]);
    assertEquals(p.held("Restore “set”"), false);
    assertEquals(requests(node), [["POST /api/bin/tracks/h1/restore", null]]);
    node.answers[TRACKS] = ok([]);
    node.release(RESTORE);
    await p.after();
    assertEquals(p.said, ["Restored “One – Ann”"]);
    assertEquals(p.reads.library, 1);
    assertEquals(p.shown()[0], ["Tracks 00", "No tracks in the binTracks you move to the bin wait here until you purge them."]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: a refused track restore says why and keeps the row", async () => {
  const RESTORE = "POST /api/bin/tracks/h1/restore";
  const node = fakeNode({ ...FULL, [RESTORE]: refused(409, { error: "purged", reason: "purged" }) });
  try {
    const p = page();
    await p.after();
    p.press("Restore “One – Ann”");
    await p.after();
    assertEquals(p.said, ["Its audio was purged; add the file again to bring it back."]);
    assertEquals(p.held("Restore “One – Ann”"), false);
    assertEquals(p.reads.library, 0);
    assertEquals(node.sent.filter((s) => s.path === "/api/bin/tracks").length, 1);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: Restore of a playlist says so and reads the playlists again", async () => {
  const RESTORE = "POST /api/bin/p1/restore";
  const node = fakeNode({ ...FULL, [RESTORE]: ok({ name: "set" }) });
  try {
    const p = page();
    await p.after();
    node.answers[PLAYLISTS] = ok([]);
    p.press("Restore “set”");
    await p.after();
    assertEquals(requests(node), [["POST /api/bin/p1/restore", {}]]);
    assertEquals(p.said, ["Restored “set”"]);
    assertEquals(p.reads.playlists, 1);
    assertEquals(p.shown()[1]![0], "Playlists 00");
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: a taken name asks Restore as…, a name taken too keeps it open, and another restores", async () => {
  const RESTORE = "POST /api/bin/p1/restore";
  const node = fakeNode({ ...FULL, [RESTORE]: refused(409) });
  try {
    const p = page();
    await p.after();
    p.button("Restore “set”")!.focus();
    p.press("Restore “set”");
    await p.after();
    assertEquals(p.said, ["There is already a playlist called “set”. Type another name."]);
    const field = p.field()!;
    assertEquals(p.doc.activeElement === field, true);
    assertEquals(field.value, ""); // the console never suggests a name
    assertEquals(
      [...field.attributes].sort(),
      [
        ["aria-label", "Restore as"],
        ["autocomplete", "off"],
        ["class", "newpl"],
        ["name", "as"],
        ["pattern", "[A-Za-z0-9_\\-]+"],
        ["placeholder", "Restore as…"],
        ["spellcheck", "false"],
        ["title", "Letters, digits, _ and - only"],
        ["type", "text"],
      ],
    );
    assertEquals(p.button("Restore “set”")!.getAttribute("aria-expanded"), "true");

    p.doc.dispatch(p.form()!, "submit"); // nothing typed: nothing is sent
    field.type("other");
    p.doc.dispatch(p.form()!, "submit");
    p.doc.dispatch(p.form()!, "submit"); // once while it is out
    p.draw();
    assertEquals(p.held("Restore “set”"), true);
    await p.after();
    assertEquals(requests(node), [["POST /api/bin/p1/restore", {}], ["POST /api/bin/p1/restore", { as: "other" }]]);
    assertEquals(p.said.at(-1), "There is already a playlist called “other”. Type another name.");
    assertEquals(p.field() === field, true);
    assertEquals(p.held("Restore “set”"), false);

    node.answers[RESTORE] = ok({ name: "set_2" });
    node.answers[PLAYLISTS] = ok([]);
    field.type(" set_2 ");
    p.doc.dispatch(p.form()!, "submit");
    await p.after();
    assertEquals(requests(node).at(-1), ["POST /api/bin/p1/restore", { as: "set_2" }]);
    assertEquals(p.said.at(-1), "Restored as “set_2”");
    assertEquals(p.reads.playlists, 1);
    assertEquals(p.field(), undefined);
    assertEquals(p.shown()[1]![0], "Playlists 00");
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: a name the node refuses says why and keeps the field with the text", async () => {
  const RESTORE = "POST /api/bin/p1/restore";
  const node = fakeNode({ ...FULL, [RESTORE]: refused(409) });
  try {
    const p = page();
    await p.after();
    p.press("Restore “set”");
    await p.after();
    node.answers[RESTORE] = refused(400, { error: "invalid playlist name" });
    p.field()!.type("bad");
    p.doc.dispatch(p.form()!, "submit");
    await p.after();
    assertEquals(p.said.at(-1), "Couldn't restore: invalid playlist name");
    assertEquals(p.field()!.value, "bad");
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: Esc cancels Restore as… and gives the focus back to Restore; leaving it empty cancels it too", async () => {
  const RESTORE = "POST /api/bin/p1/restore";
  const node = fakeNode({ ...FULL, [RESTORE]: refused(409) });
  try {
    const p = page();
    await p.after();
    p.press("Restore “set”");
    await p.after();
    p.field()!.type("half");
    p.doc.press("Escape");
    p.draw();
    assertEquals(p.field(), undefined);
    assertEquals(p.doc.activeElement === p.button("Restore “set”"), true);
    assertEquals(p.button("Restore “set”")!.getAttribute("aria-expanded"), "false");

    p.press("Restore “set”");
    await p.after();
    p.field()!.type("x");
    p.field()!.blur(); // text in it: it stays
    p.draw();
    assertEquals(p.field() !== undefined, true);
    p.field()!.type("");
    p.field()!.blur();
    p.draw();
    assertEquals(p.field(), undefined);
    assertEquals(requests(node).length, 2);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: Restore of a purged recording follows the copy back from the card, held until it is done", async () => {
  const RESTORE = "POST /api/recordings/r1/restore";
  const IMPORT = "GET /api/recordings/import";
  const running = { state: "running", restoring: true, text: "Copying take 1 of 2" };
  const node = fakeNode({
    ...FULL,
    [RESTORE]: { status: 202, body: { ...recording, restoring: true, import_url: "/api/recordings/import", import: running } },
    [IMPORT]: ok({ ...running, text: "Copying take 2 of 2" }),
  });
  try {
    const p = page();
    await p.after();
    p.press("Restore “Live”");
    await p.after();
    const panel = () => p.body.all("div").find((d) => d.getAttribute("role") === "status")!.text;
    assertEquals(panel(), "Copying take 1 of 2");
    assertEquals(p.held("Restore “Live”"), true);
    await p.time.pass(1000);
    p.draw();
    assertEquals(panel(), "Copying take 2 of 2");
    node.answers[IMPORT] = ok({ state: "finished", restoring: true, finished: "Restored 2 takes." });
    node.answers[RECORDINGS] = ok([]);
    await p.time.pass(1000);
    await p.after();
    assertEquals(p.said, ["Restored “Live”"]);
    assertEquals(p.shown()[2]![0], "Recordings 00");
    assertEquals(p.time.waiting(), 0);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: leaving the page stops following a restore", async () => {
  const RESTORE = "POST /api/recordings/r1/restore";
  const running = { state: "running", restoring: true, text: "Copying" };
  const node = fakeNode({
    ...FULL,
    [RESTORE]: { status: 202, body: { ...recording, restoring: true, import_url: "/api/recordings/import", import: running } },
    "GET /api/recordings/import": ok(running),
  });
  try {
    const p = page();
    await p.after();
    p.press("Restore “Live”");
    await p.after();
    assertEquals(p.time.waiting(), 1);
    p.leave();
    assertEquals(p.time.waiting(), 0);
  } finally {
    node.restore();
  }
});

Deno.test("bin: a restore answered after the page was left never starts following the copy", async () => {
  const RESTORE = "POST /api/recordings/r1/restore";
  const IMPORT = "GET /api/recordings/import";
  const running = { state: "running", restoring: true, text: "Copying" };
  const node = fakeNode({
    ...FULL,
    [RESTORE]: { status: 202, body: { ...recording, restoring: true, import_url: "/api/recordings/import", import: running } },
    [IMPORT]: ok(running),
  }, [RESTORE]);
  try {
    const p = page();
    await p.after();
    p.press("Restore “Live”");
    await p.after();
    p.leave();
    node.release(RESTORE);
    await p.after();
    await p.time.pass(5000);
    assertEquals([p.time.waiting(), node.sent.filter((s) => s.path === "/api/recordings/import").length], [0, 0]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: Restore pressed while Restore as… is open puts the focus back in the field, with its text", async () => {
  const RESTORE = "POST /api/bin/p1/restore";
  const node = fakeNode({ ...FULL, [RESTORE]: refused(409) });
  try {
    const p = page();
    await p.after();
    p.press("Restore “set”");
    await p.after();
    p.field()!.type("half");
    p.button("Restore “set”")!.focus(); // the field is left with text in it: it stays
    p.draw();
    p.press("Restore “set”");
    p.draw();
    assertEquals(p.doc.activeElement === p.field(), true);
    assertEquals(p.field()!.value, "half");
    assertEquals(requests(node).length, 1);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: an answer that is not a list is a failure: it says so and blocks Empty bin", async () => {
  const node = fakeNode({ ...FULL, [TRACKS]: ok({ tracks: [] }) });
  try {
    const p = page();
    await p.after();
    assertEquals(p.shown()[0], ["Tracks", "Couldn't load tracksThe node's answer is not a list."]);
    assertEquals(p.bar(), []);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ the focus after a row goes */

Deno.test("bin: when the row with the focus goes, the focus moves to the next row's Restore", async () => {
  const RESTORE = "POST /api/bin/tracks/h1/restore";
  const other = { ...track, hash: "h2", title: "Two" };
  const node = fakeNode({ ...FULL, [TRACKS]: ok([track, other]), [RESTORE]: ok({}) });
  try {
    const p = page();
    await p.after();
    p.button("Restore “One – Ann”")!.focus();
    node.answers[TRACKS] = ok([other]);
    p.press("Restore “One – Ann”");
    await p.after();
    await p.after();
    assertEquals(p.shown()[0], ["Tracks 01", "TwoAnn · 5 min ago · 2.0 kB · in 2 playlists"]);
    assertEquals(p.doc.activeElement === p.button("Restore “Two – Ann”"), true);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: when the focus was lost while the row's request ran, the heading gets it once the row goes", async () => {
  const PURGE = "DELETE /api/bin/p1";
  const node = fakeNode({ ...FULL, [PURGE]: ok({ deleted: true }) }, [PURGE]);
  try {
    const p = page();
    await p.after();
    p.button("Purge “set”")!.focus();
    p.press("Purge “set”");
    p.asked[0]!.yes();
    p.draw();
    assertEquals(p.held("Purge “set”"), true);
    p.button("Purge “set”")!.blur(); // a browser drops the focus of a button it disables
    node.answers[PLAYLISTS] = ok([]);
    node.release(PURGE);
    await p.after();
    await p.after();
    assertEquals(p.shown()[1]![0], "Playlists 00");
    assertEquals(p.doc.activeElement === p.heading, true);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: a row that goes while the focus is elsewhere leaves the focus where it is", async () => {
  const RESTORE = "POST /api/bin/tracks/h1/restore";
  const node = fakeNode({ ...FULL, [RESTORE]: ok({}) });
  try {
    const p = page();
    await p.after();
    const elsewhere = p.button("Restore “set”")!;
    p.press("Restore “One – Ann”");
    elsewhere.focus();
    node.answers[TRACKS] = ok([]);
    await p.after();
    await p.after();
    assertEquals(p.shown()[0]![0], "Tracks 00");
    assertEquals(p.doc.activeElement === elsewhere, true);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ the recordings' restore */

Deno.test("bin: a recording restore the node refuses with a 409 says so and releases the row", async () => {
  const node = fakeNode({ ...FULL, "POST /api/recordings/r1/restore": refused(409) });
  try {
    const p = page();
    await p.after();
    p.press("Restore “Live”");
    await p.after();
    assertEquals(p.said, ["The node could not restore that recording right now."]);
    assertEquals([p.held("Restore “Live”"), p.held("Empty bin")], [false, false]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: a recording that was not purged is restored at once and read again", async () => {
  const node = fakeNode({
    ...FULL,
    "POST /api/recordings/r1/restore": ok({ ...recording, state: "active", restoring: false, import_url: null, import: null }),
  });
  try {
    const p = page();
    await p.after();
    node.answers[RECORDINGS] = ok([]);
    p.press("Restore “Live”");
    await p.after();
    assertEquals(p.said, ["Restored “Live”"]);
    assertEquals(p.shown()[2]![0], "Recordings 00");
    assertEquals(p.time.waiting(), 0);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: a restore import that fails, or is lost, says why in the row and releases it", async () => {
  const running = { state: "running", restoring: true, text: "Copying" };
  for (
    const [answer, text] of [
      [ok({ state: "failed", restoring: true, failed: "The card was removed." }), "The card was removed."],
      [ok({ state: "running", restoring: false }), "Another job took the node's slot. Check the bin and try again."],
      [refused(404), "The node no longer has that restore. Start it again."],
    ] as const
  ) {
    const node = fakeNode({
      ...FULL,
      "POST /api/recordings/r1/restore": { status: 202, body: { ...recording, restoring: true, import_url: "/api/recordings/import", import: running } },
      "GET /api/recordings/import": answer,
    });
    try {
      const p = page();
      await p.after();
      p.press("Restore “Live”");
      await p.after();
      assertEquals(p.held("Restore “Live”"), true);
      await p.time.pass(1000);
      p.draw();
      assertEquals(p.body.all("div").find((d) => d.getAttribute("role") === "status")!.text, text);
      assertEquals([p.held("Restore “Live”"), p.held("Empty bin")], [false, false]);
      assertEquals(p.time.waiting(), 0);
      assertEquals(p.said, []);
      assertEquals(p.reports(), []);
    } finally {
      node.restore();
    }
  }
});

Deno.test("bin: a restore that runs with no job to follow says so and releases the row", async () => {
  const running = { state: "running", restoring: true, text: "Copying" };
  const node = fakeNode({
    ...FULL,
    "POST /api/recordings/r1/restore": { status: 202, body: { ...recording, restoring: true, import_url: null, import: running } },
  });
  try {
    const p = page();
    await p.after();
    p.press("Restore “Live”");
    await p.after();
    assertEquals(p.said, ["Couldn't follow the restore: the node did not say where it runs. Check the bin again in a while."]);
    assertEquals(p.body.all("div").find((d) => d.getAttribute("role") === "status")!.text, "Copying");
    assertEquals([p.held("Restore “Live”"), p.held("Empty bin")], [false, false]);
    assertEquals(p.time.waiting(), 0);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ purge and empty */

Deno.test("bin: a track purge the node refuses says why and keeps the row", async () => {
  const node = fakeNode({
    ...FULL,
    "DELETE /api/bin/tracks/h1": refused(500, { error: "x", reason: "purge_failed", message: "disk full", done: { deleted: 0, freed: 0 } }),
  });
  try {
    const p = page();
    await p.after();
    p.press("Purge “One – Ann”");
    p.asked[0]!.yes();
    await p.after();
    await p.after();
    assertEquals(p.said, ["The purge stopped after 0 tracks (0 B): disk full. Run it again to finish."]);
    assertEquals(p.shown()[0]![0], "Tracks 01");
    assertEquals(p.held("Purge “One – Ann”"), false);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: Purge asks first; Cancel sends nothing, OK purges, says what it freed and reads again", async () => {
  const PURGE = "DELETE /api/bin/tracks/h1";
  const node = fakeNode({ ...FULL, [PURGE]: ok({ freed: 2048 }) });
  try {
    const p = page();
    await p.after();
    p.press("Purge “One – Ann”");
    assertEquals(p.asked.map((a) => [a.title, a.text, a.ok]), [[
      "Purge “One – Ann”?",
      "The audio file (2.0 kB) is deleted for good and cannot be undone. It is in 2 playlists; those lines will show as unavailable.",
      "Purge",
    ]]);
    // Cancel: the confirm never calls yes. Nothing is sent, and asking held nothing: every button gives again.
    await p.after();
    assertEquals(requests(node), []);
    assertEquals(p.body.all("button").filter((b) => b.getAttribute("disabled") !== null).length, 0);
    p.press("Purge “One – Ann”");
    assertEquals(p.asked.length, 2);
    node.answers[TRACKS] = ok([]);
    p.asked[1]!.yes();
    await p.after();
    assertEquals(requests(node), [["DELETE /api/bin/tracks/h1", null]]);
    assertEquals(p.said, ["Purged “One – Ann”: freed 2.0 kB"]);
    assertEquals(p.reads.playlists, 1);
    assertEquals(p.shown()[0]![0], "Tracks 00");
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: Purge of a playlist and a recording asks with their words; a playlist already gone is no failure", async () => {
  const node = fakeNode({
    ...FULL,
    "DELETE /api/bin/p1": refused(404),
    "DELETE /api/recordings/bin/r1?confirm=true": ok({ freed_text: "1.4 GB" }),
  });
  try {
    const p = page();
    await p.after();
    p.press("Purge “set”");
    p.press("Purge “Live”");
    assertEquals(p.asked.map((a) => [a.title, a.text]), [
      ["Purge “set”?", "This permanently deletes the playlist. It can't be undone."],
      ["Purge “Live”?", "This permanently deletes the recording's audio. It can't be undone."],
    ]);
    p.asked.forEach((a) => a.yes());
    await p.after();
    assertEquals(requests(node), [["DELETE /api/bin/p1", null], ["DELETE /api/recordings/bin/r1?confirm=true", null]]);
    assertEquals(p.said, ["Purged: 1.4 GB"]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: an OK on a purge while the row is busy says so and sends nothing", async () => {
  const RESTORE = "POST /api/bin/tracks/h1/restore";
  const node = fakeNode({ ...FULL, [RESTORE]: ok({}) }, [RESTORE]);
  try {
    const p = page();
    await p.after();
    p.press("Purge “One – Ann”");
    p.press("Restore “One – Ann”");
    p.asked[0]!.yes();
    assertEquals(p.said, ["Couldn't purge: it is already being restored or purged"]);
    assertEquals(requests(node), [["POST /api/bin/tracks/h1/restore", null]]);
    node.release(RESTORE);
    await p.after();
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: Empty bin asks with what goes, empties each kind, says how it went, held while it runs, then reads again", async () => {
  const E_TRACKS = "DELETE /api/bin/tracks";
  const E_PLAYLISTS = "DELETE /api/bin";
  const E_RECORDINGS = "DELETE /api/recordings/bin?confirm=true";
  const node = fakeNode({
    ...FULL,
    [E_TRACKS]: ok({ tracks: 1, freed: 2048 }),
    [E_PLAYLISTS]: ok({ deleted: true }),
    [E_RECORDINGS]: ok({ recordings: 1, freed_text: "1.4 GB freed" }),
  }, [E_TRACKS]);
  try {
    const p = page();
    await p.after();
    p.press("Empty bin");
    assertEquals(p.asked.map((a) => [a.title, a.text, a.ok]), [[
      "Empty the bin?",
      "Deletes for good: 1 track (2.0 kB), 1 playlist, 1 recording. This cannot be undone.",
      "Empty bin",
    ]]);
    assertEquals(requests(node), []);
    p.asked[0]!.yes();
    p.asked[0]!.yes(); // twice: once is run
    p.draw();
    assertEquals([p.held("Empty bin"), p.held("Restore “set”"), p.held("Purge “Live”")], [true, true, true]);
    Object.assign(node.answers, EMPTY);
    node.release(E_TRACKS);
    await p.after();
    assertEquals(requests(node), [[E_TRACKS, null], [E_PLAYLISTS, null], [E_RECORDINGS, null]]);
    assertEquals(p.said, ["Bin emptied: 1 track (2.0 kB freed), all playlists, 1 recording, 1.4 GB freed"]);
    assertEquals(p.reads.library, 1);
    assertEquals(p.shown().map((s) => s[0]), ["Tracks 00", "Playlists 00", "Recordings 00"]);
    assertEquals(p.bar(), []);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("bin: an Empty bin that fails for one kind says so and still empties the others", async () => {
  const node = fakeNode({
    ...FULL,
    "DELETE /api/bin/tracks": refused(500, { error: "disk", reason: "busy" }),
    "DELETE /api/bin": ok({ deleted: true }),
    "DELETE /api/recordings/bin?confirm=true": ok({ recordings: 1, freed_text: "" }),
  });
  try {
    const p = page();
    await p.after();
    p.press("Empty bin");
    p.asked[0]!.yes();
    await p.after();
    assertEquals(p.said, ["Bin emptied: all playlists, 1 recording. Couldn't empty tracks: The library is busy; try again in a moment."]);
    assertEquals(p.held("Empty bin"), false);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});
