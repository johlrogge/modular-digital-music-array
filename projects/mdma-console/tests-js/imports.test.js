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
// one or write markup, each for its reason. A new one goes on this list with its why, or becomes a view or a host.

/**
 * What makes an element or writes markup, by the name a check reports it as: any mention of `createElement`/
 * `createElementNS` (a call, `.bind`, `["createElement"]`), of `innerHTML`/`outerHTML`, `insertAdjacentHTML`,
 * `cloneNode`, `importNode`, `createContextualFragment`, and `new DOMParser`/`Image`/`Option`.
 */
const MAKING = /createElement(?:NS)?|\b(?:inner|outer)HTML\b|insertAdjacentHTML|cloneNode|importNode|createContextualFragment|\bnew\s+(?:DOMParser|Image|Option)\b/g;

/** The functions, by file, that may make an element or write markup (`what`, as MAKING reports it), and why. */
const MAKERS = [
  { file: "pageRoots.ts", fn: "emptyHost", what: "createElement", why: "the one place a root's host is made, or the box of a part made elsewhere: an HTML one" },
  { file: "pageRoots.ts", fn: "emptyHost", what: "createElementNS", why: "the same, in its parent's namespace (mountPage's hosts, the deck's timeline)" },
  { file: "pageRoots.ts", fn: "MakingDocument", what: "createElement", why: "a type, not code: the document emptyHost makes its HTML hosts in" },
  { file: "host.js", fn: "h", what: "createElement", why: "host v1's h: the DOM a plugin builds through its host (ADR-049)" },
  { file: "clipboard.js", fn: "copyText", what: "createElement", why: "the copy fallback's textarea, off screen and removed at once" },
  { file: "dom.js", fn: "icon", what: "createElementNS", why: "the sprite icons of the template-painted shell (#287)" },
  { file: "art.js", fn: "setCover", what: "createElement", why: "the cover img of the template-painted shell's player (#287)" },
  { file: "overview.js", fn: "makeSurface", what: "createElement", why: "an offscreen canvas a waveform tile is painted on, never put on the page" },
  { file: "router.js", fn: "renderRoute", what: "innerHTML", why: "empties #view (`innerHTML = \"\"`) before the next page's roots are mounted in it" },
];

/** What core.js must not export: the DOM builder and the pieces that moved to their own modules (#262 S5.8, S5.10). */
const NOT_IN_CORE = ["h", "fill", "icon", "toast", "askText", "route"];

/** A top-level declaration at column 0 (a function, class, const, type or interface): its name, "default" for an `export default` without one. */
const DECLARED = /^(?:export\s+)?(default\s+)?(?:async\s+)?(?:function\b\*?\s*(\w*)|class\s+(\w+)|(?:const|let|var|type|interface)\s+(\w+))?/;

/**
 * Each place in `src` (file `file`) that makes an element or writes markup: `what` it uses, in `fn`, the
 * top-level function, class or const it is in ("" for module-level code). A declaration at column 0 opens
 * one; a `}` or `)` at column 0 closes it after its line; any other code at column 0 is module-level.
 */
function makersIn(file, src) {
  const code = src.replace(/\/\*[\s\S]*?\*\//g, (c) => c.replace(/[^\n]/g, " ")).replace(/^\s*\/\/.*$/gm, "");
  const found = [];
  let fn = "";
  for (const line of code.split("\n")) {
    const closes = /^[})\]]/.test(line);
    if (/^\S/.test(line) && !closes) {
      const d = DECLARED.exec(line);
      const name = d && (d[2] || d[3] || d[4]);
      fn = name || (d && d[1] ? "default" : "");
    }
    for (const m of line.matchAll(MAKING)) found.push({ file, fn, what: m[0].replace(/\s+/g, " ") });
    if (closes) fn = "";
  }
  return found;
}

/** Whether the maker `m` of the allow-list is the place `f`. */
const names = (m, f) => m.file === f.file && m.fn === f.fn && m.what === f.what;
/** The places among `found` that the allow-list `makers` does not name. */
const unlisted = (found, makers) => found.filter((f) => !makers.some((m) => names(m, f)));
/** The entries of `makers` with no why, or that name no place among `found`. */
const stale = (found, makers) => makers.filter((m) => !m.why || !found.some((f) => names(m, f)));

/** Every console script's own source (not utsikt's copies in ui/), by file name. */
function consoleSources() {
  const dir = new URL("../static/js/", import.meta.url);
  return [...Deno.readDirSync(dir)]
    .filter((e) => e.isFile && /\.(js|ts)$/.test(e.name) && !e.name.endsWith(".d.ts"))
    .map((e) => [e.name, Deno.readTextFileSync(new URL(e.name, dir))]);
}

Deno.test("no console module makes an element or writes markup but the listed makers", () => {
  const found = consoleSources().flatMap(([file, src]) => makersIn(file, src));
  assertEquals(unlisted(found, MAKERS), []);
});

Deno.test("every listed maker still makes an element and says why: the list holds no stale entry", () => {
  const found = consoleSources().flatMap(([file, src]) => makersIn(file, src));
  assertEquals(stale(found, MAKERS), []);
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
  const at = (fn, what) => ({ file: "dom.js", fn, what });
  assertEquals([found, unlisted(found, MAKERS)], [[at("icon", "createElementNS"), at("row", "createElement")], [at("row", "createElement")]]);
});

Deno.test("the check finds every other way to make an element or write markup", () => {
  const ways = [
    "el.innerHTML = s;",
    "el.innerHTML += s;",
    "el.outerHTML = s;",
    "el.insertAdjacentHTML(\"beforeend\", s);",
    "new DOMParser().parseFromString(s, \"text/html\");",
    "new Image();",
    "new  Option(\"a\");",
    "el.cloneNode(true);",
    "document.importNode(n, true);",
    "range.createContextualFragment(s);",
    "const make = document.createElement.bind(document);",
    "document[\"createElement\"](\"p\");",
    "document[\"createElementNS\"](SVG, \"svg\");",
  ];
  const found = ways.flatMap((way) => makersIn("x.js", "export function sneak() {\n  " + way + "\n}"));
  assertEquals(found.map((f) => f.what), [
    "innerHTML", "innerHTML", "outerHTML", "insertAdjacentHTML", "new DOMParser", "new Image", "new Option",
    "cloneNode", "importNode", "createContextualFragment", "createElement", "createElement", "createElementNS",
  ]);
  assertEquals(found.every((f) => f.fn === "sneak"), true);
});

Deno.test("the check names a maker by where it is: a class, an export default, module-level code after a function", () => {
  const src = [
    "export function setCover(el) {",
    "  return 1;",
    "}",
    "document.createElement(\"img\");",
    "class Box {",
    "  make() {",
    "    return document.createElement(\"div\");",
    "  }",
    "}",
    "export default function () {",
    "  document.createElement(\"p\");",
    "}",
    "export default class {",
    "  a() { return document.createElement(\"b\"); }",
    "}",
    "export function icon() {",
    "  return 1;",
    "}",
    "export { icon as glyph };",
    "const made = [1].map(() => document.createElementNS(SVG, \"svg\"));",
    "Object.assign(made, {",
    "  x: document.createElementNS(SVG, \"g\"),",
    "});",
    "document.createElementNS(SVG, \"use\");",
  ].join("\n");
  const found = makersIn("art.js", src);
  assertEquals(found.map((f) => f.fn), ["", "Box", "default", "default", "made", "", ""]);
  // The listed setCover and icon make nothing here: what follows them is not theirs, so both entries are stale.
  const listed = [
    { file: "art.js", fn: "setCover", what: "createElement", why: "w" },
    { file: "art.js", fn: "icon", what: "createElementNS", why: "w" },
  ];
  assertEquals([unlisted(found, listed).length, stale(found, listed).map((m) => m.fn)], [7, ["setCover", "icon"]]);
});

Deno.test("the check names a type or an interface that mentions a maker by its own name, never the function before it", () => {
  const src = "export function emptyHost() {\n  return 1;\n}\nexport type Doc = { createElement(tag: string): El };\ninterface Made {\n  make: Document[\"createElement\"];\n}";
  assertEquals(makersIn("pageRoots.ts", src).map((f) => f.fn), ["Doc", "Made"]);
});

Deno.test("an entry allows only what it names: a listed function that starts writing markup is caught", () => {
  const found = makersIn("router.js", "export function renderRoute() {\n  root.innerHTML = \"\";\n  root.insertAdjacentHTML(\"beforeend\", s);\n}");
  assertEquals(unlisted(found, MAKERS), [{ file: "router.js", fn: "renderRoute", what: "insertAdjacentHTML" }]);
});

Deno.test("core.js exports none of the DOM builder, the toast, the asks or the router", async () => {
  const core = await MODULES.core();
  assertEquals(NOT_IN_CORE.filter((name) => name in core), []);
});
