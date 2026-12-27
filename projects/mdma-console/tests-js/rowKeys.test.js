// Which keydowns a track row takes as its own (E, P, M, Shift+N ...): ownsKey where keyPlace says it was pressed,
// as trackRow.ts asks them. Focus on any control inside a row counts as on the row, or E does nothing after a click
// on the heart, a quick button or the more button. Fake elements: nothing here needs a DOM.
import { keyPlace, ownsKey } from "../static/js/lists.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const row = { contains: (n) => n === button || n === row };
const button = { closest: (sel) => (sel === "button" ? button : null) };
const cell = { closest: () => null };
const key = (target, k) => ({ target, key: k });
/** Whether the keydown `e` is the row's, as trackRow.ts asks it. */
const rowOwnsKey = (e, r) => ownsKey(keyPlace(e.target, r), e.key);

Deno.test("a key pressed on the row itself is the row's", () => {
  same(rowOwnsKey(key(row, "E"), row), true);
  same(rowOwnsKey(key(row, "Enter"), row), true);
});

Deno.test("E and the other letters pressed on a control inside the row are the row's", () => {
  for (const k of ["E", "e", "P", "M", "N", "Delete"]) same([k, rowOwnsKey(key(button, k), row)], [k, true]);
});

Deno.test("a field inside the row keeps its keys: typing is not a row key", () => {
  const input = { closest: () => null }; // inside the row, but no button
  const inRow = { contains: (n) => n === input || n === inRow };
  for (const k of ["E", "e", "Delete", "Backspace"]) same([k, rowOwnsKey(key(input, k), inRow)], [k, false]);
});

Deno.test("Enter and Space on a control are the control's own: they press it", () => {
  same(rowOwnsKey(key(button, "Enter"), row), false);
  same(rowOwnsKey(key(button, " "), row), false);
});

Deno.test("a key pressed outside the row, or on a button of another row, is not the row's", () => {
  same(rowOwnsKey(key(cell, "E"), row), false);
  const other = { closest: () => other };
  same(rowOwnsKey(key(other, "E"), row), false);
});
