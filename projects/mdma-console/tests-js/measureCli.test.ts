/// <reference lib="deno.ns" />
// How every console measurement opens the console's page (measure/cli.ts openConsole): as a person
// has it, focused. A headless page has no focus of its own: there the page's focus and blur events
// never fire, a row focused never tells the list it is the Tab stop (trackRow.ts `focusin`), and the
// next draw that windows it away gives the focus to a row near it, scrolling the page back (#274: a
// library scroll sample ~60 ms, drawing the rows twice, against ~25 ms in a focused page).
import { assertEquals } from "./fakeNode.ts";
import type { Page } from "../measure/cdp.ts";
import { openConsole } from "../measure/cli.ts";

/** A page that records the commands sent, and answers `document.hasFocus()` with `focused`. */
function fakePage(focused: boolean): Page & { sent: string[] } {
  const sent: string[] = [];
  return {
    sent,
    send: (method, params) => {
      sent.push(method + (method === "Page.navigate" || method.startsWith("Emulation.") ? " " + JSON.stringify(params) : ""));
      return Promise.resolve({});
    },
    evaluate: <T>(expression: string) => Promise.resolve((expression === "document.hasFocus()" ? focused : true) as T),
  };
}

Deno.test("the console's page is opened focused, throttled as asked, with the gate before its own scripts", async () => {
  const page = fakePage(true);
  await openConsole(page, "http://node/#/queue", 4);
  assertEquals(page.sent, [
    'Emulation.setCPUThrottlingRate {"rate":4}',
    'Emulation.setFocusEmulationEnabled {"enabled":true}',
    "Page.enable",
    "Page.addScriptToEvaluateOnNewDocument",
    'Page.navigate {"url":"http://node/#/queue"}',
  ]);
  const plain = fakePage(true);
  await openConsole(plain, "http://node/#/library/tracks", 1);
  assertEquals(plain.sent.filter((s) => s.includes("Throttling")), []);
});

Deno.test("a page that loads without the focus is refused, not measured", async () => {
  let error = "";
  await openConsole(fakePage(false), "http://node/#/queue", 1).catch((e) => (error = String(e)));
  assertEquals(error.includes("the console's page has no focus"), true);
});
