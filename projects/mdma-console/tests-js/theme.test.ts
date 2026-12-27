/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Settings > Theme on utsikt: the page's loop, run against an in-memory DOM, an apply and a store kept in
// lists and a schedule that draws when the test says so.
import { FakeDocument, type FakeElement } from "./ui/dom.ts";
import { assertEquals } from "./fakeNode.ts";
import { applyTheme, type State, type Theme, themePage, update } from "../static/js/theme.ts";
import { handFrames } from "./handFrames.ts";

function page(current: Theme = "dark") {
  const doc = new FakeDocument();
  const body = doc.createElement("div");
  doc.createElement("div").insertBefore(body, null);
  const draws: (() => void)[] = [];
  const applied: string[] = [];
  const stored: string[] = [];
  const reported: unknown[] = [];
  themePage(body, {
    doc,
    frames: handFrames(doc, (draw) => draws.push(draw)),
    report: (error) => reported.push(error),
    current,
    apply: (theme) => applied.push(theme),
    store: (theme) => stored.push(theme),
  });
  const draw = () => draws.splice(0).forEach((d) => d());
  draw();
  const buttons = (): FakeElement[] => body.all("button");
  const button = (text: string) => buttons().find((b) => b.text === text)!;
  const pressed = () => buttons().filter((b) => b.getAttribute("aria-pressed") === "true").map((b) => b.text);
  /** What the loop caught being thrown, as text. A page that works reports nothing. */
  const reports = () => reported.map(String);
  return { doc, body, draw, applied, stored, buttons, button, pressed, reports };
}

Deno.test("theme: dark and light in a group, the current one pressed", () => {
  const p = page("light");
  const group = p.body.all("div")[0]!;
  assertEquals(group.getAttribute("class"), "seg");
  assertEquals(group.getAttribute("role"), "group");
  assertEquals(group.getAttribute("aria-label"), "Theme");
  assertEquals(p.buttons().map((b) => b.text), ["Dark", "Light"]);
  assertEquals(p.buttons().map((b) => b.getAttribute("aria-pressed")), ["false", "true"]);
  assertEquals(p.applied, []);
  assertEquals(p.stored, []);
  assertEquals(p.reports(), []);
});

Deno.test("theme: a press applies and stores the choice, moves the pressed state and keeps the focus", () => {
  const p = page();
  const light = p.button("Light");
  p.doc.activeElement = light;
  light.fire("click");
  p.draw();
  assertEquals(p.applied, ["light"]);
  assertEquals(p.stored, ["light"]);
  assertEquals(p.pressed(), ["Light"]);
  assertEquals(p.button("Light") === light, true);
  assertEquals(p.doc.activeElement === light, true);
  assertEquals(p.reports(), []);
});

Deno.test("theme: pressing the current one applies and stores nothing", () => {
  const p = page();
  p.button("Dark").fire("click");
  p.draw();
  assertEquals(p.applied, []);
  assertEquals(p.stored, []);
  assertEquals(p.pressed(), ["Dark"]);
});

Deno.test("theme: back to dark applies and stores it", () => {
  const p = page();
  p.button("Light").fire("click");
  p.button("Dark").fire("click");
  p.draw();
  assertEquals(p.applied, ["light", "dark"]);
  assertEquals(p.stored, ["light", "dark"]);
  assertEquals(p.pressed(), ["Dark"]);
});

/* ------------------------------------------------------------ applyTheme */

Deno.test("applyTheme: light marks the root, dark takes the mark away (dark is the default)", () => {
  const root = { dataset: {} as DOMStringMap };
  applyTheme(root, "light");
  assertEquals(root.dataset.theme, "light");
  applyTheme(root, "dark");
  assertEquals("theme" in root.dataset, false);
});

/* ------------------------------------------------------------ update, pure */

Deno.test("update: chosen gives the new current one, applies it and stores it", () => {
  const state: State = { current: "dark" };
  assertEquals(update(state, { type: "chosen", theme: "light" }), {
    state: { current: "light" },
    effects: [{ type: "apply", theme: "light" }, { type: "store", theme: "light" }],
  });
  assertEquals(update(state, { type: "chosen", theme: "dark" }), { state, effects: [] });
});
