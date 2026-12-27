/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The toast (toast.ts, out of core.js in #262 S5.8): the newest message with its buttons, hidden after
// 2.6 s, or 6 s with something to press; a press hides it and runs its action. On an in-memory page, its
// frames and its timers run when the test says.
import { Browser, type El } from "./fakeBrowser.ts";
import { assertEquals } from "./fakeNode.ts";
import { frames } from "../static/js/ui/frame.ts";
import type { HostElement } from "../static/js/ui/reconcile.ts";
import { INIT, startToast, update } from "../static/js/toast.ts";

/** A toast on its own page, with the timers it set: each is run by hand. */
function page() {
  const doc = new Browser();
  const host = doc.el("div", { id: "toast" });
  doc.body.append(host);
  const timers: { ms: number; fn: () => void }[] = [];
  const say = startToast(host as unknown as HostElement, {
    doc,
    frames: frames((f) => doc.frame(f)),
    report: (e) => {
      throw e;
    },
    later: (fn, ms) => void timers.push({ fn, ms }),
  });
  const drawn = () => doc.tick();
  const box = () => host.querySelector(".toast") as El;
  const shows = () => {
    drawn();
    const b = box();
    return {
      on: b.classList.contains("on"),
      warn: b.classList.contains("warn"),
      msg: b.querySelector("#toast-msg")!.textContent,
      buttons: b.querySelectorAll("button").map((x) => [x.getAttribute("id") ?? x.getAttribute("class"), x.textContent]),
    };
  };
  return { doc, host, say, timers, drawn, box, shows };
}

Deno.test("a plain message shows, as a status, and hides after 2.6 s", () => {
  const p = page();
  p.say("Saved");
  const shown = p.shows();
  assertEquals([shown, p.box().getAttribute("role"), p.timers.map((t) => t.ms)], [{ on: true, warn: false, msg: "Saved", buttons: [] }, "status", [2600]]);
  p.timers[0]!.fn();
  assertEquals(p.shows().on, false);
});

Deno.test("an action is a button, Undo unless told otherwise, and the toast stays 6 s", () => {
  const p = page();
  p.say("Removed", () => {});
  const undo = p.shows();
  p.say("Previewing", () => {}, "Back");
  assertEquals([undo.buttons, p.shows().buttons, p.timers.map((t) => t.ms)], [[["toast-act", "Undo"]], [["toast-act", "Back"]], [6000, 6000]]);
});

Deno.test("a press hides the toast, then runs its action, once", () => {
  const p = page();
  const ran: string[] = [];
  p.say("Removed", () => ran.push("undo"));
  p.drawn();
  const button = p.host.querySelector("#toast-act")!;
  button.click();
  const after = p.shows();
  button.click();
  assertEquals([after.on, ran], [false, ["undo"]]);
});

Deno.test("several actions are a button each, the first with the old id, the others `extra`; each runs its own", () => {
  const p = page();
  const ran: string[] = [];
  p.say("Added 2, skipped 1", [["Undo", () => ran.push("undo")], ["Add again", () => ran.push("again")]]);
  const shown = p.shows();
  p.host.querySelectorAll("button")[1]!.click();
  assertEquals([shown.buttons, ran], [[["toast-act", "Undo"], ["extra", "Add again"]], ["again"]]);
});

Deno.test("a warning is marked, and the next message is not", () => {
  const p = page();
  p.say("Stopped early", null, undefined, { warn: true });
  const warned = p.shows().warn;
  p.say("Done");
  assertEquals([warned, p.shows().warn], [true, false]);
});

Deno.test("a newer message's own timer hides it: the older one's does nothing", () => {
  const p = page();
  p.say("First");
  p.say("Second", () => {});
  p.timers[0]!.fn();
  const kept = p.shows();
  p.timers[1]!.fn();
  assertEquals([kept.on, kept.msg, p.shows().on], [true, "Second", false]);
});

Deno.test("the same words said twice are a new node in the live region, so they are heard twice", () => {
  const p = page();
  p.say("Nothing changed");
  p.drawn();
  const first = p.host.querySelector("#toast-msg");
  p.say("Nothing changed");
  p.drawn();
  assertEquals([p.host.querySelector("#toast-msg") === first, p.host.querySelectorAll("#toast-msg").length], [false, 1]);
});

Deno.test("as data: a press of an older message, or of a hidden one, does nothing", () => {
  const fn = () => {};
  const one = update(INIT, { type: "said", msg: "a", acts: [["Undo", fn]], warn: false }).state;
  const two = update(one, { type: "said", msg: "b", acts: [["Undo", fn]], warn: false }).state;
  const stale = update(two, { type: "pressed", seq: one.seq, at: 0 });
  const hidden = update(two, { type: "expired", seq: two.seq }).state;
  const late = update(hidden, { type: "pressed", seq: two.seq, at: 0 });
  assertEquals([stale.state === two, stale.effects, late.state === hidden, late.effects], [true, [], true, []]);
});
