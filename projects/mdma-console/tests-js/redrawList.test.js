// trackList.js redrawList: keep the rows drawn and the scroll across a redraw. A stand-in window and region.
import { redrawList } from "../static/js/trackList.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

/** Runs `fn` with a window at scroll `y`; resolves what it scrolled to. */
function withWindow(y, fn) {
  const saved = globalThis.window;
  const scrolled = [];
  globalThis.window = { scrollY: y, scrollTo: (x, to) => scrolled.push([x, to]) };
  try {
    fn();
  } finally {
    globalThis.window = saved;
  }
  return scrolled;
}

const list = (count, log) => ({ count: () => count, destroy: () => log.push("destroyed") });

Deno.test("redrawList: the old list is destroyed and the region emptied before the new one is made", () => {
  const log = [];
  const region = { innerHTML: "old" };
  withWindow(0, () => {
    redrawList(region, list(5, log), false, () => {
      log.push("made:" + region.innerHTML);
      return null;
    });
  });
  same(log, ["destroyed", "made:"]);
});

Deno.test("redrawList: keep hands the new list as many rows as the old one drew and puts the scroll back", () => {
  let initial = null;
  const made = {};
  const scrolled = withWindow(120, () => {
    same(
      redrawList({ innerHTML: "" }, list(180, []), true, (n) => {
        initial = n;
        return made;
      }),
      made,
    );
  });
  same([initial, scrolled], [180, [[0, 120]]]);
});

Deno.test("redrawList: without keep it starts over from the top, with no list before it", () => {
  let initial = null;
  const scrolled = withWindow(120, () => redrawList({ innerHTML: "" }, null, false, (n) => (initial = n)));
  same([initial, scrolled], [0, []]);
});
