/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The Recordings page has no player of its own any more (#237 slice 3, ADR-064 S5): a row's Play asks the
// node, and listening on this device is listen along's. recordings.js and the router on an in-memory page;
// fetch is stubbed and every <audio> made is counted.
import { Browser, install } from "./fakeBrowser.ts";
import { assertEquals, settle } from "./fakeNode.ts";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const doc = new Browser();
install(doc);
g.setInterval = () => 0;
const view = doc.el("section", { id: "view", class: "view on" });
doc.body.append(view, doc.el("div", { id: "overlays" }), doc.el("div", { id: "toast" }));
g.location = { hash: "#/recordings" };
let audios = 0;
g.Audio = class {
  constructor() {
    audios++;
  }
};

const part = { name: "ZOOM0001.WAV", duration: "1:00:00", format: "FLAC", size: "1.4 GB", duration_ms: 3_600_000 };
const row = { id: "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9", short_id: "1b2c3d4e", name: "Friday night", title: "Friday night", artist: "DJ Roger", genre: null, description: null, recorded: "2026-03-14", length: "1h30m", parts: [part, { ...part, name: "ZOOM0002.WAV" }], device: "DR-40X", cut_short: false, state: "active", cover_url: null };
const asked: string[] = [];
const posted: unknown[] = [];
g.fetch = (path: string, init?: { method?: string; body?: string }) => {
  asked.push(path);
  if (init?.method === "POST") posted.push([path, init.body ? JSON.parse(init.body) : null]);
  const body = path === "/api/recordings" ? [row] : path === "/api/recordings/pending" ? [] : { error: "not here" };
  return Promise.resolve(new Response(JSON.stringify(body), { status: typeof body === "object" && !Array.isArray(body) ? 404 : 200 }));
};

const core = await import("../static/js/core.js");
const router = await import("../static/js/router.js");
const recordings = await import("../static/js/recordings.js");
core.init(); // the toast that Play's answer says
recordings.init();

Deno.test("a recording's row offers Play on the node, Edit, Export and Delete: no Play locally, no player, no <audio>", async () => {
  router.renderRoute();
  await settle();
  doc.animate();
  const buttons = view.querySelectorAll(".rec-row button").map((b: Any) => b.textContent);
  assertEquals(buttons, ["Play", "Edit", "Export", "Delete"]);
  assertEquals([view.querySelectorAll(".rec-player").length, view.querySelectorAll(".local-strip").length, audios], [0, 0, 0]);
  assertEquals(asked.filter((p) => p.endsWith("/listen")), []);
});

Deno.test("the page is a stack of parts: the head with the Bin link, the extensions' panels, then the saves and the list (#262 S5.6)", async () => {
  router.renderRoute();
  await settle();
  doc.animate();
  const hosts = view.children as Any[];
  assertEquals(hosts.map((h: Any) => h.className), ["", "ext-panels", ""]);
  assertEquals([hosts[0].querySelector("h1").textContent, hosts[0].querySelector("a.btn.ghost").getAttribute("href")], ["Recordings", "#/bin"]);
  assertEquals([hosts[2].children[0].className, hosts[2].querySelector("h2").textContent], ["list", "Recordings 01"]);
});

Deno.test("the row's Play, through the page's own wiring, asks the node to play that recording", async () => {
  router.renderRoute();
  await settle();
  doc.animate();
  view.querySelectorAll(".rec-row button").find((b: Any) => b.textContent === "Play")!.click();
  await settle();
  doc.animate();
  assertEquals(posted, [["/api/preview", { recording: row.id }]]);
});
