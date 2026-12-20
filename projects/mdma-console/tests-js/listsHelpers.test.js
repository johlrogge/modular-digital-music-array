// lists.js helpers (and core.js goToItems) on stand-in elements: pressOnly, addKeys, goToItems, holding, markBusy, regionShows.
import { goToItems } from "../static/js/core.js";
import { addKeys, holding, markBusy, pressOnly, regionShows } from "../static/js/lists.js";
import { exclusive } from "../static/js/flow.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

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

/** A button stand-in that keeps what is set on it. */
const pressable = (aria = null) => {
  const attrs = new Map(aria ? [["aria-keyshortcuts", aria]] : []);
  return { attrs, setAttribute: (n, v) => attrs.set(n, v), getAttribute: (n) => attrs.get(n) ?? null };
};

Deno.test("pressOnly: each button is pressed as isOn says, given the button and its place", () => {
  const buttons = [pressable(), pressable(), pressable()];
  pressOnly(buttons, (_, i) => i === 1);
  same(buttons.map((b) => b.attrs.get("aria-pressed")), ["false", "true", "false"]);
});

Deno.test("addKeys: the element keeps its keys and answers to the new ones too", () => {
  const row = pressable("ArrowUp ArrowDown");
  addKeys(row, "Delete");
  same(row.attrs.get("aria-keyshortcuts"), "ArrowUp ArrowDown Delete");
  for (const none of [pressable(), pressable("")]) {
    addKeys(none, "Delete"); // nothing before: no stray space
    same(none.attrs.get("aria-keyshortcuts"), "Delete");
  }
  addKeys(row, "");
  same(row.attrs.get("aria-keyshortcuts"), "ArrowUp ArrowDown Delete");
});

Deno.test("goToItems: only what the track has, album first", () => {
  const names = (t) => goToItems(t).map((i) => i[1]);
  same(names({ album: "B", artist: "A" }), ["Go to album", "Go to artist"]);
  same(names({ artist: "A" }), ["Go to artist"]);
  same(names({}), []);
});

Deno.test("regionShows: loading first and on Try again, keep on a reload, else what settled", () => {
  same(regionShows({ kind: "loading", busy: true }), "loading"); // first load
  same(regionShows({ kind: "ready", busy: true }), "keep"); // reload while ready
  same(regionShows({ kind: "failed", busy: true }), "loading"); // Try again after a failure
  same(regionShows({ kind: "failed", busy: false }), "failed");
  same(regionShows({ kind: "ready", busy: false }), "ready");
});
