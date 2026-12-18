// lists.js settings-page helpers: the pure parts (pressedStates) and holding on a stand-in element.
import { holding, markBusy, pressedStates, regionShows } from "../static/js/lists.js";
import { exclusive } from "../static/js/flow.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const ITEMS = [
  ["dark", "Dark"],
  ["light", "Light"],
];

Deno.test("pressedStates: exactly the current item is pressed", () => {
  same(pressedStates(ITEMS, "light"), [false, true]);
  same(pressedStates(ITEMS, "dark"), [true, false]);
});

Deno.test("pressedStates: a current that is no item presses nothing", () => {
  same(pressedStates(ITEMS, "other"), [false, false]);
  same(pressedStates([], "dark"), []);
});

/** An element with the two things holding touches: setAttribute and the buttons inside. */
function fakeEl() {
  const attrs = new Map();
  const buttons = [{ disabled: false }, { disabled: false }];
  return {
    buttons,
    attrs,
    setAttribute: (name, value) => attrs.set(name, value),
    querySelectorAll: () => buttons,
  };
}

const seen = (el) => [el.attrs.get("aria-busy"), el.buttons.map((b) => b.disabled)];

Deno.test("holding: busy and disabled while a run is out, released after it, also when it throws", async () => {
  const el = fakeEl();
  const one = exclusive(holding(el));
  let during = null;
  await one.run(() => {
    during = seen(el);
  });
  same(during, ["true", [true, true]]);
  same(seen(el), ["false", [false, false]]);
  await one.run(() => Promise.reject(new Error("no"))).catch(() => {});
  same(seen(el), ["false", [false, false]]);
});

Deno.test("markBusy: says busy and leaves the buttons to their owner", async () => {
  const el = fakeEl();
  const one = exclusive(markBusy(el));
  let during = null;
  await one.run(() => {
    during = seen(el);
  });
  same(during, ["true", [false, false]]);
  same(seen(el), ["false", [false, false]]);
});

Deno.test("regionShows: loading first and on Try again, keep on a reload, else what settled", () => {
  same(regionShows({ kind: "loading", busy: true }), "loading"); // first load
  same(regionShows({ kind: "ready", busy: true }), "keep"); // reload while ready
  same(regionShows({ kind: "failed", busy: true }), "loading"); // Try again after a failure
  same(regionShows({ kind: "failed", busy: false }), "failed");
  same(regionShows({ kind: "ready", busy: false }), "ready");
});
