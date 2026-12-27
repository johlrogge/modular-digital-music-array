/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// fakeBrowser.ts's page behaves as a browser's where the console's code relies on it.
import { Browser, install } from "./fakeBrowser.ts";
import { assertEquals } from "./fakeNode.ts";

Deno.test("fakeBrowser: a button made disabled can't take the focus, and takes it once enabled again", () => {
  const doc = new Browser();
  const button = doc.el("button");
  doc.body.append(button);
  button.disabled = true; // as lists.js's holding() does
  button.focus();
  assertEquals([button.disabled, button.hasAttribute("disabled"), doc.activeElement === button], [true, true, false]);
  button.disabled = false;
  button.focus();
  assertEquals([button.disabled, button.hasAttribute("disabled"), doc.activeElement === button], [false, false, true]);
});

Deno.test("fakeBrowser: a computed custom property is the element's own, else inherited, else empty", () => {
  const doc = new Browser();
  install(doc);
  const leaf = doc.el("span");
  const own = doc.el("i");
  const top = doc.el("div", {}, doc.el("p", {}, leaf), own);
  doc.body.append(top);
  top.style.setProperty("--ed-cursor", "#123456");
  own.style.setProperty("--ed-cursor", "red");
  const read = (e: typeof leaf, name: string) => getComputedStyle(e as unknown as Element).getPropertyValue(name);
  assertEquals([read(leaf, "--ed-cursor"), read(own, "--ed-cursor"), read(leaf, "--ed-playhead"), getComputedStyle(leaf as unknown as Element).display], ["#123456", "red", "", "block"]);
});

Deno.test("fakeBrowser: `>` takes children only, a space any descendant", () => {
  const doc = new Browser();
  const inner = doc.el("li", { class: "in" });
  const outer = doc.el("li", { class: "out" }, doc.el("div", {}, doc.el("ul", {}, inner)));
  doc.body.append(doc.el("ul", { class: "trows" }, outer));
  const classes = (selector: string) => doc.querySelectorAll(selector).map((e) => e.getAttribute("class"));
  assertEquals(
    [classes("ul.trows > li"), classes("ul.trows>li"), classes("ul.trows li"), classes("div > ul > li"), classes("ul.trows > div")],
    [["out"], ["out"], ["out", "in"], ["in"], []],
  );
});
