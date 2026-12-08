// The nav slot on the page (ADR-049 section 3.1): the plugins' menu entries in the desktop rail, the "On
// this node" group on Home, the dot on the Home tab and the live region. What is decided is in
// navLogic.js (checking, words, announcements, the polling of one entry); this draws it and wires it
// to the registry. Importing this does nothing: app.js calls init().
import { $, $$, h, icon } from "./core.js";
import { extensions, onExtensionsChange, setNavRefresher } from "./extensionsUi.js";
import { extRoute, iconOr } from "./extensionsLogic.js";
import { HOME_DOT_LABEL, createAnnouncer, createNavEntry, entriesAfter, entryView, homeDot, navEntries, reconcile, refreshNavOf } from "./navLogic.js";

/** @type {Map<string, { info: any, entry: ReturnType<typeof createNavEntry> | null, model: any }>} */
const items = new Map();
/** The places entries are drawn: the rail's anchors, and each Home group that is alive. */
const mounts = new Set();
/** @type {any[]} the nav entries in order (package, id) */
let infos = [];
let counter = 0;
/** @type {((text: string) => void) | null} */
let say = null;

const keyOf = (/** @type {any} */ i) => i.pkg + "/" + i.id;

/** Whether the address shows this entry's page. */
function isCurrent(/** @type {any} */ info) {
  const r = extRoute(location.hash);
  return !!r && r.pkg === info.pkg && r.id === info.id;
}

/** An entry's, or a line's, activity indicator: its own shape per state (the glyphs are CSS). */
function indicator(/** @type {string} */ activity, /** @type {number | undefined} */ progress, /** @type {string} */ size) {
  const el = h("span", { class: "nav-ind " + size, "data-a": activity, "aria-hidden": "true" });
  if (activity === "busy" && progress !== undefined) el.style.setProperty("--p", Math.round(progress * 100) + "%");
  if (activity === "busy" && progress === undefined) el.setAttribute("data-indeterminate", "");
  return el;
}

/** One entry: the link (named by its title, described by the hidden summary), then the line buttons beside it. */
function entryEl(/** @type {ReturnType<typeof entryView>} */ v, /** @type {string} */ uid) {
  const titleId = uid + "-t";
  const descId = uid + "-d";
  const lines = v.lines.map((l) =>
    h("span", { class: "nav-line" + (v.notRunning ? " muted" : "") }, [
      v.notRunning ? null : indicator(l.activity, l.progress, "sm"),
      h("span", { class: "nav-text", text: l.text }),
      l.detail ? h("span", { class: "nav-detail", text: l.detail }) : null,
    ]),
  );
  if (v.empty) lines.push(h("span", { class: "nav-line muted" }, [h("span", { class: "nav-text", text: v.empty })]));
  if (v.more > 0) lines.push(h("span", { class: "nav-line muted" }, [h("span", { class: "nav-text", text: "+" + v.more + " more" })]));
  const link = h(
    "a",
    { class: "nav-link", href: v.href, "aria-labelledby": titleId, "aria-describedby": descId, "aria-current": v.current ? "page" : null, "data-fid": v.id + ":link" },
    [
      h("span", { class: "nav-head" }, [icon(iconOr(v.icon, "info")), h("span", { class: "nav-title", id: titleId, text: v.title }), v.activity === "idle" ? null : indicator(v.activity, v.progress, "")]),
      h("span", { class: "nav-lines", "aria-hidden": "true" }, lines),
    ],
  );
  // aria-disabled, not disabled: a disabled button loses the focus, and the line is busy right after the press.
  const acts = h(
    "span",
    { class: "nav-acts" },
    v.lines.map((l) =>
      l.action
        ? h(
            "button",
            {
              type: "button",
              class: "nav-act",
              "aria-label": l.action.label,
              title: l.action.label,
              "aria-disabled": l.busy ? "true" : null,
              "data-fid": l.fid,
              onclick: () => {
                const item = items.get(v.id);
                if (item && item.entry) void item.entry.act(l.action.id, l.key, l.action.label);
              },
            },
            [icon(iconOr(l.action.icon, "info"), "sm")],
          )
        : h("span", { class: "nav-slot" }),
    ),
  );
  return h("div", { class: "nav-ext", "data-activity": v.activity, "data-state": v.notRunning ? "not_running" : "live" }, [link, h("span", { class: "vh", id: descId, hidden: "", text: v.description }), acts]);
}

/** The `data-fid` of what has the focus inside `el`, or null. */
function focusedFid(/** @type {HTMLElement} */ el) {
  const f = document.activeElement;
  return f && el.contains(f) ? /** @type {HTMLElement} */ (f).dataset.fid || null : null;
}

/** Put the focus back on `fid` inside `el`; on the entry's link when that is gone. */
function refocus(/** @type {HTMLElement} */ el, /** @type {string} */ fid) {
  const all = [...el.querySelectorAll("[data-fid]")];
  const target = all.find((e) => /** @type {HTMLElement} */ (e).dataset.fid === fid) || el.querySelector(".nav-link");
  if (target) /** @type {HTMLElement} */ (target).focus();
}

/** @param {any} item */
const viewOf = (item) => entryView(item.info, item.model, { notRunning: item.info.state === "not_running", current: isCurrent(item.info) });

/** Draw what changed: an entry whose view is the same is left alone, a changed one is replaced in place (the focus stays). */
function render() {
  for (const m of mounts) {
    const list = m.kind === "rail" ? entriesAfter(infos, m.anchor) : infos;
    /** @type {Map<string, { sig: string, el: HTMLElement }>} */
    const next = new Map();
    for (const info of list) {
      const v = viewOf(items.get(keyOf(info)));
      const sig = JSON.stringify(v);
      const uid = "nav-" + m.id + "-" + v.id.replace(/[^A-Za-z0-9]/g, "-");
      let c = m.cache.get(v.id);
      if (!c) c = { sig, el: entryEl(v, uid) };
      else if (c.sig !== sig) {
        const fid = focusedFid(c.el);
        const el = entryEl(v, uid);
        if (c.el.parentNode) c.el.replaceWith(el);
        c = { sig, el };
        if (fid) refocus(el, fid);
      }
      next.set(v.id, c);
    }
    m.cache = next;
    const order = [...next.keys()].join("\n");
    if (order !== m.order) {
      m.order = order;
      m.list.replaceChildren(...[...next.values()].map((c) => c.el));
    }
    if (m.kind === "home") m.el.hidden = next.size === 0;
  }
  const activities = [...items.values()].filter((i) => i.model && i.model.status).map((i) => i.model.status.activity);
  const dot = homeDot(activities);
  for (const a of $$('.tabbar a[data-nav="home"]')) {
    const mark = a.querySelector(".nav-dot");
    if (mark) mark.hidden = !dot;
    if (dot) a.setAttribute("aria-label", HOME_DOT_LABEL);
    else a.removeAttribute("aria-label");
  }
}

/** Follow the registry: new entries are made and polled at once, ones that went or changed are stopped. */
function sync() {
  const reg = extensions();
  infos = reg ? navEntries(reg.list()) : [];
  const { create, dispose } = reconcile(items, infos);
  for (const key of dispose) {
    const item = items.get(key);
    if (item && item.entry) item.entry.stop();
    items.delete(key);
  }
  for (const info of create) {
    const key = keyOf(info);
    /** @type {{ info: any, entry: any, model: any }} */
    const item = { info, entry: null, model: null };
    if (info.state === "live" && info.part && info.host) {
      item.entry = createNavEntry({
        info,
        host: info.host,
        onChange: (model, said) => {
          if (items.get(key) !== item) return;
          item.model = model;
          if (said && say) say(said);
          render();
        },
      });
    }
    items.set(key, item);
    if (item.entry) item.entry.start(); // the host's poller pauses with a hidden page and ends with the extension
  }
  for (const info of infos) {
    const item = items.get(keyOf(info));
    if (item) item.info = info;
  }
  render();
}

/**
 * @param {"rail" | "home"} kind
 * @param {HTMLElement} el
 * @param {HTMLElement} list
 * @param {string} anchor
 */
function addMount(kind, el, list, anchor) {
  const m = { id: ++counter, kind, el, list, anchor, order: "", cache: /** @type {Map<string, { sig: string, el: HTMLElement }>} */ (new Map()) };
  mounts.add(m);
  return m;
}

/**
 * The "On this node" group for Home (phone width): the same entries as the rail. It is hidden while there
 * are none. Home mounts it once per view, puts `el` in the page each time it draws, and calls `unmount` when it is left.
 */
export function mountHomeNav() {
  const list = h("div", { class: "nav-list" });
  const headId = "nav-group-h-" + (counter + 1);
  const el = h("section", { class: "nav-group phone-only", "aria-labelledby": headId, hidden: "" }, [h("h2", { id: headId, class: "nav-group-h", text: "On this node" }), list]);
  const m = addMount("home", el, list, "");
  render();
  return { el, unmount: () => void mounts.delete(m) };
}

/** Find the places in the rail, the Home tab's dot and the live region, follow the registry, and draw once. app.js calls it after initExtensions. */
export function init() {
  for (const el of $$("[data-nav-after]")) addMount("rail", el, el, el.dataset.navAfter);
  for (const a of $$('.tabbar a[data-nav="home"]')) a.appendChild(h("span", { class: "nav-dot", "aria-hidden": "true", hidden: "" }));
  const live = $("#nav-live");
  if (live) say = createAnnouncer({ el: live });
  setNavRefresher((pkg) => refreshNavOf(items, pkg)); // host.refreshNav
  window.addEventListener("hashchange", render); // the current entry is marked
  onExtensionsChange(sync);
  sync();
}
