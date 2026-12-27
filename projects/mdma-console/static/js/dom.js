// The helpers of the shell's template painters (#262 S5.8, out of core.js): the player bar and full player,
// the rail and the nav, which stay server HTML painted by id (ADR-073). Pages are utsikt views; what still
// builds DOM for Recordings and the workbench is domPage.js, and host v1's `h` is core.js's.
import { shown } from "./logic.js";

export const $ = (s, r) => (r || document).querySelector(s);
export const $$ = (s, r) => Array.from((r || document).querySelectorAll(s));

/**
 * Replace el's children with kids, skipping null, undefined and false like `h` does. Use it instead
 * of el.replaceChildren(...) when a child can be absent: the DOM would render those as "null".
 */
export function fill(el, ...kids) {
  el.replaceChildren(...shown(kids));
  return el;
}

const SVG = "http://www.w3.org/2000/svg";

/** An <svg><use> referencing a sprite symbol "#i-<id>". cls: "sm", "fill", ... */
export function icon(id, cls) {
  const s = document.createElementNS(SVG, "svg");
  s.setAttribute("class", "i " + (cls || ""));
  const u = document.createElementNS(SVG, "use");
  u.setAttribute("href", "#i-" + id);
  s.appendChild(u);
  return s;
}

/**
 * Whether the keys belong to what has the focus (`a`, default the active element) rather than to the
 * page: a text field, a menu, a sheet or a dialog.
 */
export function typing(a = document.activeElement) {
  return !!a && (/^(INPUT|TEXTAREA|SELECT)$/.test(a.tagName) || !!a.closest("#menu,[data-layer-sheet],#confirm"));
}

/** Write `text` into `el` only when it changed: a live region announces every write, repeats included. */
export const setText = (el, text) => {
  if (el.textContent !== text) el.textContent = text;
};

/** Paint a toggle button from its view ({ pressed, label, title, icon?, keys? }: logic.js likeView, muteButton); classes stay the caller's. */
export function paintToggle(btn, view) {
  btn.setAttribute("aria-pressed", String(view.pressed));
  btn.setAttribute("aria-label", view.label);
  btn.title = view.title;
  if (view.keys) btn.setAttribute("aria-keyshortcuts", view.keys);
  const use = btn.querySelector("use");
  if (use && view.icon) use.setAttribute("href", "#i-" + view.icon);
}

