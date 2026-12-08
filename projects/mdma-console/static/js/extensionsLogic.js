// @ts-check
// What the console decides about extensions, without a page (ADR-049 sections 3 and 4): the address of an
// extension page, what a page route shows for an extension, how the settings slot merges into the
// Settings index. Tested in tests-js/extensionsLogic.test.js.
import { match, parseHash } from "./routeMatch.js";
import { HOME_LINK, SETTINGS_LINK } from "./links.js";

/** The page route's pattern: `#/ext/<pkg>/<id>[/rest]`. */
export const EXT_ROUTE = "ext/:pkg/:id/*rest";

/**
 * The address of an extension's page.
 * @param {string} pkg
 * @param {string} id
 * @param {string} [rest]
 */
export const extHref = (pkg, id, rest = "") => "#/ext/" + pkg + "/" + id + (rest ? "/" + rest : "");

/**
 * What a location hash says about an extension page: `{ pkg, id, rest }`, or null when it is not one.
 * @param {string} hash
 */
export function extRoute(hash) {
  const params = match(EXT_ROUTE.split("/"), parseHash(hash).parts);
  return params ? { pkg: params.pkg, id: params.id, rest: params.rest } : null;
}

/**
 * What follows `#/ext/<pkg>/<id>/` in the address as it was typed: not decoded (the plugin decodes
 * it, so "a%2Fb" stays one part), and without the query. "" when there is nothing.
 * @param {string} hash
 */
export function rawRest(hash) {
  const path = (hash || "").replace(/^#\/?/, "").split("?")[0];
  return path.split("/").slice(3).join("/");
}

/**
 * @typedef {{ pkg: string, state: string, contributes: any[], parts: { pages: Record<string, any> }, problem?: string | null }} Ext an entry of the extension registry
 * @typedef {import("./links.js").Link} Back
 */

const HOME = HOME_LINK;
const SETTINGS = SETTINGS_LINK;

/**
 * Whether the page drawn for `shown` (its state then: `shownState`) has to be drawn again because the
 * registry now has `now` for the package: another entry (reloaded, dropped, added) or another state.
 * @param {Ext | null} shown
 * @param {string | undefined} shownState
 * @param {Ext | null} now
 */
export const pageChanged = (shown, shownState, now) => shown !== now || (now !== null && now.state !== shownState);

/**
 * A sprite icon name, or `fallback` when the sprite has none of that name (a plugin may name any).
 * `exists` says whether the sprite has a name; by default it asks the page.
 * @param {string | undefined | null} name
 * @param {string} fallback
 * @param {(name: string) => boolean} [exists]
 */
export const iconOr = (name, fallback, exists = (n) => !!document.getElementById("i-" + n)) => (typeof name === "string" && name !== "" && exists(name) ? name : fallback);

/**
 * Run a plugin's view: `view(body, ctx)` may return a cleanup, or a promise of one. The cleanup runs
 * when `life` ends (at once, if it arrives after), and one that throws is reported and does not stop
 * the other cleanups. A view that throws or rejects is told to `onFail(error)`, unless the page was
 * left meanwhile.
 * @param {(body: any, ctx: any) => unknown} view
 * @param {unknown} body
 * @param {unknown} ctx
 * @param {{ gone: boolean, onEnd: (fn: () => void) => unknown }} life
 * @param {(e: unknown) => void} onFail
 */
export function runView(view, body, ctx, life, onFail) {
  /** @param {unknown} cleanup */
  const keep = (cleanup) => {
    if (typeof cleanup !== "function") return;
    life.onEnd(() => {
      try {
        cleanup();
      } catch (e) {
        console.error("extension page cleanup failed", e);
      }
    });
  };
  /** @param {unknown} e */
  const failed = (e) => {
    if (!life.gone) onFail(e);
  };
  try {
    Promise.resolve(view(body, ctx)).then(keep, failed);
  } catch (e) {
    failed(e);
  }
}

/**
 * @typedef {{ key: string, fn: (el: any, ctx: any) => unknown }} PanelPart one panel to mount: `<pkg>:<id>` and the module's function
 */

/**
 * The panels to mount at `mount`: one for each panel contribution there of a live extension whose
 * module gave a function for it (keyed by the contribution's id), ordered by package then id. Not
 * running and broken extensions give none: a panel is hidden until what it needs runs.
 * @param {{ pkg: string, state: string, contributes: any[], parts: { panels?: Record<string, any> } }[]} exts
 * @param {string} mount
 * @returns {PanelPart[]}
 */
export function panelsAt(exts, mount) {
  return exts
    .filter((e) => e.state === "live")
    .flatMap((e) =>
      e.contributes
        .filter((c) => c.slot === "panel" && c.mount === mount && typeof (e.parts.panels || {})[c.id] === "function")
        .map((c) => ({ key: e.pkg + ":" + c.id, fn: /** @type {PanelPart["fn"]} */ ((e.parts.panels || {})[c.id]) })),
    )
    .sort((a, b) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
}

/**
 * Whether the panels drawn (`shown`) are not the ones there are now (`now`): another set, or a panel
 * whose function is another (the extension was loaded again).
 * @param {PanelPart[]} shown
 * @param {PanelPart[]} now
 */
export const panelsChanged = (shown, now) => shown.length !== now.length || shown.some((p, i) => p.key !== now[i].key || p.fn !== now[i].fn);

/**
 * Mount the panels of a mount point into `container` and keep them right: each in a slot of its own
 * (`makeSlot(key)`), run as a view (so a panel that throws or rejects only empties its slot and is told
 * to `onFail`), cleaned up when the set of panels changes and when `life` ends. `subscribe(fn)` tells
 * the registry's changes; `ctx` is what the page documents for its panels (a fresh `life` is added for
 * each draw). Pure: the registry, the container, the slots and the lifetimes come in as arguments.
 * @param {{ mount: string, exts: () => any[], subscribe: (fn: () => void) => () => void, container: { replaceChildren: () => void, appendChild: (k: any) => unknown }, makeSlot: (key: string) => any, lifetime: () => { gone: boolean, onEnd: (fn: () => void) => unknown, end: () => void }, ctx: Record<string, any>, life: { onEnd: (fn: () => void) => unknown }, onFail?: (panel: PanelPart, e: unknown) => void }} p
 */
export function mountPanels({ mount, exts, subscribe, container, makeSlot, lifetime, ctx, life, onFail = () => {} }) {
  /** @type {PanelPart[] | null} */
  let shown = null;
  let drawn = lifetime();
  const draw = () => {
    const now = panelsAt(exts(), mount);
    if (shown && !panelsChanged(shown, now)) return;
    shown = now;
    drawn.end();
    drawn = lifetime();
    const mine = drawn;
    container.replaceChildren();
    for (const panel of now) {
      const slot = makeSlot(panel.key);
      container.appendChild(slot);
      runView(panel.fn, slot, { ...ctx, life: mine }, mine, (e) => {
        slot.replaceChildren();
        console.error("the panel " + panel.key + " failed", e);
        onFail(panel, e);
      });
    }
  };
  life.onEnd(() => drawn.end());
  life.onEnd(subscribe(draw));
  draw();
}

/**
 * After a plugin install: read the extension list now, and once more after `delayMs` (the new plugin's
 * source may not have started when the first look was taken). Resolves when the first is done; a
 * refresh that fails is not an error here.
 * @param {{ refresh: () => unknown, later?: (fn: () => void, ms: number) => unknown, delayMs?: number }} p
 */
export async function refreshAfterInstall({ refresh, later = (fn, ms) => setTimeout(fn, ms), delayMs = 6000 }) {
  later(() => attempt(refresh), delayMs);
  await attempt(refresh);
}

/** @param {() => unknown} refresh */
async function attempt(refresh) {
  try {
    await refresh();
  } catch (e) {
    /* the next look will do */
  }
}

/**
 * Where a page's back link goes: Settings when the extension lists the page there, else Home.
 * @param {Ext} ext
 * @param {string} id
 * @returns {Back}
 */
export const backFor = (ext, id) => (ext.contributes.some((c) => c.slot === "settings" && c.id === id) ? SETTINGS : HOME);

/**
 * What the route `#/ext/<pkg>/<id>` shows for the extension `ext` (null: no such package):
 * - `page`: the module's view, drawn under a back link and the title;
 * - `not_running`: the plugin is installed but its source is not running;
 * - `unavailable`: broken, unknown, no such page, or a module that gave no view for it.
 * @param {Ext | null} ext
 * @param {string} id
 * @returns {{ kind: "page", title: string, back: Back, view: (root: HTMLElement, ctx: any) => unknown } | { kind: "not_running" | "unavailable", title: string, back: Back }}
 */
export function pageOutcome(ext, id) {
  const page = ext && ext.contributes.find((c) => c.slot === "page" && c.id === id);
  if (!ext || !page || ext.state === "broken") return { kind: "unavailable", title: "Unavailable", back: HOME };
  const back = backFor(ext, id);
  if (ext.state === "not_running") return { kind: "not_running", title: page.title, back };
  const view = ext.parts.pages[id];
  if (typeof view !== "function") return { kind: "unavailable", title: page.title, back };
  return { kind: "page", title: page.title, back, view };
}

/** The Settings index's sections, by the manifest's section name. */
const SECTION_TITLES = /** @type {Record<string, string>} */ ({ playback: "Playback", library: "Library", system: "System" });

/** What a not running extension's entries say instead of their own line. */
export const NOT_RUNNING = "Not running";

/**
 * The Settings entries the extensions contribute: `{ section (the index's title), id, icon, title, sub, href, muted }`,
 * by package then id. A not running extension's entry says "Not running" (muted); a broken one has none.
 * @param {Ext[]} exts
 */
export function settingsEntries(exts) {
  return [...exts]
    .sort((a, b) => (a.pkg < b.pkg ? -1 : a.pkg > b.pkg ? 1 : 0))
    .filter((e) => e.state === "live" || e.state === "not_running")
    .flatMap((e) =>
      e.contributes
        .filter((c) => c.slot === "settings" && SECTION_TITLES[c.section])
        .sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0))
        .map((c) => ({
          section: SECTION_TITLES[c.section],
          id: c.id,
          icon: c.icon,
          title: c.title,
          sub: e.state === "not_running" ? NOT_RUNNING : c.sub || "",
          href: extHref(e.pkg, c.id),
          muted: e.state === "not_running",
        })),
    );
}

/**
 * The Settings sections with the extensions' entries added at the end of the section they name. The
 * built-in sections and entries are not changed.
 * @param {[string, any[]][]} sections the built-in sections, [title, entries]
 * @param {Ext[]} exts
 * @returns {[string, any[]][]}
 */
export function mergeSettings(sections, exts) {
  const extra = settingsEntries(exts);
  return sections.map(([title, entries]) => [title, [...entries, ...extra.filter((e) => e.section === title)]]);
}

/**
 * The lines Settings > About shows for extensions that are broken: "mdma-usb's console part is not available: <why>".
 * @param {Ext[]} exts
 */
export const brokenLines = (exts) =>
  exts.filter((e) => e.state === "broken").map((e) => e.pkg + "'s console part is not available" + (e.problem ? ": " + e.problem : ""));
