// Preview is in every track menu, with one key, P (ADR-031 A6). Every list built with trackRow
// (library, album, artist, search, playlists, the workbench, Up next) gets its menu from
// trackMenuItems, so one menu is every menu. fetch is stubbed; the toast after an answer is drawn on an
// in-memory page.
import { Browser, install } from "./fakeBrowser.ts";
import { actions, store } from "../static/js/core.js";
import { init as initToast } from "../static/js/toast.js";
import { isPreviewOf } from "../static/js/logic.js";
import { trackMenuItems, previewAction, PREVIEW_KEY, ROW_ACTION_KEYS } from "../static/js/lists.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const doc = new Browser();
install(doc);
doc.body.append(doc.el("div", { id: "toast" }));
initToast();

const track = (hash) => ({ hash, title: "T " + hash, artist: "A", album: "B", key: null });

/** Run `fn` with the player as given and fetch recording; resolves to the [path, body] of each request. */
async function requests(player, fn) {
  const calls = [];
  const saved = [globalThis.fetch, store.player];
  globalThis.fetch = (path, init) => {
    calls.push([path, init?.body ? JSON.parse(init.body) : null]);
    return Promise.resolve(new Response("{}", { status: 200 }));
  };
  store.player = { ...store.player, ...player };
  try {
    await fn();
  } finally {
    [globalThis.fetch, store.player] = saved;
  }
  return calls;
}

const previewItems = (items) => items.filter((i) => i !== "-" && /preview/i.test(i[1]));

Deno.test("rows advertise P, and the menu item names the same key", () => {
  same(ROW_ACTION_KEYS.split(" ").includes(PREVIEW_KEY), true);
  same(previewAction(track("sha256:a"), { state: "idle", now: null, preview: null }).label, "Preview (" + PREVIEW_KEY + ")");
});

Deno.test("every track menu has exactly one Preview item, with or without extra items", async () => {
  const extras = [null, [["plus", "Add to playlist", () => {}]], [["trash", "Remove from Up next", () => {}]]];
  for (const extra of extras) {
    let items;
    const calls = await requests({ state: "idle", preview: null }, () => {
      items = trackMenuItems(null, track("sha256:a"), extra);
    });
    same(previewItems(items).map((i) => [i[0], i[1]]), [["play", "Preview (P)"]]);
    same(calls, []); // opening a menu sends nothing
  }
});

Deno.test("choosing Preview sends one preview request and leaves Up next alone", async () => {
  const calls = await requests({ state: "playing", preview: null, now: "sha256:other" }, () => previewItems(trackMenuItems(null, track("sha256:a"), null))[0][2]());
  same(calls, [["/api/preview", { hash: "sha256:a" }]]);
});

Deno.test("a preview sends a position and a click only when given; click is always true when sent", async () => {
  const body = async (...args) => (await requests({ state: "idle", preview: null }, () => actions.preview("sha256:a", "T", ...args)))[0];
  same(await body(), ["/api/preview", { hash: "sha256:a" }]);
  same(await body(30000.4), ["/api/preview", { hash: "sha256:a", from_ms: 30000 }]);
  same(await body(undefined, true), ["/api/preview", { hash: "sha256:a", click: true }]);
  same(await body(1500, true), ["/api/preview", { hash: "sha256:a", from_ms: 1500, click: true }]);
  same(await body(1500, false), ["/api/preview", { hash: "sha256:a", from_ms: 1500 }]);
});

Deno.test("on the track that is previewing, P pauses it while it plays and resumes it while paused", async () => {
  const t = track("sha256:a");
  const playing = previewAction(t, { state: "playing", now: t.hash, preview: { back_to: null } });
  same([playing.previewing, playing.icon, playing.label], [true, "pause", "Pause preview (P)"]);
  const paused = previewAction(t, { state: "paused", now: t.hash, preview: { back_to: null } });
  same([paused.previewing, paused.icon, paused.label], [true, "play", "Resume preview (P)"]);
  const calls = await requests({ state: "paused", now: t.hash, preview: { back_to: null } }, () => previewAction(t).run());
  same(calls, [["/api/resume", {}]]); // one transport request, not a new preview
});

Deno.test("a preview of another track does not make this one pause: P previews it", () => {
  const player = { state: "playing", now: "sha256:b", preview: { back_to: null } };
  same(isPreviewOf("sha256:a", player), false);
  same(isPreviewOf("sha256:b", player), true);
  same(isPreviewOf("sha256:b", { ...player, preview: null }), false); // playing it is no preview
  same(previewAction(track("sha256:a"), player).label, "Preview (P)");
});
