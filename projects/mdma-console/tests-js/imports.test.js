// Importing a console module must do nothing: no DOM, no fetch, no storage, no timers, no event
// subscriptions and no routes. All of that happens in each module's init(), which app.js calls.
// Deno has no `document` or `window`, so touching the page throws; the rest is trapped below.

function assertEquals(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

// Literal specifiers: Deno loads them with the test (no read permission needed) and runs each when first called.
const MODULES = {
  core: () => import("../static/js/core.js"),
  router: () => import("../static/js/router.js"),
  toast: () => import("../static/js/toast.ts"),
  askText: () => import("../static/js/askText.ts"),
  pageHead: () => import("../static/js/pageHead.ts"),
  playerMarks: () => import("../static/js/playerMarks.ts"),
  dom: () => import("../static/js/dom.js"),
  logic: () => import("../static/js/logic.js"),
  format: () => import("../static/js/format.js"),
  routeMatch: () => import("../static/js/routeMatch.js"),
  errors: () => import("../static/js/errors.js"),
  poll: () => import("../static/js/poll.js"),
  destructive: () => import("../static/js/destructive.js"),
  art: () => import("../static/js/art.js"),
  player: () => import("../static/js/player.js"),
  gaplessChain: () => import("../static/js/gaplessChain.js"),
  listenLogic: () => import("../static/js/listenLogic.js"),
  listen: () => import("../static/js/listen.js"),
  narrow: () => import("../static/js/narrow.js"),
  lists: () => import("../static/js/lists.js"),
  queue: () => import("../static/js/queue.js"),
  historyLogic: () => import("../static/js/historyLogic.js"),
  trackRow: () => import("../static/js/trackRow.ts"),
  rowPane: () => import("../static/js/rowPane.ts"),
  trackListLogic: () => import("../static/js/trackListLogic.js"),
  collections: () => import("../static/js/collections.js"),
  binLogic: () => import("../static/js/binLogic.js"),
  bin: () => import("../static/js/bin.js"),
  duplicatesLogic: () => import("../static/js/duplicatesLogic.js"),
  manage: () => import("../static/js/manage.js"),
  playlist: () => import("../static/js/playlist.js"),
  recordingsLogic: () => import("../static/js/recordingsLogic.js"),
  recordings: () => import("../static/js/recordings.js"),
  views: () => import("../static/js/views.js"),
  rail: () => import("../static/js/rail.js"),
  library: () => import("../static/js/library.js"),
  rowsAbove: () => import("../static/js/rowsAbove.js"),
  overview: () => import("../static/js/overview.js"),
  overviewStrip: () => import("../static/js/overviewStrip.js"),
  waveformParts: () => import("../static/js/waveformParts.js"),
  editorKeys: () => import("../static/js/editorKeys.js"),
  editorLogic: () => import("../static/js/editorLogic.js"),
  zoomedView: () => import("../static/js/zoomedView.js"),
  editorApp: () => import("../static/js/editorApp.js"),
  editorShell: () => import("../static/js/editorShell.js"),
  timeline: () => import("../static/js/timeline.js"),
  workbench: () => import("../static/js/workbench.js"),
  workbenchFrame: () => import("../static/js/workbenchFrame.js"),
  about: () => import("../static/js/about.js"),
  addmusic: () => import("../static/js/addmusic.js"),
  bandcamp: () => import("../static/js/bandcamp.js"),
  clipboard: () => import("../static/js/clipboard.js"),
  rekordboxLogic: () => import("../static/js/rekordboxLogic.js"),
  rekordbox: () => import("../static/js/rekordbox.js"),
  copying: () => import("../static/js/copying.js"),
  cliLogic: () => import("../static/js/cliLogic.js"),
  cli: () => import("../static/js/cli.js"),
  updates: () => import("../static/js/updates.js"),
  settings: () => import("../static/js/settings.js"),
  links: () => import("../static/js/links.js"),
  host: () => import("../static/js/host.js"),
  extensions: () => import("../static/js/extensions.js"),
  extensionsLogic: () => import("../static/js/extensionsLogic.js"),
  extensionsUi: () => import("../static/js/extensionsUi.js"),
  cursorLogic: () => import("../static/js/cursorLogic.js"),
  navLogic: () => import("../static/js/navLogic.js"),
  navUi: () => import("../static/js/navUi.js"),
  flow: () => import("../static/js/flow.js"),
  calls: () => import("../static/js/calls.js"),
  keys: () => import("../static/js/keys.js"),
  storage: () => import("../static/js/storage.js"),
  speakers: () => import("../static/js/speakers.js"),
  keyNotation: () => import("../static/js/keyNotation.js"),
  listViews: () => import("../static/js/listViews.js"),
  "ui/app": () => import("../static/js/ui/app.js"),
  "ui/keys": () => import("../static/js/ui/keys.js"),
  "ui/overlay": () => import("../static/js/ui/overlay.js"),
  "ui/reconcile": () => import("../static/js/ui/reconcile.js"),
  "ui/view": () => import("../static/js/ui/view.js"),
};

/** Run `fn` with fetch, timers, storage, EventSource and global listeners replaced by traps; resolves to what was touched. */
async function trapped(fn) {
  const touched = [];
  const saved = {};
  const trap = (name, value) => {
    saved[name] = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, { configurable: true, get: () => (touched.push(name), value) });
  };
  const noop = () => {};
  trap("fetch", () => new Promise(noop));
  trap("setTimeout", noop);
  trap("setInterval", noop);
  trap("localStorage", { getItem: noop, setItem: noop, removeItem: noop });
  trap("sessionStorage", { getItem: noop, setItem: noop, removeItem: noop });
  trap("EventSource", class {});
  // A bare addEventListener (no `window.`) resolves to globalThis, which Deno has: trap it too.
  trap("addEventListener", noop);
  trap("dispatchEvent", noop);
  try {
    await fn();
  } finally {
    for (const [name, d] of Object.entries(saved)) {
      if (d) Object.defineProperty(globalThis, name, d);
      else delete globalThis[name];
    }
  }
  return touched;
}

Deno.test("the test runs without a page", () => {
  assertEquals([typeof document, typeof window], ["undefined", "undefined"]);
});

for (const [m, load] of Object.entries(MODULES)) {
  Deno.test("importing " + m + ".js touches no page, network, storage or timer", async () => {
    assertEquals(await trapped(load), []);
  });
}

Deno.test("importing every module subscribes to no event and registers no route", async () => {
  for (const load of Object.values(MODULES)) await load();
  const { registrations } = await MODULES.core();
  const { routeRegistrations } = await MODULES.router();
  assertEquals({ ...registrations(), ...routeRegistrations() }, { listeners: 0, routes: 0, fallback: false });
});
