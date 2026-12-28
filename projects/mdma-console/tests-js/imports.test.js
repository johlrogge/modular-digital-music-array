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

// ============================================================ who makes elements (#262 S5.10, ADR-073)
// A page is a stack of utsikt roots: utsikt (ui/) makes their elements. Outside it only these functions make
// one, each for its reason. A new maker goes on this list with its why, or becomes a view or a host.

/** The functions, by file, that may make an element, and why. */
const MAKERS = [
  { file: "pageRoots.ts", fn: "emptyHost", why: "the one place a root's host is made, or the box of a part made elsewhere (mountPage's hosts too)" },
  { file: "host.js", fn: "h", why: "host v1's h: the DOM a plugin builds through its host (ADR-049)" },
  { file: "clipboard.js", fn: "copyText", why: "the copy fallback's textarea, off screen and removed at once" },
  { file: "dom.js", fn: "icon", why: "the sprite icons of the template-painted shell (#287)" },
  { file: "art.js", fn: "setCover", why: "the cover img of the template-painted shell's player (#287)" },
  { file: "overview.js", fn: "makeSurface", why: "an offscreen canvas a waveform tile is painted on, never put on the page" },
];

/** What core.js must not export: the DOM builder and the pieces that moved to their own modules (#262 S5.8, S5.10). */
const NOT_IN_CORE = ["h", "fill", "icon", "toast", "askText", "route"];

/** Each place in `src` (file `file`) that makes an element, as the top-level function or const it is in ("" at the top). */
function makersIn(file, src) {
  const code = src.replace(/\/\*[\s\S]*?\*\//g, (c) => c.replace(/[^\n]/g, " ")).replace(/^\s*\/\/.*$/gm, "");
  const lines = code.split("\n");
  const found = [];
  let fn = "";
  for (const line of lines) {
    const top = /^(?:export\s+)?(?:async\s+)?(?:function\*?\s+(\w+)|(?:const|let|var)\s+(\w+)\s*=)/.exec(line);
    if (top) fn = top[1] ?? top[2];
    for (const _ of line.matchAll(/\bcreateElement(?:NS)?\s*\(/g)) found.push({ file, fn });
  }
  return found;
}

/** The places among `found` that the allow-list `makers` does not name. */
const unlisted = (found, makers) => found.filter((f) => !makers.some((m) => m.file === f.file && m.fn === f.fn));

/** Every console script's own source (not utsikt's copies in ui/), by file name. */
function consoleSources() {
  const dir = new URL("../static/js/", import.meta.url);
  return [...Deno.readDirSync(dir)]
    .filter((e) => e.isFile && /\.(js|ts)$/.test(e.name) && !e.name.endsWith(".d.ts"))
    .map((e) => [e.name, Deno.readTextFileSync(new URL(e.name, dir))]);
}

Deno.test("no console module makes an element but the listed makers", () => {
  const found = consoleSources().flatMap(([file, src]) => makersIn(file, src));
  assertEquals(unlisted(found, MAKERS), []);
});

Deno.test("every listed maker still makes an element and says why: the list holds no stale entry", () => {
  const found = consoleSources().flatMap(([file, src]) => makersIn(file, src));
  assertEquals(MAKERS.filter((m) => !m.why || !found.some((f) => f.file === m.file && f.fn === m.fn)), []);
});

Deno.test("the check finds a new maker by its function, in either call, and skips comments", () => {
  const src = [
    "// document.createElement(\"p\") in a comment",
    "/** createElementNS(\"x\") in a doc comment */",
    "export function icon(id) {",
    "  return document.createElementNS(SVG, \"svg\");",
    "}",
    "export const row = (doc) => {",
    "  const li = doc.createElement(\"li\");",
    "  return li;",
    "};",
  ].join("\n");
  const found = makersIn("dom.js", src);
  assertEquals([found, unlisted(found, MAKERS)], [[{ file: "dom.js", fn: "icon" }, { file: "dom.js", fn: "row" }], [{ file: "dom.js", fn: "row" }]]);
});

Deno.test("core.js exports none of the DOM builder, the toast, the asks or the router", async () => {
  const core = await MODULES.core();
  assertEquals(NOT_IN_CORE.filter((name) => name in core), []);
});
