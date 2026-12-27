// The hash router (#262 S5.8, out of core.js): the pages' routes, the one shown, and the event
// subscriptions a page holds while it is shown. Each module registers its routes in its init(), which
// app.js calls; importing this file registers nothing. A page is drawn into `#view`, its host: the router
// empties it, restarts its fade, marks the nav item current, and calls the page's cleanup when it leaves.
import { on } from "./core.js";
import { match, parseHash } from "./routeMatch.js";

const routes = [];
let notFound = null;
let cleanup = null;
let viewOffs = [];

/**
 * Register a view. pattern: "home", "library/:tab?", "album/:name". Optional segments end in "?".
 * viewFn(root, params, query) renders into `root`. It may return a cleanup function, which the
 * router calls before the next render. opts.nav names the nav item to mark current.
 */
export function route(pattern, viewFn, opts = {}) {
  routes.push({ segs: pattern.split("/"), viewFn, nav: opts.nav || pattern.split("/")[0] });
}

/** View (and nav item to highlight) for unknown hashes. */
export function routeFallback(viewFn, opts = {}) {
  notFound = { viewFn, nav: opts.nav || "" };
}

/** Like core.js on(), but removed when the route changes. Use it from inside a viewFn. */
export function onView(evt, fn) {
  const off = on(evt, fn);
  viewOffs.push(off);
  return off;
}

function teardown() {
  for (const off of viewOffs) off();
  viewOffs = [];
  if (cleanup) {
    const fn = cleanup;
    cleanup = null;
    try {
      fn();
    } catch (e) {
      console.error("view cleanup failed", e);
    }
  }
}

/** The route `parts` match, with its params: the first registered that matches, else the fallback, else the first route. */
function resolve(parts) {
  for (const r of routes) {
    const params = match(r.segs, parts);
    if (params) return { viewFn: r.viewFn, nav: r.nav, params };
  }
  if (notFound) return { viewFn: notFound.viewFn, nav: notFound.nav, params: {} };
  return routes.length ? { viewFn: routes[0].viewFn, nav: routes[0].nav, params: {} } : null;
}

/** Leave the page shown and draw the one the address names. */
export function renderRoute() {
  teardown();
  const { parts, query } = parseHash(location.hash);
  const hit = resolve(parts);
  const root = document.querySelector("#view");
  root.innerHTML = "";
  root.classList.remove("on");
  void root.offsetWidth;
  root.classList.add("on");
  const current = hit ? hit.nav : "";
  for (const a of Array.from(document.querySelectorAll("[data-nav]"))) {
    if (a.dataset.nav === current) a.setAttribute("aria-current", "page");
    else a.removeAttribute("aria-current");
  }
  if (hit) {
    const result = hit.viewFn(root, hit.params, query);
    if (typeof result === "function") cleanup = result;
  }
}

/** Draw the page the address names, and again on each change of it. app.js calls it once the modules are up. */
export function startRouter() {
  window.addEventListener("hashchange", () => {
    renderRoute();
    window.scrollTo(0, 0);
  });
  renderRoute();
}

/** How many routes exist, and whether a fallback is set: for tests that importing registers nothing. */
export const routeRegistrations = () => ({ routes: routes.length, fallback: notFound !== null });
