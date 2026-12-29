// Console extensions in the page (ADR-049): the registry, the host the plugins get, the route
// `#/ext/<pkg>/<id>[/rest]` and what the Settings slot and About ask of them. The decisions are in
// extensionsLogic.js and the loader in extensions.js; this wires them to the page.
//
// The nav slot (navUi.ts) hooks in here: it subscribes with onExtensionsChange() and reads `extensions().list()`
// (each entry's `contributes`, `parts.nav` and `host`), draws the entries and polls through the host's
// createPoller, which stops when the extension is dropped.
import { api } from "./core.js";
import { fill, icon } from "./dom.js";
import { confirmDlg } from "./overlays.js";
import { toast } from "./toast.js";
import { route } from "./router.js";
import { loadingNote, note } from "./listViews.js";
import { emptyHost, mountPage, mountRoot } from "./pageRoots.js";
import { headViews } from "./pageHead.js";
import { pageWorld } from "./pageFrames.js";
import { formatBytes, formatDuration } from "./format.js";
import { createPoller, followJob, lifetime } from "./poll.js";
import { createHost, h } from "./host.js";
import { browserImporter, createExtensions } from "./extensions.js";
import { EXT_ROUTE, brokenLines, iconOr, mergeSettings, mountPanels as mountPanelsOf, pageChanged, pageOutcome, rawRest, refreshAfterInstall, runView } from "./extensionsLogic.js";

/** @type {ReturnType<typeof createExtensions> | null} */
let registry = null;

/** The console's functions an extension's host is made of. */
const CORE = {
  h,
  fill,
  icon,
  toast,
  confirmDlg,
  lifetime,
  createPoller,
  followJob,
  formatBytes,
  formatDuration,
  navigate: (/** @type {string} */ hash) => {
    if (typeof hash === "string" && hash.startsWith("#/")) location.hash = hash;
  },
  refreshNav: (/** @type {string} */ pkg) => navRefresher(pkg),
};

/** What `host.refreshNav` does: the nav slot (navUi.ts, which imports this file) sets it in init(). */
let navRefresher = (/** @type {string} */ _pkg) => {};

/** The nav slot says how to poll one extension's entries now. @param {(pkg: string) => void} fn */
export const setNavRefresher = (fn) => {
  navRefresher = fn;
};

/** The registry. Null until init() has run. */
export const extensions = () => registry;

/** Make the registry and register the page route. app.js calls it before the router starts; nothing is fetched yet. */
export function init() {
  registry = createExtensions({
    fetchList: () => api("/api/extensions"),
    importer: browserImporter,
    makeHost: (pkg, life) => createHost({ pkg, core: CORE, fetch: (path, init) => fetch(path, init), life }),
  });
  route(EXT_ROUTE, viewExtPage, { nav: "ext" });
}

/** Load the extensions, without waiting for them, and look again on a route change at most every 30 s. app.js calls it once the shell is up. */
export function startExtensions() {
  if (!registry) return;
  const reg = registry;
  window.addEventListener("hashchange", () => void reg.refreshIfStale());
  void reg.refresh();
}

/** Read the list again now, and once more shortly after (Updates calls it when a plugin install ends, before its source is up). Resolves when the first is loaded. */
export const refreshExtensions = () => (registry ? refreshAfterInstall({ refresh: () => registry && registry.refresh() }) : Promise.resolve());

/** Be told when an extension was added, dropped or changed state. Returns the way to stop. */
export const onExtensionsChange = (/** @type {() => void} */ fn) => (registry ? registry.subscribe(fn) : () => {});

/** The Settings sections with the extensions' entries merged in; a plugin's icon the sprite has not gets the info icon. */
export const settingsSections = (/** @type {[string, any[]][]} */ sections) =>
  mergeSettings(sections, registry ? registry.list() : []).map(([title, entries]) => [title, entries.map((e) => (e.href ? { ...e, icon: iconOr(e.icon, "info") } : e))]);

/** The lines About shows for extensions that are broken, once the first load is over. */
export async function brokenExtensionLines() {
  if (!registry) return [];
  await registry.ready;
  return brokenLines(registry.list());
}

/**
 * The panel slot (ADR-049 section 3): fill `container`, a mount point of a built-in page, with the panels
 * of every live extension that contributes to `mount`, and keep it right as the registry changes.
 * `ctx` is what that page documents for its panels (the recordings page: `recordingEnded()`); `life`
 * is the page's, which cleans the panels when the page is left.
 * @param {string} mount
 * @param {HTMLElement} container
 * @param {Record<string, any>} ctx
 * @param {{ onEnd: (fn: () => void) => unknown }} life
 */
export function mountPanels(mount, container, ctx, life) {
  const reg = registry;
  if (!reg) return;
  mountPanelsOf({
    mount,
    exts: () => reg.list(),
    subscribe: (fn) => reg.subscribe(fn),
    container,
    makeSlot: (key) => emptyHost(document, { attrs: { class: "ext-panel", "data-panel": key } }),
    lifetime,
    ctx,
    life,
  });
}

/**
 * A plugin page's frame: its head (back and title) once the registry knows the page, and a note in place
 * of the plugin's view while it loads, can't run or failed (`note`: "loading", [title, text] or null).
 * @param {{ head: { back: { href: string, text: string }, title: string } | null, note: "loading" | readonly [string, string] | null }} frame
 */
const frameView = (frame) => [
  ...(frame.head ? headViews(frame.head.back, frame.head.title) : []),
  ...(frame.note === "loading" ? [loadingNote()] : frame.note ? [note(frame.note[0], frame.note[1])] : []),
];

/**
 * The route `#/ext/<pkg>/<id>[/rest]`: waits for the registry, then draws the plugin's page. A page of two
 * parts: the frame (a root: frameView) and the plugin's own DOM, in a host of its own (host v1). `reg` is the
 * page's registry (tests give their own).
 */
export function viewExtPage(/** @type {HTMLElement} */ root, /** @type {Record<string, string>} */ params, /** @type {Record<string, string | true>} */ query, reg = /** @type {NonNullable<typeof registry>} */ (registry)) {
  const life = lifetime(); // the page's, ended by the router when it is left
  /** The life of what is drawn now: ended when the page is drawn again, and when it is left. */
  let drawn = lifetime();
  life.onEnd(() => drawn.end());
  /** @type {ReturnType<NonNullable<typeof registry>["get"]>} */
  let shown = null;
  /** @type {string | undefined} */
  let shownState;
  const world = pageWorld();
  /** @type {import("./pageRoots.ts").Root<any> | null} */
  let frame = null;
  /** @type {HTMLElement} */
  let body = /** @type {any} */ (null);
  life.onEnd(
    mountPage(/** @type {any} */ (root), [
      (host) => {
        frame = mountRoot(host, { init: { state: { head: null, note: "loading" }, effects: [] }, update: (_s, a) => ({ state: a.frame, effects: [] }), view: frameView }, world, () => {});
        return frame.stop;
      },
      (host) => void (body = /** @type {any} */ (host)),
    ], world.doc),
  );

  const draw = () => {
    drawn.end();
    drawn = lifetime();
    const mine = drawn;
    shown = reg.get(params.pkg);
    shownState = shown ? shown.state : undefined;
    body.replaceChildren();
    const out = pageOutcome(shown, params.id);
    const head = { back: out.back, title: out.title };
    const say = (/** @type {readonly [string, string] | null} */ note) => frame?.dispatch({ type: "frame", frame: { head, note } });
    if (out.kind === "not_running") return void say(["Not running", "This is installed, but the part of the node it needs is not running."]);
    if (out.kind === "unavailable") return void say(["This page is unavailable", "Nothing on this node provides it."]);
    say(null);
    // `rest` is as typed in the address: the plugin decodes it.
    runView(out.view, body, { params: query, rest: rawRest(location.hash), life: mine }, mine, (e) => {
      body.replaceChildren();
      say(["This page could not be shown", e instanceof Error ? e.message : String(e)]);
    });
  };

  reg.ready.then(() => {
    if (life.gone) return;
    draw();
    // The registry may change under an open page: the plugin was upgraded, stopped, or removed.
    life.onEnd(
      reg.subscribe(() => {
        if (pageChanged(shown, shownState, reg.get(params.pkg))) draw();
      }),
    );
  });
  return life.end;
}
