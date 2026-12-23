// Where the focus goes when a menu closes: to the opener's row (the keyboard focus unit), or to the row in its
// place when a redraw has replaced it, and only when the menu still had the focus. Fake elements: no DOM.
import { closeFocus, focusIsLost, restoreTarget } from "../static/js/overlays.ts";
import { rowHomeIn } from "../static/js/lists.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const body = { closest: () => null };
const within = (id) => ({ closest: (sel) => (sel.split(",").includes(id) ? {} : null) });
const inMenu = within("#menu");

Deno.test("the opener's home (its row) gets the focus, not the more button in it", () => {
  const more = { isConnected: true };
  const row = { row: true };
  same(restoreTarget(more, () => row) === row, true);
});

Deno.test("with no home the opener gets it back while it is on the page, else nowhere", () => {
  const opener = { isConnected: true };
  same(restoreTarget(opener, () => null) === opener, true);
  same(restoreTarget(opener, null) === opener, true);
  same(restoreTarget({ isConnected: false }, () => null), null);
  same(restoreTarget(null, null), null);
});

Deno.test("the focus is lost to the menu when nothing, the page or the menu has it; anything else keeps it", () => {
  same(focusIsLost(null, body), true);
  same(focusIsLost(body, body), true);
  same(focusIsLost(inMenu, body), true);
  same(focusIsLost(within("#confirm"), body), true); // a confirm, the same way
  same(focusIsLost({ closest: () => null }, body), false);
});

Deno.test("closing a menu focuses the home when the menu had the focus, and nothing when an action moved it", () => {
  const row = { row: true };
  const back = { opener: { isConnected: true }, home: () => row };
  same(closeFocus(back, inMenu, body) === row, true); // a menu item was focused
  same(closeFocus(back, body, body) === row, true); // it was already lost
  same(closeFocus(back, { closest: () => null }, body), null); // the editor, a field: the action moved it
  same(closeFocus(null, inMenu, body), null); // no opener known
});

/** A region of rows that are all of one track, in a page the test can redraw. */
const region = (rows) => ({ contains: (n) => rows.includes(n), querySelectorAll: () => rows });
const rowOf = (mid, connected = true) => ({ dataset: { mid }, isConnected: connected });

Deno.test("a row still on the page is its own home", () => {
  const a = rowOf("x");
  same(rowHomeIn(a, region([a]))() === a, true);
});

Deno.test("a redrawn row's home is the nth row of its track now drawn: with the same track twice, the same one of the two", () => {
  const [first, second] = [rowOf("x"), rowOf("x")];
  const rows = [first, rowOf("y"), second];
  const page = region(rows);
  const home = rowHomeIn(second, page); // the place is read when the menu opens
  const [fresh1, fresh2] = [rowOf("x"), rowOf("x")];
  first.isConnected = second.isConnected = false;
  rows.splice(0, rows.length, fresh1, rowOf("y"), fresh2); // the redraw
  same(home() === fresh2, true);
});

Deno.test("a row that is gone with nothing in its place, or no row at all, has no home", () => {
  const a = rowOf("x");
  const page = region([a]);
  const home = rowHomeIn(a, page);
  a.isConnected = false;
  page.querySelectorAll = () => [];
  same(home(), null);
  same(rowHomeIn(null, null)(), null);
});
