// Mute (ADR-064): the player bar's speaker button reads store.player.muted, which comes from
// GET /api/player and the node's MuteChanged events. Only the store is exercised, and the toast, on an
// in-memory page.
import { Browser, install } from "./fakeBrowser.ts";
import { actions, applyPlayer, handleServerEvent, on, store } from "../static/js/core.js";
import { init as initToast } from "../static/js/toast.js";

const doc = new Browser();
install(doc);
doc.body.append(doc.el("div", { id: "toast" }));
initToast();

function eq(actual, expected) {
  if (actual !== expected) throw new Error("expected " + expected + ", got " + actual);
}

/** How many "player" events `fn` fires. */
function playerEvents(fn) {
  let fired = 0;
  const off = on("player", () => fired++);
  try {
    fn();
  } finally {
    off();
  }
  return fired;
}

const idle = { state: "idle", now: null, queue: [], output: "running" };

Deno.test("the player answer carries the mute; an old node's has none", () => {
  applyPlayer({ ...idle }); // unmuted, whatever a test before left
  eq(playerEvents(() => applyPlayer({ ...idle, muted: true })), 1);
  eq(store.player.muted, true);
  applyPlayer({ ...idle });
  eq(store.player.muted, null);
});

Deno.test("an unmute the node refuses (no speaker) toasts its words and the speaker stays muted", async () => {
  const saved = globalThis.fetch;
  globalThis.fetch = () => Promise.resolve(new Response(JSON.stringify({ error: "No speaker connected" }), { status: 409 }));
  try {
    applyPlayer({ ...idle, muted: true });
    const done = await actions.mute(false);
    eq(done, false);
    eq(store.player.muted, true);
    doc.animate();
    eq(doc.querySelector("#toast-msg").textContent, "No speaker connected");
  } finally {
    globalThis.fetch = saved;
  }
});

Deno.test("a MuteChanged event mutes and unmutes, firing only on a change", () => {
  applyPlayer({ ...idle, muted: false });
  const fired = playerEvents(() => {
    handleServerEvent({ type: "MuteChanged", muted: true });
    handleServerEvent({ type: "MuteChanged", muted: true });
  });
  eq(store.player.muted, true);
  eq(fired, 1);
  handleServerEvent({ type: "MuteChanged", muted: false });
  eq(store.player.muted, false);
});
