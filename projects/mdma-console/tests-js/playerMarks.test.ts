/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The full player's macro chips as a root on #p-marks (playerMarks.ts, #262 S5.8) and the bar's output
// warning as the template's link: player.js on an in-memory page with the template's ids, its store and
// events core.js's. A marks event draws the chips again; a press marks the shown track as painted.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals } from "./fakeNode.ts";
import { frames } from "../static/js/ui/frame.ts";
import type { HostElement } from "../static/js/ui/reconcile.ts";
import { startMarks } from "../static/js/playerMarks.ts";
import type { ApiTrack } from "../types/api.d.ts";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const doc = new Browser();
install(doc);
g.setInterval = () => 0;
doc.body.append(doc.el("div", { id: "overlays" }), doc.el("div", { id: "toast" }));
for (const id of ["app", "bar-art", "bar-artist", "bar-kick", "bar-sub", "bar-title", "bar-warn", "mini-prog", "npbar", "p-art", "p-artist", "p-from", "p-kick", "p-marks", "p-meta", "p-tint", "p-title", "player", "scrim"]) {
  doc.body.append(doc.el(id === "p-artist" || id === "bar-warn" ? "a" : "div", { id }));
}
g.location = { hash: "#/home" };

const core = await import("../static/js/core.js");
const player = await import("../static/js/player.js");
core.init();
player.init();

const A = "sha256:" + "a".repeat(64);
const track = (marks: string[]): ApiTrack => ({ hash: A, title: "Song a", artist: "Ann", album: "Al", marks } as unknown as ApiTrack);
const store = core.store as unknown as { tracks: Map<string, ApiTrack>; order: string[]; macros: string[] };
store.tracks = new Map([[A, track([])]]);
store.order = [A];
store.macros = ["warmup", "peak"];

const marked: unknown[][] = [];
core.actions.mark = (...args: unknown[]) => (marked.push(["mark", ...args]), Promise.resolve(true));
core.actions.unmark = (...args: unknown[]) => (marked.push(["unmark", ...args]), Promise.resolve(true));

const chips = () => doc.querySelector("#p-marks")!.children.filter((c): c is El => c instanceof Object && "tag" in (c as object));
const pressed = () => chips().map((c) => [c.textContent, c.getAttribute("aria-pressed"), c.getAttribute("aria-keyshortcuts")]);

Deno.test("while a track plays, a chip per macro mark, pressed when the track has it; a marks event draws them again, the nodes kept", () => {
  core.applyPlayer({ state: "playing", now: A, queue: [], output: "running" });
  doc.animate();
  const first = pressed();
  const nodes = chips();
  store.tracks.set(A, track(["peak"]));
  core.emit("marks", [A]);
  doc.animate();
  assertEquals([first, pressed(), chips().every((c, i) => c === nodes[i])], [
    [["Warmup", "false", "Shift+1"], ["Peak", "false", "Shift+2"]],
    [["Warmup", "false", "Shift+1"], ["Peak", "true", "Shift+2"]],
    true,
  ]);
});

Deno.test("a press marks or unmarks the shown track as the chips painted it", () => {
  core.applyPlayer({ state: "playing", now: A, queue: [], output: "running" });
  store.tracks.set(A, track(["peak"]));
  core.emit("marks", [A]);
  doc.animate();
  marked.splice(0);
  chips()[0]!.click();
  chips()[1]!.click();
  assertEquals(marked, [["mark", A, "Song a", "warmup"], ["unmark", A, "Song a", "peak"]]);
});

Deno.test("idle, no chips", () => {
  core.applyPlayer({ state: "idle", now: null, queue: [A], output: "running" });
  doc.animate();
  assertEquals(chips().length, 0);
});

Deno.test("an output that is down shows the template's warning link in place of the line under the title, and hides it again", () => {
  core.applyPlayer({ state: "playing", now: A, queue: [], output: "absent" });
  const warn = doc.querySelector("#bar-warn")!;
  const down = [warn.hidden, warn.textContent, warn.getAttribute("href"), doc.querySelector("#bar-sub")!.textContent];
  core.applyPlayer({ state: "playing", now: A, queue: [], output: "running" });
  assertEquals([down, warn.hidden, doc.querySelector("#bar-sub")!.textContent], [[false, "No audio output · choose a speaker", "#/settings/speakers", ""], true, "Ann"]);
});

Deno.test("the chips as a root alone: what it is told, drawn in the frame", () => {
  const page = new Browser();
  const host = page.el("div");
  page.body.append(host);
  const tell = startMarks(host as unknown as HostElement, { doc: page, frames: frames((f) => page.frame(f)), report: (e) => { throw e; } });
  tell({ track: true, macros: ["a"], marks: ["a"] });
  page.tick();
  const shown = host.children.length;
  tell({ track: false, macros: ["a"], marks: [] });
  page.tick();
  assertEquals([shown, host.children.length], [1, 0]);
});
