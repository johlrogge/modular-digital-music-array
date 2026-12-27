/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Settings > Advanced on utsikt: the page, drawn on an in-memory DOM with a schedule that draws when the
// test says so.
import { FakeDocument } from "./ui/dom.ts";
import { assertEquals, markup } from "./fakeNode.ts";
import { advancedPage } from "../static/js/advanced.ts";
import { handFrames } from "./handFrames.ts";

function page() {
  const doc = new FakeDocument();
  const body = doc.createElement("div");
  doc.createElement("div").insertBefore(body, null);
  const draws: (() => void)[] = [];
  const reported: unknown[] = [];
  advancedPage(body, {
    doc,
    frames: handFrames(doc, (draw) => draws.push(draw)),
    report: (error) => reported.push(error),
  });
  const draw = () => draws.splice(0).forEach((d) => d());
  /** What the loop caught being thrown, as text. A page that works reports nothing. */
  const reports = () => reported.map(String);
  return { body, draw, reports };
}

Deno.test("advanced: once the schedule draws, the note says what the admin page does", () => {
  const p = page();
  assertEquals(p.body.children.length, 0);
  p.draw();
  assertEquals(markup(p.body), "div(div.section(p.sub a.btn(svg.i.sm(use))))");
  assertEquals(
    p.body.all("p")[0]!.text,
    "Service mode and rebooting the node. Music stops while the node restarts.",
  );
  assertEquals(p.reports(), []);
});

Deno.test("advanced: the link opens /admin, with the right arrow", () => {
  const p = page();
  p.draw();
  const link = p.body.all("a")[0]!;
  assertEquals(link.getAttribute("href"), "/admin");
  assertEquals(link.text, "Open the admin page");
  const svg = link.all("svg")[0]!;
  assertEquals(svg.namespaceURI, "http://www.w3.org/2000/svg");
  assertEquals(svg.all("use").map((u) => u.getAttribute("href")), ["#i-right"]);
  assertEquals(p.reports(), []);
});
