/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// fakeBrowser.ts's page behaves as a browser's where the console's code relies on it.
import { Browser } from "./fakeBrowser.ts";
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
