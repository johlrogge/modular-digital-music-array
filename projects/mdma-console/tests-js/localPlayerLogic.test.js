// Play locally (headphone listening): start, pause, resume, replace, close, error and ended, and what the
// strip shows. No page, no network, no timers.
import { step, view, closed, isOpen, sourceOf, errorText, formatOf, mimeOf, refused, scrub, PLAY_LOCALLY, ON_THIS_DEVICE, MEDIA_ERR_NETWORK, MEDIA_ERR_SRC_NOT_SUPPORTED } from "../static/js/localPlayerLogic.js";

function eq(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const A = { hash: "sha256:aa", title: "Alpha", artist: "Ann" };
const B = { hash: "sha256:bb", title: "Beta", artist: null };
const run = (...events) => events.reduce(step, closed());

Deno.test("closed: no strip, no source", () => {
  const s = closed();
  eq([isOpen(s), s.src, view(s)], [false, null, null]);
});

Deno.test("start: loading the track's file as stored, and the strip says it is on this device", () => {
  const s = run({ type: "start", track: A });
  eq([s.status, s.src, s.token], ["loading", "/export/sha256%3Aaa", 1]);
  eq(view(s), { kicker: ON_THIS_DEVICE, title: "Alpha", artist: "Ann", button: "pause", label: "Pause", loading: true });
});

Deno.test("the source is the plain download (format original by default), the hash encoded", () => {
  eq(sourceOf("sha256:ab/c"), "/export/sha256%3Aab%2Fc");
});

Deno.test("playing: the element started", () => {
  const s = run({ type: "start", track: A }, { type: "playing" });
  eq([s.status, view(s).button, view(s).loading], ["playing", "pause", false]);
});

Deno.test("pause and resume: the button flips, the source stays", () => {
  const paused = run({ type: "start", track: A }, { type: "playing" }, { type: "pause" });
  eq([paused.status, view(paused).button, view(paused).label, paused.src], ["paused", "play", "Play", "/export/sha256%3Aaa"]);
  const again = step(paused, { type: "resume" });
  eq([again.status, again.src, again.token], ["playing", paused.src, paused.token]);
});

Deno.test("start on the open track carries on: no new source, no new token; paused plays again", () => {
  const playing = run({ type: "start", track: A }, { type: "playing" });
  eq(step(playing, { type: "start", track: A }), playing);
  const paused = step(playing, { type: "pause" });
  const back = step(paused, { type: "start", track: A });
  eq([back.status, back.token, back.src], ["playing", paused.token, paused.src]);
});

Deno.test("replace: another track takes the source and a new token; its unknown artist shows as nothing", () => {
  const s = run({ type: "start", track: A }, { type: "playing" }, { type: "format", token: 1, format: "FLAC" }, { type: "start", track: B });
  eq([s.status, s.src, s.token, s.format], ["loading", "/export/sha256%3Abb", 2, null]);
  eq([view(s).title, view(s).artist], ["Beta", ""]);
});

Deno.test("replace: an answer for the old track is ignored", () => {
  const s = run({ type: "start", track: A }, { type: "start", track: B });
  eq(step(s, { type: "format", token: 1, format: "AIFF" }), s);
  eq(step(s, { type: "error", token: 1, format: "AIFF" }), s);
});

Deno.test("close: no strip and no source, and the element's events after it change nothing", () => {
  const s = run({ type: "start", track: A }, { type: "playing" }, { type: "close" });
  eq([isOpen(s), s.src, view(s)], [false, null, null]);
  for (const e of [{ type: "pause" }, { type: "resume" }, { type: "playing" }, { type: "ended" }]) eq(step(s, e), s);
});

Deno.test("close keeps counting tokens: a later start does not reuse an old one", () => {
  const s = run({ type: "start", track: A }, { type: "close" }, { type: "start", track: A });
  eq([s.status, s.token], ["loading", 2]);
});

Deno.test("error: closes the player with the format in the notice", () => {
  const s = run({ type: "start", track: A }, { type: "error", token: 1, format: "AIFF" });
  eq([isOpen(s), s.src, s.notice], [false, null, "This device can't play this file (AIFF)"]);
});

Deno.test("error: the format learnt earlier names it when the element fails", () => {
  const s = run({ type: "start", track: A }, { type: "format", token: 1, format: "FLAC" }, { type: "error", token: 1, code: MEDIA_ERR_SRC_NOT_SUPPORTED });
  eq(s.notice, "This device can't play this file (FLAC)");
});

Deno.test("error: a fresh start clears the notice", () => {
  const s = run({ type: "start", track: A }, { type: "error", token: 1 }, { type: "start", track: B });
  eq([s.status, s.notice], ["loading", null]);
});

Deno.test("error texts: a gone file, an HTTP failure, a lost connection, an unknown format", () => {
  eq(errorText({ status: 404 }), "That track's file is gone from the node");
  eq(errorText({ status: 503, format: "FLAC" }), "Couldn't load that track (HTTP 503)");
  eq(errorText({ code: MEDIA_ERR_NETWORK, format: "FLAC" }), "Lost the connection while loading that track");
  eq(errorText({}), "This device can't play this file");
});

Deno.test("ended: shows Play; Play starts it again", () => {
  const s = run({ type: "start", track: A }, { type: "playing" }, { type: "ended" });
  eq([s.status, view(s).button, s.src], ["ended", "play", "/export/sha256%3Aaa"]);
  eq(step(s, { type: "resume" }).status, "playing");
});

Deno.test("format: from the download's filename, else its content type", () => {
  eq(formatOf("audio/flac", 'attachment; filename="Ann - Alpha.flac"; filename*=UTF-8\'\'Ann%20-%20Alpha.flac'), "FLAC");
  eq(formatOf("application/octet-stream", 'attachment; filename="x.m4a"'), "M4A");
  eq(formatOf("audio/aiff", null), "AIFF");
  eq(formatOf("audio/mpeg", null), "MP3");
  eq(formatOf("application/octet-stream", null), null);
  eq(formatOf(null, null), null);
});

Deno.test("canPlayType: only a known type answered with \"\" is refused up front", () => {
  eq(mimeOf("AIFF"), "audio/aiff");
  eq(mimeOf("WEIRD"), null);
  eq(refused("audio/aiff", ""), true);
  eq(refused("audio/flac", "maybe"), false);
  eq(refused("audio/flac", "probably"), false);
  eq(refused(null, ""), false);
});

Deno.test("scrubber: position within the duration; an unknown duration is an idle bar", () => {
  eq(scrub(30, 120), { max: 120, at: 30, percent: 25 });
  eq(scrub(200, 120), { max: 120, at: 120, percent: 100 });
  eq(scrub(5, NaN), { max: 0, at: 0, percent: 0 });
  eq(scrub(5, Infinity), { max: 0, at: 0, percent: 0 });
});

Deno.test("the label says where it plays", () => {
  eq(PLAY_LOCALLY, "Play locally");
});
