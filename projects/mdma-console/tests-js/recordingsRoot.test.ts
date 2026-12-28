/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The Recordings page's root on utsikt (#262 S5.6): the saves being watched, the list, Edit, Export with its
// progress, Delete with Undo and Play, run against an in-memory DOM, a stubbed fetch, timers that run when
// the test says so and a schedule that draws when the test says so.
import { FakeDocument, type FakeElement } from "./ui/dom.ts";
import { type Answer, assertEquals, clock, fakeNode, settle } from "./fakeNode.ts";
import { type Action, initial, recordingsRoot, type State, update } from "../static/js/recordings.ts";
import { handFrames } from "./handFrames.ts";
import type { ApiRecording } from "../types/api.d.ts";

const ok = (body: unknown): Answer => ({ status: 200, body });

const LIST = "GET /api/recordings";
const PENDING = "GET /api/recordings/pending";
const PRESETS = "GET /api/recordings/presets";
const R1 = "1b2c3d4e-0000-4000-8000-000000000001";
const R2 = "1b2c3d4e-0000-4000-8000-000000000002";

const part = { name: "ZOOM0001.WAV", duration: "1:00:00", format: "FLAC", size: "1.4 GB", duration_ms: 3_600_000 };
const rec = (id: string, title: string | null, extra: Partial<ApiRecording> = {}): ApiRecording =>
  ({
    id,
    short_id: id.slice(0, 8),
    name: title ?? "2026-03-14", // the console names an untitled recording by its date
    title,
    artist: "DJ Roger",
    genre: null,
    description: null,
    recorded: "2026-03-14",
    length: "1h30m",
    parts: [part],
    device: "DR-40X",
    cut_short: false,
    state: "active",
    cover_url: null,
    ...extra,
  }) as unknown as ApiRecording;

const FRIDAY = rec(R1, "Friday night");
const SATURDAY = rec(R2, "Saturday");
const saving = (session: string) => ({ session, state: "saving", started_at: null });

const OPTIONS = {
  presets: [
    { key: "share", label: "Share (FLAC, 48 kHz, 24-bit)", format: {}, normalize: "peak:-1" },
    { key: "mp3", label: "MP3 (320 kbit/s)", format: {}, normalize: "peak:-0.3" },
  ],
  levels: [{ value: "peak:-0.3", label: "Raise peak to -0.3 dBFS" }, { value: "peak:-1", label: "Raise peak to -1 dBFS" }, { value: "none", label: "As recorded" }],
};
const STATUS_URL = "/api/recordings/" + R1 + "/export";
const render = (state: string, extra: Record<string, unknown> = {}) => ({
  state,
  phase: null,
  percent: null,
  eta_seconds: null,
  text: null,
  finished: null,
  failed: null,
  download_name: null,
  preset: "share",
  normalize: "peak:-1",
  status_url: STATUS_URL,
  download_url: null,
  ...extra,
});

/** One toast the page said, with the label of its action when it has one. */
interface Said {
  text: string;
  act?: () => unknown;
}

function page(answers: Record<string, Answer>, held: string[] = []) {
  const node = fakeNode(answers, held);
  const doc = new FakeDocument();
  const host = doc.createElement("div");
  const draws: (() => void)[] = [];
  const said: Said[] = [];
  const played: string[] = [];
  const reported: unknown[] = [];
  const time = clock();
  const root = recordingsRoot(host, {
    doc,
    frames: handFrames(doc, (draw) => draws.push(draw)),
    say: (text, act) => void said.push({ text, act: typeof act === "function" ? act as () => unknown : undefined }),
    report: (error) => reported.push(error),
    play: (r) => played.push(r.id),
    env: time.env,
  });
  const draw = () => draws.splice(0).forEach((d) => d());
  const rowOf = (title: string) => host.all("div").find((d) => d.getAttribute("class") === "bin-row rec-row" && d.all("span")[0]?.text.startsWith(title));
  const button = (title: string, label: string): FakeElement => {
    const b = rowOf(title)?.all("button").find((b) => b.text === label);
    if (!b) throw new Error("no " + label + " on " + title);
    return b;
  };
  return {
    node,
    doc,
    host,
    root,
    draw,
    time,
    said,
    played,
    /** Settles and draws. */
    after: async () => {
      await settle();
      draw();
    },
    rowOf,
    button,
    press: (title: string, label: string) => button(title, label).click(),
    /** What a user does: press Enter in the edit form, or Save. */
    submit: () => doc.dispatch(host.all("form")[0]!, "submit"),
    /** The saving rows' and the list's rows' titles and lines, then any note. */
    shown: () => {
      const [savingBox, body] = host.children as FakeElement[];
      const rows = (box: FakeElement) => box.all("span").filter((s) => s.getAttribute("class") === "ttl keep-small").map((s) => s.text);
      const notes = body.all("div").filter((d) => d.getAttribute("class") === "empty").map((d) => d.text);
      return { saving: [...rows(savingBox), ...savingBox.all("div").filter((d) => d.getAttribute("class") === "idle-note").map((d) => d.text)], head: body.all("h2").map((h) => h.text), rows: rows(body), notes };
    },
    field: (name: string) => host.all(name === "description" ? "textarea" : "input").find((i) => i.getAttribute("name") === name),
    status: () => host.all("div").find((d) => d.getAttribute("role") === "status" && d.getAttribute("class") === "idle-note")?.text,
    exportButton: () => host.all("div").find((d) => d.getAttribute("class") === "rec-export")!.all("button").find((b) => b.text === "Export")!,
    gets: (key: string) => node.sent.filter((s) => s.method + " " + s.path === key).length,
    writes: () => node.sent.filter((s) => s.method !== "GET").map((s) => [s.method + " " + s.path, s.body]),
    reports: () => reported.map(String),
  };
}

/* ------------------------------------------------------------ the list */

Deno.test("recordings: Loading, then the head with the count and a row per recording with Play, Edit, Export and Delete", async () => {
  const p = page({ [LIST]: ok([FRIDAY, rec(R2, null)]), [PENDING]: ok([]) }, [LIST]);
  try {
    p.draw();
    assertEquals(p.shown().notes, ["Loading…"]);
    p.node.release(LIST);
    await p.after();
    assertEquals(p.shown(), {
      saving: [],
      head: ["Recordings 02"],
      rows: ["Friday nightDJ Roger · 2026-03-14 · 1h30m · 1 part · FLAC · 1.4 GB", "2026-03-14DJ Roger · 2026-03-14 · 1h30m · 1 part · FLAC · 1.4 GB"],
      notes: [],
    });
    assertEquals(p.rowOf("Friday")!.all("button").map((b) => [b.text, b.getAttribute("class"), b.getAttribute("aria-expanded")]), [
      ["Play", "btn", null],
      ["Edit", "btn", "false"],
      ["Export", "btn", "false"],
      ["Delete", "btn danger", null],
    ]);
    assertEquals(p.reports(), []);
  } finally {
    p.node.restore();
  }
});

Deno.test("recordings: an empty list says so; a failed one says why and Try again reads it again, Loading meanwhile", async () => {
  const p = page({ [LIST]: { status: 503, body: { error: "Gateway not available" } }, [PENDING]: ok([]) });
  try {
    await p.after();
    const body = (p.host.children as FakeElement[])[1];
    assertEquals(p.shown().notes[0].startsWith("Couldn't load the recordings"), true);
    p.node.answers[LIST] = ok([]);
    body.all("button").find((b) => b.text === "Try again")!.click();
    p.draw();
    assertEquals(p.shown().notes, ["Loading…"]);
    await p.after();
    assertEquals(p.shown().notes, ["No recordings yetRecordings imported from a recorder's card show up here."]);
    assertEquals(p.gets(LIST), 2);
  } finally {
    p.node.restore();
  }
});

Deno.test("recordings: Play asks the node to play that recording", async () => {
  const p = page({ [LIST]: ok([FRIDAY]), [PENDING]: ok([]) });
  try {
    await p.after();
    p.press("Friday", "Play");
    assertEquals(p.played, [R1]);
  } finally {
    p.node.restore();
  }
});

/* ------------------------------------------------------------ the saves */

Deno.test("recordings: a save turns into a row, and the list is read again with the open edit and its typing kept", async () => {
  const p = page({ [LIST]: ok([FRIDAY]), [PENDING]: ok([saving("s1")]) });
  try {
    await p.after();
    assertEquals(p.shown().saving, []); // the saves are first asked for after a wait, as before
    await p.time.pass(5000);
    p.draw();
    assertEquals(p.shown().saving, ["Saving…Saving recording — this can take several minutes"]);
    p.press("Friday", "Edit");
    p.draw();
    const title = p.field("title")!;
    title.type("Friday night, edited");
    p.draw();
    // Asked again: still saving, so nothing else is read.
    await p.time.pass(5000);
    p.draw();
    assertEquals(p.gets(LIST), 1);
    // The save is done: it left the pending list, and the list now has it.
    p.node.answers[PENDING] = ok([]);
    p.node.answers[LIST] = ok([SATURDAY, FRIDAY]);
    await p.time.pass(5000);
    p.draw();
    assertEquals(p.gets(LIST), 2);
    assertEquals(p.shown().saving, []);
    assertEquals(p.shown().rows.map((r) => r.split("DJ")[0]), ["Saturday", "Friday night"]);
    // The edit is open still, the same field with the same text and the focus.
    assertEquals([p.field("title") === title, title.value, p.doc.activeElement === title], [true, "Friday night, edited", true]);
    // The watch ended with the last save: nothing is asked any more.
    assertEquals(p.time.waiting(), 0);
  } finally {
    p.node.restore();
  }
});

Deno.test("recordings: recordingEnded watches the saves again, and a session saved before the first look still reads the list", async () => {
  const p = page({ [LIST]: ok([FRIDAY]), [PENDING]: ok([]) });
  try {
    await p.after();
    await p.time.pass(5000);
    assertEquals([p.gets(PENDING), p.time.waiting()], [1, 0]); // nothing being saved: the watch ended
    p.node.answers[LIST] = ok([SATURDAY, FRIDAY]);
    p.root.dispatch({ type: "ended", session: "s9" });
    await p.time.pass(5000);
    p.draw();
    assertEquals([p.gets(PENDING), p.gets(LIST)], [2, 2]);
    assertEquals(p.shown().rows.length, 2);
  } finally {
    p.node.restore();
  }
});

Deno.test("recordings: when the saves can't be asked for, the page says so above the list", async () => {
  const p = page({ [LIST]: ok([FRIDAY]), [PENDING]: { status: 500, body: { error: "boom" } } });
  try {
    await p.after();
    for (let i = 0; i < 5; i++) await p.time.pass(5000);
    p.draw();
    assertEquals(p.shown().saving, ["Couldn't check whether a recording is still being saved."]);
  } finally {
    p.node.restore();
  }
});

/* ------------------------------------------------------------ edit */

Deno.test("recordings: Edit opens the form focused on the title, with the parts; Edit again closes it", async () => {
  const p = page({ [LIST]: ok([FRIDAY]), [PENDING]: ok([]) });
  try {
    await p.after();
    p.press("Friday", "Edit");
    p.draw();
    const fields = ["title", "artist", "genre", "description"].map((n) => p.field(n)!.value);
    assertEquals(fields, ["Friday night", "DJ Roger", "", ""]);
    assertEquals(p.doc.activeElement === p.field("title"), true);
    assertEquals(p.button("Friday", "Edit").getAttribute("aria-expanded"), "true");
    assertEquals(p.host.all("label").map((l) => [l.text, l.getAttribute("for")]), [
      ["Title", "rec-title-" + R1],
      ["Artist", "rec-artist-" + R1],
      ["Genre", "rec-genre-" + R1],
      ["Description", "rec-description-" + R1],
      ["Cover", "rec-cover-" + R1],
    ]);
    const note = p.host.all("form")[0].all("div").find((d) => d.getAttribute("class") === "idle-note")!;
    assertEquals(note.text, "ZOOM0001.WAV · 1:00:00 · FLAC · 1.4 GB");
    p.press("Friday", "Edit");
    p.draw();
    assertEquals(p.host.all("form").length, 0);
  } finally {
    p.node.restore();
  }
});

Deno.test("recordings: Save sends only what changed, the row becomes the node's answer and the form closes", async () => {
  const p = page({ [LIST]: ok([FRIDAY]), [PENDING]: ok([]), ["PATCH /api/recordings/" + R1]: ok(rec(R1, "Late Friday", { genre: "House" })) }, ["PATCH /api/recordings/" + R1]);
  try {
    await p.after();
    p.press("Friday", "Edit");
    p.draw();
    p.field("title")!.type("Late Friday");
    p.field("genre")!.type("House");
    p.draw();
    p.submit();
    p.draw();
    // Held while it is out: a second Save sends nothing.
    const save = p.host.all("form")[0].all("button")[0];
    assertEquals(save.getAttribute("disabled"), "disabled");
    p.submit();
    p.node.answers[LIST] = ok([rec(R1, "Late Friday", { genre: "House" })]); // the node's list after the save
    p.node.release("PATCH /api/recordings/" + R1);
    await p.after();
    assertEquals(p.writes(), [["PATCH /api/recordings/" + R1, { title: "Late Friday", genre: "House" }]]);
    assertEquals(p.said.map((s) => s.text), ["Saved"]);
    assertEquals([p.host.all("form").length, p.shown().rows[0].startsWith("Late Friday")], [0, true]);
  } finally {
    p.node.restore();
  }
});

Deno.test("recordings: an emptied field is said, not sent; nothing changed says so; a failed save keeps the form", async () => {
  const p = page({ [LIST]: ok([FRIDAY]), [PENDING]: ok([]), ["PATCH /api/recordings/" + R1]: { status: 500, body: { error: "disk full" } } });
  try {
    await p.after();
    p.press("Friday", "Edit");
    p.draw();
    const submit = () => p.submit();
    submit();
    p.field("artist")!.type("");
    p.draw();
    submit();
    p.field("genre")!.type("House");
    p.draw();
    submit();
    await p.after();
    assertEquals(p.said.map((s) => s.text), [
      "Nothing to save",
      "The node can't clear artist, only replace it.",
      "Couldn't save: disk full",
    ]);
    assertEquals([p.host.all("form").length, p.field("genre")!.value, p.host.all("form")[0].all("button")[0].getAttribute("disabled")], [1, "House", null]);
  } finally {
    p.node.restore();
  }
});

Deno.test("recordings: a cover is set as soon as it is chosen; the row shows it and the form stays", async () => {
  const COVER = "PUT /api/recordings/" + R1 + "/cover";
  const p = page({ [LIST]: ok([FRIDAY]), [PENDING]: ok([]), [COVER]: ok(rec(R1, "Friday night", { cover_url: "/covers/new" })) });
  try {
    await p.after();
    p.press("Friday", "Edit");
    p.draw();
    p.field("title")!.type("Typed");
    p.draw();
    p.node.answers[LIST] = ok([rec(R1, "Friday night", { cover_url: "/covers/new" })]); // the node's list after the cover
    const file = { name: "cover.jpg" } as unknown as File;
    const input = p.field("cover")!;
    Object.defineProperty(input, "files", { value: [file], configurable: true });
    input.fire("change");
    await p.after();
    assertEquals(p.node.sent.filter((s) => s.method === "PUT").map((s) => s.path), ["/api/recordings/" + R1 + "/cover"]);
    assertEquals(p.said.map((s) => s.text), ["Cover set"]);
    assertEquals(p.rowOf("Friday")!.all("img").map((i) => i.getAttribute("src")), ["/covers/new"]);
    // The form is open with what was typed; the file field is a new one, with no file chosen.
    assertEquals([p.field("title")!.value, p.field("cover") === input], ["Typed", false]);
  } finally {
    p.node.restore();
  }
});

/* ------------------------------------------------------------ export */

Deno.test("recordings: Export reads the presets once, starts on share with its level, and the level follows the preset until one is picked", async () => {
  const p = page({ [LIST]: ok([FRIDAY, SATURDAY]), [PENDING]: ok([]), [PRESETS]: ok(OPTIONS) }, [PRESETS]);
  try {
    await p.after();
    p.press("Friday", "Export");
    p.draw();
    assertEquals(p.exportButton().getAttribute("disabled"), "disabled"); // the presets have not come
    p.node.release(PRESETS);
    await p.after();
    const pressed = (label: string) => p.host.all("div").find((d) => d.getAttribute("aria-label") === label)!.all("button").filter((b) => b.getAttribute("aria-pressed") === "true").map((b) => b.text);
    assertEquals([pressed("Preset"), pressed("Level"), p.exportButton().getAttribute("disabled")], [["Share (FLAC, 48 kHz, 24-bit)"], ["Raise peak to -1 dBFS"], null]);
    const pick = (label: string, text: string) => p.host.all("div").find((d) => d.getAttribute("aria-label") === label)!.all("button").find((b) => b.text === text)!.click();
    pick("Preset", "MP3 (320 kbit/s)");
    p.draw();
    assertEquals(pressed("Level"), ["Raise peak to -0.3 dBFS"]);
    pick("Level", "As recorded");
    pick("Preset", "Share (FLAC, 48 kHz, 24-bit)");
    p.draw();
    assertEquals([pressed("Preset"), pressed("Level")], [["Share (FLAC, 48 kHz, 24-bit)"], ["As recorded"]]);
    // Another row's export asks for nothing more.
    p.press("Saturday", "Export");
    await p.after();
    assertEquals(p.gets(PRESETS), 1);
  } finally {
    p.node.restore();
  }
});

Deno.test("recordings: an export's progress, held Export while it runs, then the download", async () => {
  const START = "POST /api/recordings/" + R1 + "/export";
  const p = page({ [LIST]: ok([FRIDAY]), [PENDING]: ok([]), [PRESETS]: ok(OPTIONS), [START]: ok(render("running", { text: "decoding" })) });
  try {
    await p.after();
    await p.time.pass(5000); // nothing being saved: the saves' watch ends
    p.press("Friday", "Export");
    await p.after();
    p.exportButton().click();
    p.draw();
    assertEquals(p.exportButton().getAttribute("disabled"), "disabled"); // out
    await p.after();
    assertEquals([p.status(), p.exportButton().getAttribute("disabled")], ["decoding", "disabled"]);
    assertEquals(p.writes(), [[START, { preset: "share", normalize: "peak:-1" }]]);
    p.node.answers["GET " + STATUS_URL] = ok(render("running", { text: "mastering 41%" }));
    await p.time.pass(1000);
    p.draw();
    assertEquals(p.status(), "mastering 41%");
    p.node.answers["GET " + STATUS_URL] = ok(render("finished", { finished: "Gain applied: +2.1 dB", download_url: "/dl/friday.flac", download_name: "friday.flac" }));
    await p.time.pass(1000);
    p.draw();
    assertEquals(p.status(), "Gain applied: +2.1 dBDownload friday.flac");
    const link = p.host.all("a").find((a) => a.text === "Download friday.flac")!;
    assertEquals([link.getAttribute("href"), link.getAttribute("class"), p.exportButton().getAttribute("disabled")], ["/dl/friday.flac", "btn", null]);
    assertEquals(p.time.waiting(), 0);
  } finally {
    p.node.restore();
  }
});

Deno.test("recordings: an export goes on through a list read again by a save, and stops when its panel closes", async () => {
  const START = "POST /api/recordings/" + R1 + "/export";
  const p = page({ [LIST]: ok([FRIDAY]), [PENDING]: ok([saving("s1")]), [PRESETS]: ok(OPTIONS), [START]: ok(render("running", { text: "decoding" })) });
  try {
    await p.after();
    await p.time.pass(5000); // s1 is being saved
    p.draw();
    p.press("Friday", "Export");
    await p.after();
    p.exportButton().click();
    await p.after();
    p.node.answers["GET " + STATUS_URL] = ok(render("running", { text: "mastering 60%" }));
    p.node.answers[PENDING] = ok([]);
    p.node.answers[LIST] = ok([SATURDAY, FRIDAY]);
    await p.time.pass(1000);
    p.draw();
    assertEquals([p.gets(LIST), p.status()], [1, "mastering 60%"]);
    await p.time.pass(4000); // the saves' ask: s1 is a recording now
    p.draw();
    assertEquals([p.gets(LIST), p.shown().rows.length, p.status()], [2, 2, "mastering 60%"]);
    // Closed: the follow stops, and nothing is asked again.
    p.press("Friday", "Export");
    p.draw();
    const asked = p.gets("GET " + STATUS_URL);
    await p.time.pass(5000);
    assertEquals([p.gets("GET " + STATUS_URL), p.time.waiting()], [asked, 0]);
  } finally {
    p.node.restore();
  }
});

Deno.test("recordings: a refused export says the node's reason; presets that fail say why and are asked again on the next Export", async () => {
  const START = "POST /api/recordings/" + R1 + "/export";
  const p = page({ [LIST]: ok([FRIDAY]), [PENDING]: ok([]), [PRESETS]: { status: 503, body: { error: "Gateway not available" } }, [START]: { status: 409, body: { error: "busy", reason: "job_running" } } });
  try {
    await p.after();
    p.press("Friday", "Export");
    await p.after();
    assertEquals([p.status()!.startsWith("Couldn't load the presets"), p.exportButton().getAttribute("disabled")], [true, "disabled"]);
    p.node.answers[PRESETS] = ok(OPTIONS);
    p.press("Friday", "Export"); // closes
    p.press("Friday", "Export"); // opens, and asks again
    await p.after();
    assertEquals(p.gets(PRESETS), 2);
    p.exportButton().click();
    await p.after();
    assertEquals([p.status(), p.exportButton().getAttribute("disabled")], ["The node is busy with an import, an export or a purge. Try again when it is done.", null]);
  } finally {
    p.node.restore();
  }
});

/* ------------------------------------------------------------ delete */

Deno.test("recordings: Delete bins the recording and reads the list again; Undo restores it and reads it again", async () => {
  const DEL = "DELETE /api/recordings/" + R1;
  const RESTORE = "POST /api/recordings/" + R1 + "/restore";
  const p = page({ [LIST]: ok([FRIDAY]), [PENDING]: ok([]), [DEL]: ok(FRIDAY), [RESTORE]: ok(FRIDAY) });
  try {
    await p.after();
    p.node.answers[LIST] = ok([]);
    p.press("Friday", "Delete");
    await p.after();
    assertEquals([p.gets(LIST), p.shown().notes.length, p.said.map((s) => s.text)], [2, 1, ["“Friday night” moved to the bin"]]);
    p.node.answers[LIST] = ok([FRIDAY]);
    await p.said[0].act!();
    await p.after();
    assertEquals([p.gets(LIST), p.shown().rows.length, p.said.map((s) => s.text).at(-1)], [3, 1, "Restored “Friday night”"]);
    assertEquals(p.writes().map((w) => w[0]), [DEL, RESTORE]);
  } finally {
    p.node.restore();
  }
});

Deno.test("recordings: an export closed while its start is out starts no follow, and a reopened panel shows none of its lines", async () => {
  const START = "POST /api/recordings/" + R1 + "/export";
  for (const close of ["Export", "Edit"]) {
    const p = page({ [LIST]: ok([FRIDAY]), [PENDING]: ok([]), [PRESETS]: ok(OPTIONS), [START]: ok(render("running", { text: "decoding" })) }, [START]);
    try {
      await p.after();
      await p.time.pass(5000); // nothing being saved: the saves' watch ends
      p.press("Friday", "Export");
      await p.after();
      p.exportButton().click();
      await p.after();
      p.press("Friday", close); // closes the export panel while the start is held
      p.draw();
      if (close === "Edit") p.press("Friday", "Edit");
      p.press("Friday", "Export"); // reopened
      p.draw();
      p.node.release(START);
      await p.after();
      p.node.answers["GET " + STATUS_URL] = ok(render("running", { text: "mastering 41%" }));
      await p.time.pass(5000);
      p.draw();
      assertEquals([close, p.gets("GET " + STATUS_URL), p.time.waiting(), p.status(), p.exportButton().getAttribute("disabled")], [close, 0, 0, "", null]);
    } finally {
      p.node.restore();
    }
  }
});

Deno.test("recordings: Save reads the list again, so a read asked before it and answered after can't put the old row back", async () => {
  const PATCH = "PATCH /api/recordings/" + R1;
  const p = page({ [LIST]: ok([FRIDAY]), [PENDING]: ok([]), [PATCH]: ok(rec(R1, "Late Friday")) });
  try {
    await p.after();
    p.press("Friday", "Edit");
    p.draw();
    p.field("title")!.type("Late Friday");
    p.node.answers[LIST] = ok([rec(R1, "Late Friday")]);
    p.submit();
    await p.after();
    assertEquals([p.gets(LIST), p.shown().rows[0].startsWith("Late Friday")], [2, true]);
  } finally {
    p.node.restore();
  }
  // The same, as data: the read out before the save (at 1) answers after it with the old row, and is dropped.
  const go = (s: State, a: Action) => update(s, a).state;
  let s = go(initial().state, { type: "read", at: 0, list: [FRIDAY] });
  s = go(s, { type: "reload" });
  const saved = update(s, { type: "saved", id: R1, rec: rec(R1, "Late Friday") });
  assertEquals(saved.effects, [{ type: "load", at: 2 }]);
  const stale = go(saved.state, { type: "read", at: 1, list: [FRIDAY] });
  assertEquals(stale.listing, saved.state.listing);
  const fresh = go(stale, { type: "read", at: 2, list: [rec(R1, "Late Friday")] }).listing;
  assertEquals(fresh.kind === "ready" ? fresh.list[0].title : null, "Late Friday");
});

/* ------------------------------------------------------------ the stop */

Deno.test("recordings: the stop ends the watch and the follows, draws nothing, and a later answer does nothing", async () => {
  const START = "POST /api/recordings/" + R1 + "/export";
  const p = page({ [LIST]: ok([FRIDAY]), [PENDING]: ok([saving("s1")]), [PRESETS]: ok(OPTIONS), [START]: ok(render("running", { text: "decoding" })) });
  try {
    await p.after();
    p.press("Friday", "Export");
    await p.after();
    p.exportButton().click();
    await p.after();
    assertEquals(p.time.waiting(), 2); // the saves' ask and the export's
    p.root.stop();
    assertEquals([p.time.waiting(), p.host.children.length], [0, 0]);
    p.root.dispatch({ type: "reload" });
    await p.after();
    assertEquals([p.gets(LIST), p.host.children.length, p.reports()], [1, 0, []]);
  } finally {
    p.node.restore();
  }
});

/* ------------------------------------------------------------ update, as data */

Deno.test("recordings update: an older read is dropped; a row that went takes its panel and stops its follow", () => {
  const step = (s: State, ...as: Action[]) => as.reduce((st, a) => update(st.state, a), { state: s, effects: [] as unknown[] } as ReturnType<typeof update>);
  const s0 = initial().state;
  const read = step(s0, { type: "read", at: 0, list: [FRIDAY, SATURDAY] }, { type: "options", offered: OPTIONS as never }, { type: "exportPressed", id: R1 }, { type: "editPressed", id: R2 });
  assertEquals(Object.keys(read.state.panels), [R1, R2]);
  const reloading = update(read.state, { type: "reload" });
  assertEquals(reloading.effects, [{ type: "load", at: 1 }]);
  assertEquals(update(reloading.state, { type: "read", at: 0, list: [] }).state, reloading.state);
  const after = update(reloading.state, { type: "read", at: 1, list: [SATURDAY] });
  assertEquals([Object.keys(after.state.panels), after.effects], [[R2], [{ type: "unfollow", ids: [R1] }]]);
  // A job line for a panel no longer open changes nothing.
  assertEquals(update(after.state, { type: "exportShown", id: R1, view: { kind: "progress", text: "x" } }).state, after.state);
  // Edit in place of an export stops its follow.
  assertEquals(update(read.state, { type: "editPressed", id: R1 }).effects, [{ type: "unfollow", ids: [R1] }]);
});
