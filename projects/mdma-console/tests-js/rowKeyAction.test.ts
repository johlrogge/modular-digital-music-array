/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// What a key pressed in a track row does, as a value (#274): lists.js's DOM rows and trackRow.ts's
// utsikt rows both ask rowKeyAction, so the two can't answer a key differently. Pure: a key is its
// fields, and where it was pressed is a word.
import { assertEquals } from "./fakeNode.ts";
import { ownsKey, rowKeyAction, rowStepAction } from "../static/js/lists.js";

type Held = { shiftKey?: boolean; ctrlKey?: boolean; altKey?: boolean; metaKey?: boolean; repeat?: boolean };
const press = (key: string, held: Held = {}) => ({ key, shiftKey: false, ctrlKey: false, altKey: false, metaKey: false, repeat: false, ...held });
type Ctx = Parameters<typeof rowKeyAction>[1];
const onRow: Ctx = { place: "row", previews: false, reorder: null, macros: ["banger", "warmup"] };
const act = (key: string, held: Held = {}, ctx: Partial<Ctx> = {}) => rowKeyAction(press(key, held), { ...onRow, ...ctx });

Deno.test("rowKeyAction: Enter opens the menu, Shift+Enter plays now, Space opens it on a plain row", () => {
  assertEquals(act("Enter"), { type: "open" });
  assertEquals(act("Enter", { shiftKey: true }), { type: "play-now" });
  assertEquals(act(" "), { type: "open" });
});

Deno.test("rowKeyAction: Space on a preview row is the page's (play or pause), not the row's", () => {
  assertEquals(act(" ", {}, { previews: true }), null);
  assertEquals(act("Enter", {}, { previews: true }), { type: "open" });
});

Deno.test("rowKeyAction: P previews and E opens the editor, in either case; with Shift they are not", () => {
  for (const k of ["p", "P"]) assertEquals(act(k), { type: "preview" });
  for (const k of ["e", "E"]) assertEquals(act(k), { type: "edit" });
  assertEquals(act("P", { shiftKey: true }), null);
  assertEquals(act("E", { shiftKey: true }), null);
});

Deno.test("rowKeyAction: Shift+N and Shift+L queue next and last; bare n and l do nothing", () => {
  assertEquals(act("N", { shiftKey: true }), { type: "queue", which: "next" });
  assertEquals(act("L", { shiftKey: true }), { type: "queue", which: "last" });
  assertEquals(act("n"), null);
  assertEquals(act("l"), null);
});

Deno.test("rowKeyAction: M likes, Shift+1..9 set the node's macro marks in their order", () => {
  assertEquals(act("m"), { type: "mark", mark: "liked" });
  // The physical digit key, whatever symbol the layout gives it with Shift.
  const digit = (code: string) => rowKeyAction({ ...press('"', { shiftKey: true }), code }, onRow);
  assertEquals(digit("Digit2"), { type: "mark", mark: "warmup" });
  assertEquals(digit("Digit3"), null); // no third macro
});

Deno.test("rowKeyAction: Shift+Up / Shift+Down preview the row above or below, on a preview row only", () => {
  assertEquals(act("ArrowUp", { shiftKey: true }, { previews: true }), { type: "preview-step", step: -1 });
  assertEquals(act("ArrowDown", { shiftKey: true }, { previews: true }), { type: "preview-step", step: 1 });
  assertEquals(act("ArrowDown", { shiftKey: true }), null);
});

Deno.test("rowKeyAction: a held key that plays, previews, edits or marks is taken but does nothing again", () => {
  for (const [k, held] of [["Enter", { shiftKey: true }], ["p", {}], ["e", {}], ["m", {}]] as const) {
    assertEquals([k, act(k, { ...held, repeat: true })], [k, { type: "repeat" }]);
  }
  // A held Enter opens the menu as before; a held Shift+N is not a queue request (each one adds the track again).
  assertEquals(act("Enter", { repeat: true }), { type: "open" });
  assertEquals(act("N", { shiftKey: true, repeat: true }), null);
});

Deno.test("rowKeyAction: Alt+Up / Alt+Down move the row a step while the list can be reordered, else nothing", () => {
  const third = { reorder: { at: 2, last: false } };
  assertEquals(act("ArrowUp", { altKey: true }, third), { type: "move", to: 1 });
  assertEquals(act("ArrowDown", { altKey: true }, third), { type: "move", to: 3 });
  assertEquals(act("ArrowUp", { altKey: true }), null);
});

Deno.test("rowKeyAction: Alt+Up on the first row and Alt+Down on the last are not the row's: the browser keeps them", () => {
  // As trackList.js's DOM rows give it (`last` from their items) and trackRow.ts's (RowIn.last).
  assertEquals(act("ArrowUp", { altKey: true }, { reorder: { at: 0, last: false } }), null);
  assertEquals(act("ArrowDown", { altKey: true }, { reorder: { at: 2, last: true } }), null);
  assertEquals(act("ArrowUp", { altKey: true }, { reorder: { at: 2, last: true } }), { type: "move", to: 1 });
  assertEquals(act("ArrowDown", { altKey: true }, { reorder: { at: 0, last: false } }), { type: "move", to: 1 });
  assertEquals(act("ArrowDown", { altKey: true }, { reorder: { at: 0, last: true } }), null); // the only row
});

Deno.test("rowKeyAction: Ctrl, Alt and Meta make a key the browser's or the system's, not the row's", () => {
  for (const mod of ["ctrlKey", "altKey", "metaKey"] as const) {
    for (const k of ["Enter", "p", "e", "m"]) assertEquals([mod, k, act(k, { [mod]: true })], [mod, k, null]);
  }
});

Deno.test("rowKeyAction: on a button inside the row the letters are the row's, Enter and Space press the button", () => {
  const ctx = { place: "control" } as const;
  assertEquals(act("e", {}, ctx), { type: "edit" });
  assertEquals(act("N", { shiftKey: true }, ctx), { type: "queue", which: "next" });
  assertEquals(act("Enter", {}, ctx), null);
  assertEquals(act(" ", {}, ctx), null);
  assertEquals(act("e", {}, { place: "outside" }), null);
});

Deno.test("ownsKey: the row's own keys, by where they were pressed", () => {
  assertEquals([ownsKey("row", "Enter"), ownsKey("row", " "), ownsKey("row", "e")], [true, true, true]);
  assertEquals([ownsKey("control", "Enter"), ownsKey("control", " "), ownsKey("control", "e")], [false, false, true]);
  assertEquals([ownsKey("outside", "e"), ownsKey("outside", "Enter")], [false, false]);
});

const by = (key: string, held: Held = {}) => rowStepAction(press(key, held));

Deno.test("rowStepAction: Up/Down and j/k step a row, Home/g and End/Shift+G go to the list's ends", () => {
  assertEquals([by("ArrowUp"), by("ArrowDown"), by("k"), by("j"), by("K"), by("J")], [-1, 1, -1, 1, -1, 1]);
  assertEquals([by("Home"), by("g"), by("End"), by("G", { shiftKey: true }), by("G")], ["first", "first", "last", "last", "last"]);
});

Deno.test("rowStepAction: PageUp and PageDown move a page; with Shift, Ctrl, Alt or Meta nothing", () => {
  assertEquals([by("PageUp"), by("PageDown")], ["page-up", "page-down"]);
  for (const mod of ["shiftKey", "ctrlKey", "altKey", "metaKey"] as const) assertEquals([mod, by("PageUp", { [mod]: true }), by("PageDown", { [mod]: true })], [mod, null, null]);
});

Deno.test("rowStepAction: Shift (but on G), Ctrl, Alt and Meta, and any other key, step nothing", () => {
  assertEquals([by("ArrowDown", { shiftKey: true }), by("J", { shiftKey: true }), by("Home", { shiftKey: true })], [null, null, null]);
  for (const mod of ["ctrlKey", "altKey", "metaKey"] as const) {
    for (const k of ["ArrowUp", "ArrowDown", "j", "k", "Home", "End", "g"]) assertEquals([mod, k, by(k, { [mod]: true })], [mod, k, null]);
  }
  assertEquals([by("Enter"), by("l"), by("Escape")], [null, null, null]);
});

/* ------------------------------------------------------------ a line's keys (#274 S4.3) */

Deno.test("rowKeyAction: Esc lets go of the row, on it or on a button in it; with a modifier, or outside it, it is not the row's", () => {
  assertEquals([act("Escape"), act("Escape", {}, { place: "control" }), act("Escape", {}, { previews: true })], [{ type: "let-go" }, { type: "let-go" }, { type: "let-go" }]);
  assertEquals([act("Escape", { shiftKey: true }), act("Escape", { ctrlKey: true }), act("Escape", {}, { place: "outside" })], [null, null, null]);
});

Deno.test("rowKeyAction: Delete and Backspace are the row's tool only where it deletes, with no modifier", () => {
  assertEquals([act("Delete"), act("Backspace")], [null, null]);
  const deletes = { deletes: true };
  assertEquals([act("Delete", {}, deletes), act("Backspace", {}, deletes), act("Delete", {}, { ...deletes, place: "control" })], [{ type: "delete" }, { type: "delete" }, { type: "delete" }]);
  assertEquals([act("Delete", { shiftKey: true }, deletes), act("Backspace", { altKey: true }, deletes), act("Delete", {}, { ...deletes, place: "outside" })], [null, null, null]);
});
