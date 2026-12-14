// Mute (ADR-064): the player bar's speaker button reads store.player.muted, which comes from
// GET /api/player and the node's MuteChanged events. No DOM: only the store is exercised.
import { applyPlayer, handleServerEvent, on, store } from "../static/js/core.js";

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
  eq(playerEvents(() => applyPlayer({ ...idle, muted: true })), 1);
  eq(store.player.muted, true);
  applyPlayer({ ...idle });
  eq(store.player.muted, null);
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
