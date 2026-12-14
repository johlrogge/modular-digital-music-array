// What the Drives extension's tests share: comparing, a scripted node, and a page mounted on a fake
// host with timers fired by hand. Not shipped.
import { createDrives } from "../drivesApi.js";
import { drivesPage } from "../drivesPage.js";
import { fakeHost } from "../../../mdma-console/tests-js/fixtures/fakeHost.js";
import { devicesAnswer, entry, statusAnswer } from "./fixtures.js";

export function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

/** A node: answers the two polls from `devices` and `status`, and anything else with `others` (or the status). */
export function node({ devices = [entry("sda1")], status = null, lines = [], others = {} } = {}) {
  return (request) => {
    const key = request.type + ":" + request.op;
    if (key in others) return others[key];
    if (key === "Devices:ListDevices") return devicesAnswer(devices);
    if (key === "Devices:Eject") return { type: "Devices", data: { op: "Ejected", device: request.device, name: "MUSIC" } };
    if (key.startsWith("Import:")) return statusAnswer(status, lines);
    throw new Error("unexpected " + key);
  };
}

export const asked = (host) => host.calls.map((c) => c.request);
export const tick = () => new Promise((r) => setTimeout(r, 0));

/** The timers a poller and the page ask for, to be fired by hand; the clock is theirs too. */
export function clock() {
  const c = {
    at: 0,
    timers: [],
    setTimer(fn, ms) {
      const t = { fn, ms, cleared: false, fired: false };
      c.timers.push(t);
      return t;
    },
    clearTimer(t) {
      t.cleared = true;
    },
    now: () => c.at,
    hidden: () => false,
    onVisibility: () => () => {},
    /** The timers still waiting. */
    live: () => c.timers.filter((t) => !t.cleared && !t.fired),
    /** Fire the timer waiting with `ms`. */
    fire(ms) {
      const t = c.live().find((x) => x.ms === ms);
      if (!t) throw new Error("no timer waits " + ms + " ms: " + JSON.stringify(c.live().map((x) => x.ms)));
      t.fired = true;
      t.fn();
    },
  };
  return c;
}

/** Every node of a fake host's tree, depth first. */
export function* walk(node) {
  if (Array.isArray(node)) for (const n of node) yield* walk(n);
  else if (node && typeof node === "object") {
    yield node;
    yield* walk(node.kids);
  }
}
export const buttonsOf = (root) => [...walk(root.kids)].filter((n) => n.tag === "button");
export const textsOf = (root) => [...walk(root.kids)].map((n) => n.attrs?.text).filter(Boolean);
export const labels = (root) => buttonsOf(root).map((b) => b.attrs.text);
export const press = (root, label) => buttonsOf(root).find((b) => b.attrs.text === label).attrs.onclick();

export async function mount(script, { confirms, clk = clock() } = {}) {
  const host = fakeHost({ script, confirms, env: clk });
  const drives = createDrives(host);
  const root = { kids: [] };
  const cleanup = drivesPage(host, drives, root, clk);
  await tick();
  return { host, drives, root, cleanup, clk };
}

