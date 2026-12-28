// core.js's goToItems. (markBusy and pressOnly went with the workbench's DOM frame, #262 S5.9: workbench.test.ts
// tests the busy mark and the pane tabs on the page. regionShows went with domPage.js and Recordings's DOM, S5.6:
// recordingsRoot.test.ts tests the list kept on a reload, and Loading on Try again.)
import { goToItems } from "../static/js/core.js";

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
