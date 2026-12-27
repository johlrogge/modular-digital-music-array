/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Asking for a text in the page (askText.ts, out of core.js in #262 S5.8): a root with a text field in an
// empty slot, until it closes. Its opening (focused, its text selected, the opener expanded), Enter and
// the answer, Esc, leaving it empty, a text the pattern refuses, asking again, and the page leaving. On an
// in-memory page, its frames run when the test says.
import { Browser, type El } from "./fakeBrowser.ts";
import { assertEquals, settle } from "./fakeNode.ts";
import { frames } from "../static/js/ui/frame.ts";
import type { HostElement } from "../static/js/ui/reconcile.ts";
import { type Ask, askSlot, askTextIn, initOf, NAME_HINT, NAME_PATTERN, update } from "../static/js/askText.ts";

/** A page with an opener button and an empty slot; `ask(cfg)` asks in it. */
function page() {
  const doc = new Browser();
  const opener = doc.el("button", { "aria-expanded": "false" });
  const slot = doc.el("div");
  doc.body.append(opener, slot);
  const errors: unknown[] = [];
  const world = { doc, frames: frames((f) => doc.frame(f)), report: (e: unknown) => void errors.push(e) };
  const sent: string[] = [];
  /** Each submit's answer, in turn: true closes the field. */
  const answers: boolean[] = [];
  let release: (() => void) | null = null;
  const ask = (cfg: Partial<Ask> = {}) => {
    opener.focus();
    const stop = askTextIn(slot as unknown as HostElement, opener, {
      label: "Name",
      placeholder: "A name",
      submit: (text) => {
        sent.push(text);
        return answers.shift() ?? true;
      },
      ...cfg,
    }, world);
    doc.tick();
    return stop;
  };
  const field = () => slot.querySelector("input") as El | null;
  const drawn = () => doc.tick();
  return { doc, opener, slot, world, errors, sent, answers, ask, field, drawn, hold: (r: () => void) => (release = r), release: () => release?.() };
}

Deno.test("opening draws the field in the slot, focused with its text selected, and the opener says it is expanded", () => {
  const p = page();
  p.ask({ value: "Mix_1", hint: NAME_HINT, pattern: NAME_PATTERN });
  const f = p.field()!;
  assertEquals(
    [f.getAttribute("class"), f.getAttribute("aria-label"), f.getAttribute("placeholder"), f.getAttribute("title"), f.getAttribute("pattern"), f.getAttribute("autocomplete"), f.getAttribute("spellcheck"), f.value, f.selection, p.doc.activeElement === f, p.opener.getAttribute("aria-expanded")],
    ["newpl", "Name", "A name", NAME_HINT, NAME_PATTERN, "off", "false", "Mix_1", [0, 5], true, "true"],
  );
});

Deno.test("Enter sends the trimmed text; true closes the field, the opener not expanded, and the focus stays where it went", async () => {
  const p = page();
  p.ask();
  p.field()!.type("  Road trip ");
  p.doc.press("Enter");
  await settle();
  p.drawn();
  assertEquals([p.sent, p.field(), p.slot.children.length, p.opener.getAttribute("aria-expanded"), p.doc.activeElement === p.opener], [["Road trip"], null, 0, "false", false]);
});

Deno.test("an answer of false keeps the field and its text, and Enter can send again", async () => {
  const p = page();
  p.answers.push(false);
  p.ask();
  const f = p.field()!;
  f.type("Taken");
  p.doc.press("Enter");
  await settle();
  p.drawn();
  const kept = [p.field() === f, f.value, p.opener.getAttribute("aria-expanded")];
  p.doc.press("Enter");
  await settle();
  p.drawn();
  assertEquals([kept, p.sent, p.field()], [[true, "Taken", "true"], ["Taken", "Taken"], null]);
});

Deno.test("a second Enter while the text is out sends nothing, and leaving the field then keeps it open", async () => {
  const p = page();
  let answer: (done: boolean) => void = () => {};
  p.ask({ submit: (text) => (p.sent.push(text), new Promise<boolean>((r) => (answer = r))) });
  p.field()!.type("Slow");
  p.doc.press("Enter");
  p.doc.press("Enter");
  p.field()!.type("");
  p.field()!.blur();
  p.drawn();
  await settle();
  const open = p.field() !== null;
  answer(true);
  await settle();
  p.drawn();
  assertEquals([p.sent, open, p.field()], [["Slow"], true, null]);
});

Deno.test("Enter with nothing but spaces sends nothing", async () => {
  const p = page();
  p.ask();
  p.field()!.type("   ");
  p.doc.press("Enter");
  await settle();
  assertEquals([p.sent, p.field() !== null], [[], true]);
});

Deno.test("a text the pattern refuses is reported by the field and not sent", async () => {
  const p = page();
  p.ask({ pattern: NAME_PATTERN, hint: NAME_HINT });
  const f = p.field()!;
  f.type("Road trip");
  p.doc.press("Enter");
  await settle();
  p.drawn();
  const refused = [p.sent.length, f.validityReports, p.field() === f];
  f.type("Road_trip");
  p.doc.press("Enter");
  await settle();
  assertEquals([refused, p.sent], [[0, 1, true], ["Road_trip"]]);
});

Deno.test("Esc closes the field, unsent, and gives the focus back to the opener; the page behind keeps no default", () => {
  const p = page();
  p.ask();
  p.field()!.type("Half");
  const esc = p.doc.press("Escape");
  p.drawn();
  assertEquals([p.sent, p.field(), p.doc.activeElement === p.opener, p.opener.getAttribute("aria-expanded"), esc.defaultPrevented], [[], null, true, "false", true]);
});

Deno.test("leaving the field empty closes it, the focus left where it went; leaving it with text keeps it", () => {
  const p = page();
  p.ask();
  p.field()!.type("Kept");
  p.field()!.blur();
  p.drawn();
  const kept = p.field() !== null;
  p.field()!.type("");
  p.field()!.blur();
  p.drawn();
  assertEquals([kept, p.field(), p.doc.activeElement === p.opener, p.opener.getAttribute("aria-expanded")], [true, null, false, "false"]);
});

Deno.test("asking again while the field is open focuses it and draws no second one", () => {
  const p = page();
  p.ask();
  const f = p.field()!;
  f.type("Some"); // the press on the opener takes the focus from it: an empty field would close
  p.ask();
  assertEquals([p.slot.querySelectorAll("input").length, p.field() === f, p.doc.activeElement === f], [1, true, true]);
});

Deno.test("`expanded` hears whether the field is open, and the opener's attribute is left to its root", () => {
  const p = page();
  const heard: boolean[] = [];
  p.ask({ expanded: (open) => heard.push(open) });
  p.doc.press("Escape");
  assertEquals([heard, p.opener.getAttribute("aria-expanded")], [[true, false], "false"]);
});

Deno.test("an ask slot closes its open ask when the page leaves: the field goes, unsent, and the opener is told", () => {
  const p = page();
  const host = p.doc.el("div");
  p.doc.body.append(host);
  let slot: HostElement | null = null;
  const stop = askSlot((s) => (slot = s))(host as unknown as HostElement)!;
  const heard: boolean[] = [];
  askTextIn(slot!, p.opener, { label: "Name", placeholder: "", submit: () => true, expanded: (open) => heard.push(open) }, p.world);
  p.drawn();
  const open = host.querySelector("input") !== null;
  stop();
  p.drawn();
  assertEquals([open, host.querySelector("input"), heard], [true, null, [true, false]]);
});

Deno.test("as data: Enter of an empty text, or while sending, sends nothing; leaving with text or while sending keeps the field", () => {
  const typed = update(initOf(), { type: "typed", value: "x" }).state;
  const sending = update(typed, { type: "enter" });
  assertEquals([
    update(initOf(), { type: "enter" }).effects,
    sending.effects,
    update(sending.state, { type: "enter" }).effects,
    update(typed, { type: "left" }).effects,
    update({ value: "", sending: true }, { type: "left" }).effects,
    update(initOf(), { type: "left" }).effects,
    update(sending.state, { type: "kept" }).state,
  ], [[], [{ type: "send", text: "x" }], [], [], [], [{ type: "close", refocus: false }], { value: "x", sending: false }]);
});
