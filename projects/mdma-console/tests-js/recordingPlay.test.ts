/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// A recording plays on the node as a held listen (#237 slice 2, ADR-065): the recordings row's Play
// asks the node, the bar names the recording and what Back returns to, and the node's position ticks
// move the bar while it plays. player.js and core.js on an in-memory page with the template's ids;
// fetch is stubbed and the clock stands still.
import { Browser, install } from "./fakeBrowser.ts";
import { assertEquals, settle } from "./fakeNode.ts";
import type { ApiRecording, ApiTrack } from "../types/api.d.ts";

// deno-lint-ignore no-explicit-any
type Any = any;
const g = globalThis as Any;

const doc = new Browser();
install(doc);
g.setInterval = () => 0;
performance.now = () => 1_000;
doc.body.append(doc.el("div", { id: "overlays" }), doc.el("div", { id: "toast" }));
for (const id of ["app", "bar-art", "bar-artist", "bar-kick", "bar-sub", "bar-title", "bar-warn", "mini-prog", "npbar", "p-art", "p-artist", "p-from", "p-kick", "p-marks", "p-meta", "p-tint", "p-title", "player", "scrim"]) {
  doc.body.append(doc.el(id === "p-artist" || id === "bar-warn" ? "a" : "div", { id }));
}
g.location = { hash: "#/recordings" };

const core = await import("../static/js/core.js");
const player = await import("../static/js/player.js");
const { playOnNode } = await import("../static/js/recordings.js");
core.init(); // the toast too
player.init();

const B = "sha256:" + "b".repeat(64);
const UUID = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";
const store = core.store as unknown as { tracks: Map<string, ApiTrack>; order: string[]; player: Any };
store.tracks = new Map([[B, { hash: B, title: "Song b", artist: "Bea", album: "Al", marks: [] } as unknown as ApiTrack]]);
store.order = [B];

const row = (title: string | null): ApiRecording =>
  ({ id: UUID, short_id: "1b2c3d4e", name: title ?? "2026-03-14", title, artist: "DJ Roger", genre: null, description: null, recorded: "2026-03-14", length: "1h02m", parts: [], device: "DR-40X", cut_short: false, state: "active", cover_url: null }) as unknown as ApiRecording;

/** The player as the node answers while recording UUID (titled `title`) plays at `at` ms, held over B at 2:31. */
const playingRecording = (title: string | null, at = 61_000) => ({
  state: "playing",
  now: { recording: UUID },
  queue: [],
  output: "running",
  muted: false,
  position_ms: at,
  duration_ms: 3_726_000,
  preview: { back_to: B, back_at_ms: 151_000, back_transport: "playing" },
  recording: row(title),
});

const text = (id: string) => doc.querySelector("#" + id)!.textContent;
const bar = () => [text("bar-title"), text("bar-sub"), doc.querySelector("#bar-kick")!.hidden];
const progress = () => doc.querySelector("#mini-prog")!.style.width;

Deno.test("the bar names the recording and says it plays, and what Back goes back to", () => {
  core.applyPlayer(playingRecording("Friday night"));
  assertEquals(bar(), ["Friday night", "Playing recording · Back to Song b · 2:31", true]);
  assertEquals([text("p-title"), text("p-kick"), text("p-from")], ["Friday night", "Playing recording", "Back to Song b · 2:31"]);
  // An untitled one is named as the recordings page names it.
  core.applyPlayer(playingRecording(null));
  assertEquals(bar()[0], "2026-03-14");
});

Deno.test("a recording whose details the node could not read still plays in the bar, and says why", () => {
  core.applyPlayer({ ...playingRecording("Friday night"), recording: null, recording_error: "the library: timed out" });
  assertEquals([...bar(), text("p-kick")], [
    "Recording",
    "Playing recording (details unavailable: the library: timed out) · Back to Song b · 2:31",
    true,
    "Playing recording (details unavailable: the library: timed out)",
  ]);
  // The row read again: the note goes.
  core.applyPlayer(playingRecording("Friday night"));
  assertEquals(bar()[1], "Playing recording · Back to Song b · 2:31");
});

Deno.test("the store keeps the key for comparisons and the node's value for a seek", () => {
  core.applyPlayer(playingRecording("Friday night"));
  assertEquals([store.player.now, store.player.ref, store.player.recording.title], ["recording:" + UUID, { recording: UUID }, "Friday night"]);
});

Deno.test("when the track comes back the bar is the track's again", () => {
  core.applyPlayer(playingRecording("Friday night"));
  core.applyPlayer({ state: "playing", now: B, queue: [], output: "running", muted: false, position_ms: 151_000, duration_ms: 300_000, preview: null, recording: null });
  assertEquals([...bar(), store.player.ref, store.player.recording], ["Song b", "Bea", true, B, null]);
});

Deno.test("the node's position ticks move the bar while a recording plays; a late tick of the held track does not", () => {
  core.applyPlayer(playingRecording("Friday night", 0));
  core.handleServerEvent({ type: "PositionUpdate", hash: { recording: UUID }, position_ms: 1_863_000, duration_ms: 3_726_000 });
  const half = progress();
  core.handleServerEvent({ type: "PositionUpdate", hash: B, position_ms: 0, duration_ms: 300_000 });
  assertEquals([half, progress(), store.player.position.hash], ["50%", "50%", B]);
});

Deno.test("a seek while a recording plays names it as the node does, and is sent", async () => {
  core.applyPlayer(playingRecording("Friday night"));
  const sent: unknown[] = [];
  const fetch = g.fetch;
  g.fetch = (path: string, init?: { body?: string }) => {
    sent.push([path, init?.body ? JSON.parse(init.body) : null]);
    return Promise.resolve(new Response(JSON.stringify(playingRecording("Friday night", 120_000)), { status: 200 }));
  };
  try {
    await player.seekTo(120_000);
  } finally {
    g.fetch = fetch;
  }
  assertEquals(sent, [["/api/seek", { to_ms: 120_000, placement: "free", hash: { recording: UUID } }]]);
});

Deno.test("a recording row's Play asks the node to play it, and the toast offers Back", async () => {
  core.applyPlayer({ state: "playing", now: B, queue: [], output: "running", muted: false, position_ms: 151_000, duration_ms: 300_000, preview: null, recording: null });
  const sent: unknown[] = [];
  const fetch = g.fetch;
  g.fetch = (path: string, init?: { body?: string }) => {
    sent.push([path, init?.body ? JSON.parse(init.body) : null]);
    return Promise.resolve(new Response(JSON.stringify(playingRecording("Friday night")), { status: 200 }));
  };
  // The row's Play button gives this (recordingsRoot.test.ts presses it on the page).
  try {
    playOnNode(row("Friday night"));
    await settle();
  } finally {
    g.fetch = fetch;
  }
  doc.animate();
  assertEquals([sent, text("toast-msg"), text("toast-act"), bar()[1]], [
    [["/api/preview", { recording: UUID }]],
    "Playing recording “Friday night”",
    "Back",
    "Playing recording · Back to Song b · 2:31",
  ]);
});
