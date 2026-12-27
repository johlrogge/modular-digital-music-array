/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Settings > Add music, how lossless files are stored (ADR-074): the part's loop, run against an in-memory
// DOM, a stubbed fetch and a schedule that draws when the test says so.
import { FakeDocument, type FakeElement } from "./ui/dom.ts";
import { type Answer, assertEquals, fakeNode, settle } from "./fakeNode.ts";
import { losslessStoragePart } from "../static/js/losslessStorage.ts";
import { handFrames } from "./handFrames.ts";

const READ = "GET /api/settings/ingest";
const WRITE = "PUT /api/settings/ingest";
const keeps = (lossless_storage: string): Answer => ({ status: 200, body: { lossless_storage } });

function part() {
  const doc = new FakeDocument();
  const host = doc.createElement("div");
  const draws: (() => void)[] = [];
  const said: string[] = [];
  const reported: unknown[] = [];
  const stop = losslessStoragePart(host, {
    doc,
    frames: handFrames(doc, (draw) => draws.push(draw)),
    say: (text) => said.push(text),
    report: (error) => reported.push(error),
  });
  const draw = () => draws.splice(0).forEach((d) => d());
  const group = () => host.all("div").find((d) => d.getAttribute("role") === "group");
  const choices = (): FakeElement[] => group()?.all("button") ?? [];
  const choice = (text: string) => choices().find((b) => b.text === text)!;
  const pressed = () => choices().filter((b) => b.getAttribute("aria-pressed") === "true").map((b) => b.text);
  const after = async () => {
    await settle();
    draw();
  };
  return { host, draw, said, reports: () => reported.map(String), group, choices, choice, pressed, after, stop };
}

Deno.test("lossless storage: loading, then the node's choice pressed", async () => {
  const node = fakeNode({ [READ]: keeps("as_uploaded") }, [READ]);
  try {
    const p = part();
    p.draw();
    assertEquals(p.host.text, "Store lossless filesLoading…");
    node.release(READ);
    await p.after();
    assertEquals(p.group()!.getAttribute("aria-label"), "Store lossless files");
    assertEquals(p.choices().map((b) => b.text), ["As uploaded", "Compressed to FLAC"]);
    assertEquals(p.pressed(), ["As uploaded"]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("lossless storage: a choice is kept through the node and pressed once it answers", async () => {
  const node = fakeNode({ [READ]: keeps("as_uploaded"), [WRITE]: keeps("flac") }, [WRITE]);
  try {
    const p = part();
    await p.after();
    p.choice("Compressed to FLAC").fire("click");
    p.choice("Compressed to FLAC").fire("click"); // once is enough: nothing more is sent
    p.draw();
    // Until the node answers, what it keeps stays pressed, and the choices wait.
    assertEquals(p.pressed(), ["As uploaded"]);
    assertEquals(p.choices().map((b) => b.getAttribute("disabled")), ["disabled", "disabled"]);
    node.release(WRITE);
    await p.after();
    assertEquals(p.pressed(), ["Compressed to FLAC"]);
    assertEquals(p.choices().map((b) => b.getAttribute("disabled")), [null, null]);
    assertEquals(node.sent.filter((s) => s.method === "PUT"), [
      { path: "/api/settings/ingest", method: "PUT", body: { lossless_storage: "flac" } },
    ]);
    assertEquals(p.said, []);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("lossless storage: the choice it has already sends nothing", async () => {
  const node = fakeNode({ [READ]: keeps("flac"), [WRITE]: keeps("flac") });
  try {
    const p = part();
    await p.after();
    assertEquals(p.pressed(), ["Compressed to FLAC"]);
    p.choice("Compressed to FLAC").fire("click");
    await p.after();
    assertEquals(node.sent.map((s) => s.method), ["GET"]);
  } finally {
    node.restore();
  }
});

Deno.test("lossless storage: a refusal keeps what the node keeps and says why", async () => {
  const refused: Answer = { status: 502, body: { error: "the ingest settings cannot be written: disk full" } };
  const node = fakeNode({ [READ]: keeps("as_uploaded"), [WRITE]: refused });
  try {
    const p = part();
    await p.after();
    p.choice("Compressed to FLAC").fire("click");
    await p.after();
    assertEquals(p.pressed(), ["As uploaded"]);
    assertEquals(p.said.length, 1);
    assertEquals(p.said[0]!.startsWith("Couldn't store lossless files compressed to flac: "), true);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("lossless storage: a failed read says why, never a choice, and Try again reads again", async () => {
  const unreadable: Answer = { status: 502, body: { error: "the ingest settings are not valid" } };
  const node = fakeNode({ [READ]: unreadable });
  try {
    const p = part();
    await p.after();
    assertEquals(p.group(), undefined);
    assertEquals(p.host.text.startsWith("Store lossless filesCouldn't load how lossless files are stored"), true);
    node.answers[READ] = keeps("flac");
    p.host.all("button").find((b) => b.text === "Try again")!.fire("click");
    await p.after();
    assertEquals(p.pressed(), ["Compressed to FLAC"]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("lossless storage: an answer after the page is left does nothing", async () => {
  const node = fakeNode({ [READ]: keeps("as_uploaded") }, [READ]);
  try {
    const p = part();
    p.draw();
    p.stop();
    node.release(READ);
    await p.after();
    assertEquals(p.host.text, "");
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});
