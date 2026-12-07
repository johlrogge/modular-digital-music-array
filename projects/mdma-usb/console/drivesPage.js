// @ts-check
// The Drives page (ADR-049 section 4): the connected drives, and for each the import into the inbox
// (plan, read it, OK, follow it, done) and eject. A thin view: the logic is `drivesLogic.js`, the
// requests `drivesApi.js`. Text goes in as text, through the host's `h`.
import { focusTarget, sayParts } from "./drivesLogic.js";
import { perform } from "./drivesApi.js";

/** @typedef {import("../../mdma-console/types/host.d.ts").Host} Host */
/** @typedef {import("./drivesLogic.js").PageDrive} PageDrive */
/** @typedef {{ setTimer: (fn: () => void, ms: number) => unknown, clearTimer: (t: unknown) => void, now: () => number }} Clock */

/** How often the page asks while a job works, and while it does not (the answers are from memory). */
export const BUSY_MS = 2000;
export const IDLE_MS = 10000;

/** @type {Clock} */
const browserClock = { setTimer: (fn, ms) => setTimeout(fn, ms), clearTimer: (t) => clearTimeout(/** @type {any} */ (t)), now: () => Date.now() };

/**
 * @param {Host} host
 * @param {ReturnType<typeof import("./drivesApi.js").createDrives>} drives
 * @param {HTMLElement} root
 * @param {Clock} [clock] timers and time, for tests
 * @returns {() => void} the cleanup
 */
export function drivesPage(host, drives, root, clock = browserClock) {
  const { h } = host;
  const life = host.lifetime();
  /** @type {ReturnType<typeof drives.model> | null} */
  let model = null;
  /** @type {string | null} */
  let notice = null;
  /** Keys of the drives an action is under way for. @type {Set<string>} */
  const working = new Set();
  /** Until when the node asked not to be asked again (busy). */
  let retryUntil = 0;
  /** The notice is that the node could not be asked, which the next answer mends. */
  let offline = false;
  let shown = "";
  /** @type {ReturnType<Host["createPoller"]> | null} */
  let poller = null;
  let pollMs = 0;
  /** @type {unknown} */
  let wake = null;

  /** Whether the drive's buttons wait: an action is under way, or the node said to wait. @param {string} key */
  const blocked = (key) => working.has(key) || retryUntil > clock.now();

  /** @param {PageDrive} d @param {{ id: string, label: string, primary?: boolean }} b */
  const button = (d, b) =>
    h("button", {
      class: "btn" + (b.primary ? " primary" : ""),
      type: "button",
      text: b.label,
      "data-k": `${d.key}:${b.id}`,
      // aria-disabled, not disabled: the button keeps the focus, and a click is ignored here
      "aria-disabled": blocked(d.key) ? "true" : null,
      "aria-busy": working.has(d.key) ? "true" : null,
      onclick: () => {
        if (blocked(d.key)) return;
        void act(d, b.id);
      },
    });

  /** @param {PageDrive} d */
  const row = (d) => {
    const head = h("div", { class: "ttl" }, [d.label, d.subtitle ? h("small", { text: d.subtitle }) : null]);
    const state = h("div", { class: "val", text: d.detail });
    const percent = d.progress === undefined ? 0 : Math.round(d.progress * 100);
    const meter = d.progress !== undefined && d.running ? h("div", { class: "meter", role: "progressbar", "aria-label": d.label + " progress", "aria-valuemin": "0", "aria-valuemax": "100", "aria-valuenow": String(percent) }, [h("i", { style: `width:${percent}%` })]) : null;
    // One block under the drive header (not a flex row of the list): the headline, then the details.
    const { head: headline, details } = sayParts(d.lines);
    const said = headline || d.note || d.error ? h("div", { class: "said" }, [headline ? h("p", { class: "said-head", text: headline }) : null, ...details.map((l) => h("p", { class: "said-line", text: l })), d.error ? h("p", { class: "said-line", text: d.error }) : null, d.note ? h("p", { class: "said-line", text: d.note }) : null]) : null;
    return h("div", { class: "list", role: "group", "aria-label": d.label, tabindex: "-1", "data-g": d.key }, [
      h("div", {}, [host.icon("usb"), head, state]),
      meter,
      said,
      h("div", { class: "btn-row" }, d.buttons.map((b) => button(d, b))),
    ]);
  };

  /** What is in the page that can be found by `data-k` and `data-g`, if the page is a real one. @param {string} attr @returns {Element[]} */
  const marked = (attr) => (typeof root.querySelectorAll === "function" ? [...root.querySelectorAll(`[${attr}]`)] : []);

  function render() {
    if (life.gone) return;
    const signature = JSON.stringify([model, notice, [...working], retryUntil > clock.now()]);
    if (signature === shown) return;
    shown = signature;
    // The focus survives a redraw: it goes back to the same button, or else to the same drive.
    const active = root.ownerDocument ? root.ownerDocument.activeElement : null;
    const focused = active && root.contains(active) ? active.getAttribute("data-k") : null;
    host.fill(
      root,
      h("div", { class: "settings-wrap" }, [
        notice ? h("div", { class: "empty", role: "status", text: notice }) : null,
        !model ? h("div", { class: "empty", text: "Loading…" }) : null,
        model && model.empty ? h("div", { class: "empty", text: model.empty }) : null,
        ...(model ? model.drives.map(row) : []),
      ]),
    );
    if (!focused) return;
    const buttons = marked("data-k");
    const target = focusTarget(focused, buttons.map((b) => String(b.getAttribute("data-k"))));
    const el = target ? buttons.find((b) => b.getAttribute("data-k") === target) : marked("data-g").find((g) => g.getAttribute("data-g") === focused.slice(0, focused.lastIndexOf(":")));
    if (el instanceof HTMLElement) el.focus();
  }

  /** (Re)start the poll at `ms`, unless it already runs at it. @param {number} ms */
  function pollEvery(ms) {
    if (poller && pollMs === ms) return;
    if (poller) poller.stop();
    pollMs = ms;
    poller = host.createPoller({
      // always a new look: the page's own poll, and the look after an action, must be current
      fetch: () => drives.load({ fresh: true }),
      // (what comes is drawn by `accept`, which hears every answer, whoever asked)
      onResult: () => {},
      onError: (e) => lost(e),
      intervalMs: ms,
      pauseWhenHidden: true,
    });
    poller.start();
  }

  /** @param {Awaited<ReturnType<typeof drives.load>>} loaded */
  function accept(loaded) {
    if (life.gone) return;
    if (offline) {
      offline = false;
      notice = null;
    }
    model = drives.model(loaded);
    pollEvery(model.busy ? BUSY_MS : IDLE_MS);
    render();
  }

  /** The node did not answer the question about the drives: say so until it does. @param {unknown} e */
  function lost(e) {
    offline = true;
    notice = host.failure("ask the node about the drives", e);
    render();
  }

  /** Look again now. */
  function look() {
    if (poller) poller.poke();
  }

  /** @param {PageDrive} d @param {string} id */
  async function act(d, id) {
    if (id !== "plan" && id !== "start" && id !== "cancel" && id !== "dismiss" && id !== "eject") return;
    working.add(d.key);
    notice = null;
    render();
    const result = id === "eject" ? await drives.eject(d.key) : await perform(host, d, id);
    working.delete(d.key);
    notice = result.notice;
    if (result.retrySeconds) {
      // Busy: do not ask again before the node said it may be free, and do not hammer it. The
      // buttons wait too; when the time is up they are free and the page looks again.
      const seconds = result.retrySeconds;
      retryUntil = clock.now() + seconds * 1000;
      if (wake) clock.clearTimer(wake);
      wake = clock.setTimer(() => {
        wake = null;
        retryUntil = 0;
        render();
        look();
      }, seconds * 1000);
    }
    render();
    look();
  }

  life.onEnd(drives.onLoaded(accept));
  life.onEnd(() => {
    if (poller) poller.stop();
    if (wake) clock.clearTimer(wake);
  });
  render();
  pollEvery(IDLE_MS);
  const known = drives.last();
  if (known) accept(known);
  look();
  return () => life.end();
}
