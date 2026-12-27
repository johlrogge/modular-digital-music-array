// domPage.js's regionShows and core.js's goToItems. (markBusy and pressOnly went with the workbench's DOM frame,
// #262 S5.9: workbench.test.ts tests the busy mark and the pane tabs on the page.)
import { goToItems } from "../static/js/core.js";
import { regionShows } from "../static/js/domPage.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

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
