/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The bare page's keys (#274 S4.4): rowWorld.js's registry of the mounted lists, on an in-memory page
// (fakeBrowser.ts) whose boxes stand in for the lists' roots: a box holding a `ul.trows` of rows that take
// the focus. Which list a key enters is what the registry decides; what the list then does with it is the
// model's (trackListView.test.ts `list-enter`).
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals } from "./fakeNode.ts";

install(new Browser());
const { listRegistry } = await import("../static/js/rowWorld.js");

type Enter = "stop" | "first" | "last";

/** A page of its own, its registry, and what each list was asked to enter. */
function page() {
  const doc = new Browser();
  const lists = listRegistry(doc as unknown as Document);
  const entered: [string, Enter][] = [];
  /** A list named `name` in `parent`: its box, its header button and its first row. */
  const list = (name: string, parent: El = doc.body) => {
    const row = doc.el("div", { class: "trow", tabindex: "0" });
    const header = doc.el("button", { class: "th" });
    const box = doc.el("div", {}, header, doc.el("ul", { class: "trows" }, doc.el("li", { "data-at": "0" }, row)));
    parent.append(box);
    const drop = lists.add(box as unknown as HTMLElement, (by) => void entered.push([name, by]));
    return { box, header, row, drop };
  };
  /** `key` pressed with nothing focused: whether its default was stopped, and what was entered. */
  const bare = (key: string, held: Record<string, boolean> = {}) => {
    doc.activeElement = null;
    entered.length = 0;
    const e = doc.press(key, held);
    return [e.defaultPrevented, entered.slice()];
  };
  /** The full player over the page, open or not (app.css `.player`: visibility), holding Up next's panel (display: contents). */
  const player = () => {
    const el = doc.el("div", { class: "player" });
    doc.body.append(el);
    const open = (on: boolean) => (el.computedStyle = { display: "flex", visibility: on ? "visible" : "hidden" });
    open(true);
    const panel = doc.el("div", { class: "q-panel", "data-queue": "" });
    panel.computedStyle = { display: "contents", visibility: "visible" };
    el.append(doc.el("aside", { class: "side" }, panel));
    return { open, panel: list("panel", panel) };
  };
  return { doc, list, bare, player };
}

Deno.test("j, k, g and G enter a list at its Tab stop, first and last rows; Shift on G only, no other modifier", () => {
  const { list, bare } = page();
  list("a");
  assertEquals([bare("j"), bare("k"), bare("J"), bare("g"), bare("G", { shiftKey: true })], [[true, [["a", "stop"]]], [true, [["a", "stop"]]], [true, [["a", "stop"]]], [true, [["a", "first"]]], [true, [["a", "last"]]]]);
  for (const [key, held] of [["j", { ctrlKey: true }], ["g", { altKey: true }], ["j", { shiftKey: true }], ["ArrowDown", {}], ["Home", {}], ["End", {}], ["PageDown", {}]] as const) {
    assertEquals([key, held, bare(key, held)], [key, held, [false, []]]);
  }
});

Deno.test("a list that isn't shown (display: none, or [hidden]) is passed for the next one shown, in the page's order", () => {
  const { doc, list, bare } = page();
  const none = doc.el("div");
  none.computedStyle = { display: "none", visibility: "visible" };
  const hidden = doc.el("div", { hidden: "" });
  doc.body.append(none, hidden);
  list("none", none);
  list("hidden", hidden);
  list("shown");
  assertEquals(bare("j"), [true, [["shown", "stop"]]]);
});

Deno.test("a list whose box is display: contents is entered: its rows are what is drawn", () => {
  const { list, bare } = page();
  const { box } = list("contents");
  box.computedStyle = { display: "contents", visibility: "visible" };
  assertEquals(bare("g"), [true, [["contents", "first"]]]);
});

Deno.test("Up next's panel in the open player is entered over a page with no list; with the player closed, nothing is", () => {
  const { bare, player } = page();
  const { open } = player();
  const shown = bare("j");
  open(false);
  assertEquals([shown, bare("j")], [[true, [["panel", "stop"]]], [false, []]]);
});

Deno.test("after Esc from the panel, j enters the panel again, not the page's list behind the player; once the player closes, the page's", () => {
  const { doc, list, bare, player } = page();
  list("page");
  const { open, panel } = player();
  panel.row.focus();
  panel.row.blur(); // Esc: the focus leaves the row, and nothing has it
  const back = bare("j");
  open(false);
  assertEquals([back, bare("j"), doc.activeElement], [[true, [["panel", "stop"]]], [true, [["page", "stop"]]], null]);
});

Deno.test("only a row taking the focus makes its list the last used: a click on another list's sort header doesn't", () => {
  const { list, bare } = page();
  const a = list("a");
  const b = list("b");
  b.row.focus();
  a.header.focus();
  assertEquals(bare("j"), [true, [["b", "stop"]]]);
});

Deno.test("a list dropped (its root stopped) is never entered, and the first list shown is entered in place of the last used", () => {
  const { list, bare } = page();
  const a = list("a");
  const b = list("b");
  b.row.focus();
  b.drop();
  const dropped = bare("j");
  a.drop();
  assertEquals([dropped, bare("j")], [[true, [["a", "stop"]]], [false, []]]);
});

Deno.test("a key pressed while something has the focus (a field, a button in a list) is left alone", () => {
  const { doc, list } = page();
  const a = list("a");
  const field = doc.el("input");
  doc.body.append(field);
  field.focus();
  const typed = doc.press("j").defaultPrevented;
  a.header.focus();
  const onButton = doc.press("g").defaultPrevented;
  assertEquals([typed, onButton], [false, false]);
});
