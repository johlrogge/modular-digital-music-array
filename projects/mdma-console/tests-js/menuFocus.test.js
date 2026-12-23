// Where the focus goes when a menu closes: to the opener's row (the keyboard focus unit), or to the row in its
// place when a redraw has replaced it, and only when the menu still had the focus. Fake elements: no DOM.
import { closeFocus, focusIsLost, restoreTarget } from "../static/js/overlays.ts";
import { anchorIn, rowHomeIn } from "../static/js/lists.js";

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

/** An element with classes, which finds its children by a class selector. */
const el = (classes, kids = []) => ({
  classList: classes,
  isConnected: true,
  querySelector: (sel) => kids.find((k) => sel === "." + k.classList.join(".")) || null,
});

Deno.test("an open menu's anchor is its opener while it is on the page", () => {
  const more = el(["icon-btn", "more-btn"]);
  const row = el(["trow"], [more]);
  same(anchorIn(more, () => row)() === more, true);
});

Deno.test("a redrawn row's more button is the anchor of the menu the old one opened", () => {
  const more = el(["icon-btn", "more-btn", "opening"]);
  let row = el(["trow"], [more]);
  const anchor = anchorIn(more, () => row);
  const fresh = el(["icon-btn", "more-btn"]);
  row = el(["trow"], [el(["heart"]), fresh]);
  more.isConnected = false;
  same(anchor() === fresh, true);
});

Deno.test("a menu opened from a row itself is anchored on the row in its place", () => {
  const row = el(["trow", "sel"]);
  let home = row;
  const anchor = anchorIn(row, () => home);
  home = el(["trow"]);
  row.isConnected = false;
  same(anchor() === home, true);
});

Deno.test("an opener gone with no row in its place, or not in a row, has no anchor", () => {
  const more = el(["more-btn"]);
  let row = el(["trow"], [more]);
  const anchor = anchorIn(more, () => row);
  more.isConnected = false;
  row = null;
  same(anchor(), null);
  const sort = el(["btn", "sort-btn"]);
  const alone = anchorIn(sort, () => null);
  sort.isConnected = false;
  same(alone(), null);
});
