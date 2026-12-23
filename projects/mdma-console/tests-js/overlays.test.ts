/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The confirm dialog on utsikt's overlay stack: the overlay layer's loop, run against an in-memory DOM
// and a schedule that draws when the test says so.
import { FakeDocument, FakeElement } from "./ui/dom.ts";
import { assertEquals } from "./fakeNode.ts";
import { type Ask, escape, INIT, overlaysLayer, type State, update } from "../static/js/overlays.ts";

/**
 * dom.ts's document with what a browser has and the focus code reads: the body, `isConnected` and
 * `closest` by id.
 */
class Browser extends FakeDocument {
  readonly body = new Page(this, "body");
  override createElement(tag: string): Page {
    return new Page(this, tag);
  }
  override createElementNS(namespace: string | null, tag: string): Page {
    return new Page(this, tag, namespace);
  }
}

class Page extends FakeElement {
  get isConnected(): boolean {
    return (this.doc as Browser).body.contains(this);
  }
  closest(selector: string): Page | null {
    const ids = selector.split(",").map((s) => s.slice(1));
    for (let at: FakeElement | null = this; at; at = at.parent) {
      if (ids.includes(at.getAttribute("id") ?? "")) return at as Page;
    }
    return null;
  }
}

function layer() {
  const doc = new Browser();
  const root = doc.createElement("div");
  const page = doc.createElement("div");
  doc.body.insertBefore(page, null);
  doc.body.insertBefore(root, null);
  const opener = doc.createElement("button");
  page.insertBefore(opener, null);
  const draws: (() => void)[] = [];
  const reported: unknown[] = [];
  const log: string[] = [];
  // core.js's menu, which Esc closes first.
  let menu = false;
  const first = () => {
    if (!menu) return false;
    menu = false;
    log.push("menu closed");
    return true;
  };
  const shim = overlaysLayer(root, { doc, body: doc.body, schedule: (d) => draws.push(d), report: (e) => reported.push(e), first });
  const draw = () => draws.splice(0).forEach((d) => d());
  // The page behind: the opener's own Esc handler, and one on the document as the player's.
  opener.addEventListener("keydown", (e) => log.push("page heard " + (e as KeyboardEvent).key));
  doc.addEventListener("keydown", (e) => log.push("document heard " + (e as KeyboardEvent).key));
  /** Esc, pressed where the focus is. */
  const esc = () => doc.press("Escape");
  /** A confirm asked from `opener` (default: the page's button), drawn. */
  const ask = (title: string, from: FakeElement | null = opener) => {
    if (from) from.focus();
    shim.ask({
      title,
      text: title + "?",
      ok: "OK " + title,
      destructive: true,
      yes: () => log.push("yes " + title),
      no: () => log.push("no " + title),
      back: from ? { opener: from as unknown as HTMLElement, home: null } : null,
    });
    draw();
  };
  const dialogs = () => root.all("div").filter((d) => d.getAttribute("role") === "alertdialog");
  const button = (text: string) => root.all("button").find((b) => b.text === text)!;
  const focused = () => (doc.activeElement instanceof FakeElement ? doc.activeElement.text : null);
  const openMenu = () => (menu = true);
  return { doc, root, opener, draw, ask, shim, esc, openMenu, log, dialogs, button, focused, reports: () => reported.map(String) };
}

const ASK: Ask = { title: "t", text: "x", ok: "OK", destructive: true, yes: () => {}, no: null, back: null };

Deno.test("overlays: a confirm is drawn as #confirm, an alertdialog with its title, text and buttons, Cancel focused", () => {
  const l = layer();
  l.ask("Clear");
  assertEquals(l.dialogs().map((d) => [d.getAttribute("id"), d.getAttribute("class"), d.getAttribute("aria-modal")]), [
    ["confirm", "confirm", "true"],
  ]);
  assertEquals(l.root.all("h3").map((e) => e.text), ["Clear"]);
  assertEquals(l.root.all("p").map((e) => e.text), ["Clear?"]);
  assertEquals(l.root.all("button").map((b) => [b.text, b.getAttribute("class")]), [
    ["Cancel", "btn ghost"],
    ["OK Clear", "btn danger"],
  ]);
  assertEquals(l.focused(), "Cancel");
  const d = l.dialogs()[0]!;
  assertEquals(l.root.all("h3")[0]!.getAttribute("id"), d.getAttribute("aria-labelledby"));
  assertEquals(l.root.all("p")[0]!.getAttribute("id"), d.getAttribute("aria-describedby"));
  assertEquals(l.reports(), []);
});

Deno.test("overlays: not destructive, OK has no warning colour", () => {
  const l = layer();
  l.shim.ask({ ...ASK, destructive: false });
  l.draw();
  assertEquals(l.button("OK").getAttribute("class"), "btn");
});

Deno.test("overlays: OK calls yes once and never no, closes and gives the focus back to the opener", () => {
  const l = layer();
  l.ask("Clear");
  l.button("OK Clear").click();
  assertEquals(l.log, ["yes Clear"]);
  assertEquals(l.doc.activeElement === l.opener, true);
  l.draw();
  assertEquals(l.dialogs().length, 0);
  l.esc(); // closed: nothing left to answer, so the page hears it
  assertEquals(l.log, ["yes Clear", "page heard Escape", "document heard Escape"]);
});

Deno.test("overlays: Cancel calls no once, closes and gives the focus back to the opener", () => {
  const l = layer();
  l.ask("Clear");
  l.button("Cancel").click();
  l.draw();
  assertEquals(l.log, ["no Clear"]);
  assertEquals(l.dialogs().length, 0);
  assertEquals(l.doc.activeElement === l.opener, true);
});

Deno.test("overlays: Esc calls no once, nothing behind sees it, and the focus goes back; with none open the page has it", () => {
  const l = layer();
  l.ask("Clear");
  const e = l.esc();
  l.draw();
  assertEquals(l.log, ["no Clear"]); // once: utsikt, at the document, never heard it either
  assertEquals(e.defaultPrevented, false);
  assertEquals(l.dialogs().length, 0);
  assertEquals(l.doc.activeElement === l.opener, true);
  l.esc();
  assertEquals(l.log, ["no Clear", "page heard Escape", "document heard Escape"]);
});

Deno.test("overlays: with a menu open over a confirm, Esc closes the menu only", () => {
  const l = layer();
  l.ask("Clear");
  l.openMenu();
  l.esc();
  l.draw();
  assertEquals(l.log, ["menu closed"]);
  assertEquals(l.dialogs().length, 1);
  l.esc();
  assertEquals(l.log, ["menu closed", "no Clear"]);
});

Deno.test("overlays: another key goes on to the page", () => {
  const l = layer();
  l.opener.focus();
  l.doc.press("k");
  assertEquals(l.log, ["page heard k", "document heard k"]);
});

Deno.test("overlays: an opener gone from the page gets no focus", () => {
  const l = layer();
  l.ask("Clear");
  l.opener.parent!.removeChild(l.opener);
  l.button("Cancel").click();
  l.draw();
  assertEquals(l.log, ["no Clear"]);
  assertEquals(l.doc.activeElement === l.opener, false);
});

Deno.test("overlays: Tab and Shift+Tab wrap inside the confirm", () => {
  const l = layer();
  l.ask("Clear");
  l.doc.press("Tab");
  assertEquals(l.focused(), "OK Clear");
  l.doc.press("Tab");
  assertEquals(l.focused(), "Cancel");
  l.doc.press("Tab", { shiftKey: true });
  assertEquals(l.focused(), "OK Clear");
});

Deno.test("overlays: a confirm over a confirm stacks; each is answered on its own, the top first", () => {
  const l = layer();
  l.ask("First");
  l.ask("Second", null); // asked while the first has the focus, e.g. by a plugin
  assertEquals(l.dialogs().length, 2);
  assertEquals(l.log, []);
  assertEquals(l.dialogs().map((d) => d.getAttribute("id")), [null, "confirm"]); // one #confirm: the top one
  assertEquals(l.focused(), "Cancel");
  assertEquals(l.dialogs()[1]!.contains(l.doc.activeElement), true);
  // The one under it gives nothing while the top one is open.
  l.dialogs()[0]!.all("button")[1]!.click();
  assertEquals(l.log, []);
  l.esc();
  l.draw();
  assertEquals(l.log, ["no Second"]); // only the top one, and nothing behind
  assertEquals(l.dialogs().map((d) => d.getAttribute("id")), ["confirm"]);
  assertEquals(l.dialogs()[0]!.contains(l.doc.activeElement), true);
  assertEquals(l.focused(), "Cancel");
  l.button("OK First").click();
  l.draw();
  assertEquals(l.log, ["no Second", "yes First"]);
  assertEquals(l.dialogs().length, 0);
  assertEquals(l.doc.activeElement === l.opener, true); // where the first came from
});

Deno.test("overlays: the top one's OK answers only it, and the focus goes to the one under it", () => {
  const l = layer();
  l.ask("First");
  l.ask("Second", null);
  l.button("OK Second").click();
  l.draw();
  assertEquals(l.log, ["yes Second"]);
  assertEquals(l.focused(), "Cancel");
  assertEquals(l.dialogs()[0]!.contains(l.doc.activeElement), true);
});

Deno.test("overlays: two asked before a draw stack too, the second on top with the focus", () => {
  const l = layer();
  l.opener.focus();
  l.shim.ask({ ...ASK, title: "First", ok: "OK First" });
  l.shim.ask({ ...ASK, title: "Second", ok: "OK Second" });
  l.draw();
  assertEquals(l.root.all("h3").map((e) => e.text), ["First", "Second"]);
  assertEquals(l.dialogs()[1]!.contains(l.doc.activeElement), true);
});

// update and escape are pure: callbacks come back as effects, and a close carries the overlay's id.

const asked = (s: State, ask: Ask) => update(s, { type: "asked", ask });

Deno.test("update: asking gives each confirm the next id, on top, and calls nothing", () => {
  let yes = 0;
  const one = asked(INIT, { ...ASK, yes: () => yes++ });
  const two = asked(one.state, { ...ASK, title: "u" });
  assertEquals(two.state.confirms.map((c) => [c.id, c.title]), [[0, "t"], [1, "u"]]);
  assertEquals(two.state.next, 2);
  assertEquals([one.effects.length, two.effects.length, yes], [0, 0, 0]);
});

Deno.test("update: an answer returns the callback as an effect, focus first when the last one closes", () => {
  const yes = () => "y";
  const no = () => "n";
  const back = { opener: null, home: null };
  const open = asked(INIT, { ...ASK, yes, no, back }).state;
  const ok = update(open, { type: "answered", id: 0, yes: true });
  assertEquals(ok.state.confirms.length, 0);
  assertEquals(ok.effects.map((e) => e.type), ["focus", "call"]);
  assertEquals(ok.effects[1]!.type === "call" && ok.effects[1].fn === yes, true);
  const cancel = update(open, { type: "answered", id: 0, yes: false });
  assertEquals(cancel.effects[1]!.type === "call" && cancel.effects[1].fn === no, true);
});

Deno.test("update: closing one over another leaves the focus to the stack; no `no` calls nothing", () => {
  const two = asked(asked(INIT, ASK).state, { ...ASK, back: { opener: null, home: null } }).state;
  const top = update(two, { type: "answered", id: 1, yes: false });
  assertEquals(top.state.confirms.map((c) => c.id), [0]);
  assertEquals(top.effects, []);
});

Deno.test("update: a confirm over a confirm returns the focus where the first came from", () => {
  const first = { opener: null, home: () => null };
  const two = asked(asked(INIT, { ...ASK, back: first }).state, { ...ASK, back: { opener: null, home: null } }).state;
  assertEquals(two.confirms[1]!.back === first, true);
});

Deno.test("update: a stale close, for an id already closed or never opened, does nothing", () => {
  const open = asked(INIT, ASK).state;
  const closed = update(open, { type: "answered", id: 0, yes: true }).state;
  for (const s of [open, closed]) {
    const again = update(s, { type: "answered", id: 7, yes: true });
    assertEquals(again.state === s, true);
    assertEquals(again.effects, []);
  }
  assertEquals(update(closed, { type: "answered", id: 0, yes: false }).effects, []);
});

Deno.test("escape: answers the top confirm no; with none open, nothing", () => {
  assertEquals(escape(INIT), null);
  const two = asked(asked(INIT, ASK).state, ASK).state;
  assertEquals(escape(two), { type: "answered", id: 1, yes: false });
  const one = update(two, escape(two)!).state;
  assertEquals(escape(one), { type: "answered", id: 0, yes: false });
});
