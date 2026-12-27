/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Settings > Key notation on utsikt: the page's loop, run against an in-memory DOM, a store kept in a
// list and a schedule that draws when the test says so.
import { FakeDocument, type FakeElement } from "./ui/dom.ts";
import { assertEquals } from "./fakeNode.ts";
import type { KeyNotation } from "../static/js/core.js";
import { keyNotationPage, type State, update } from "../static/js/keyNotation.ts";
import { handFrames } from "./handFrames.ts";

function page(current: KeyNotation = "camelot") {
  const doc = new FakeDocument();
  const body = doc.createElement("div");
  doc.createElement("div").insertBefore(body, null);
  const draws: (() => void)[] = [];
  const stored: string[] = [];
  const reported: unknown[] = [];
  keyNotationPage(body, {
    doc,
    frames: handFrames(doc, (draw) => draws.push(draw)),
    report: (error) => reported.push(error),
    current,
    store: (notation) => stored.push(notation),
  });
  const draw = () => draws.splice(0).forEach((d) => d());
  draw();
  const buttons = (): FakeElement[] => body.all("button");
  const button = (text: string) => buttons().find((b) => b.text === text)!;
  const pressed = () => buttons().filter((b) => b.getAttribute("aria-pressed") === "true").map((b) => b.text);
  /** What the loop caught being thrown, as text. A page that works reports nothing. */
  const reports = () => reported.map(String);
  return { doc, body, draw, stored, buttons, button, pressed, reports };
}

Deno.test("key notation: the three notations in a group, the current one pressed", () => {
  const p = page();
  const group = p.body.all("div")[0]!;
  assertEquals(group.getAttribute("class"), "seg");
  assertEquals(group.getAttribute("role"), "group");
  assertEquals(group.getAttribute("aria-label"), "Key notation");
  assertEquals(p.buttons().map((b) => b.text), ["Musical", "Camelot", "Open Key"]);
  assertEquals(p.buttons().map((b) => b.getAttribute("aria-pressed")), ["false", "true", "false"]);
  assertEquals(p.stored, []);
  assertEquals(p.reports(), []);
});

Deno.test("key notation: a press stores the choice, moves the pressed state and keeps the focus", () => {
  const p = page();
  const open = p.button("Open Key");
  p.doc.activeElement = open;
  open.fire("click");
  p.draw();
  assertEquals(p.stored, ["open_key"]);
  assertEquals(p.pressed(), ["Open Key"]);
  assertEquals(p.button("Open Key") === open, true);
  assertEquals(p.doc.activeElement === open, true);
  assertEquals(p.reports(), []);
});

Deno.test("key notation: pressing the current one stores nothing", () => {
  const p = page();
  p.button("Camelot").fire("click");
  p.draw();
  assertEquals(p.stored, []);
  assertEquals(p.pressed(), ["Camelot"]);
});

Deno.test("key notation: each press of another one stores it", () => {
  const p = page("musical");
  p.button("Camelot").fire("click");
  p.button("Musical").fire("click");
  p.draw();
  assertEquals(p.stored, ["camelot", "musical"]);
  assertEquals(p.pressed(), ["Musical"]);
});

/* ------------------------------------------------------------ update, pure */

Deno.test("update: chosen gives the new current one and one store", () => {
  const state: State = { current: "musical" };
  assertEquals(update(state, { type: "chosen", notation: "open_key" }), {
    state: { current: "open_key" },
    effects: [{ type: "store", notation: "open_key" }],
  });
  assertEquals(update(state, { type: "chosen", notation: "musical" }), { state, effects: [] });
});
