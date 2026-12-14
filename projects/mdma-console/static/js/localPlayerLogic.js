// @ts-check
// Play locally (headphone listening), as pure rules (ADR-040 section 4). No page, no network, no timers;
// localPlayer.js owns the <audio> element and draws the strip.
//
// The local player plays one track in THIS browser on THIS device. It is not the node's player: it never
// sends a playback or preview command, never touches a deck, the queue, Up next or the play facts.
// The audio comes from the plain file download, GET /export/<hash> (format=original, Range seekable).
//
// State, one at a time:
//   closed   no strip, no source;
//   loading  a track is asked for, the element has not started yet;
//   playing  the element plays;
//   paused   the listener paused it (or the browser refused to start without a gesture);
//   ended    it played to its end; Play starts it again from the top.
// A failure (the browser can't play the format, the file is gone) closes the player with a `notice`
// for the toast. Every open is a new `token`: an answer that arrives for an older one is ignored.

/**
 * @typedef {{ hash: string, title?: string | null, artist?: string | null }} LocalTrack
 * @typedef {"closed" | "loading" | "playing" | "paused" | "ended"} LocalStatus
 * @typedef {{
 *   status: LocalStatus,
 *   track: LocalTrack | null,
 *   src: string | null,
 *   token: number,
 *   format: string | null,
 *   notice: string | null,
 * }} LocalState
 * @typedef {{ type: "start", track: LocalTrack }
 *   | { type: "pause" }
 *   | { type: "resume" }
 *   | { type: "playing" }
 *   | { type: "ended" }
 *   | { type: "close" }
 *   | { type: "format", token: number, format: string }
 *   | { type: "error", token: number, format?: string | null, status?: number | null, code?: number | null }} LocalEvent
 */

/** The label of the menu item and the recordings' button. */
export const PLAY_LOCALLY = "Play locally";
/** The kicker of the strip: says where the sound comes out, so it is never mistaken for the node. */
export const ON_THIS_DEVICE = "On this device";

/** The address the element plays: the file as stored (format=original is the route's default). @param {string} hash */
export const sourceOf = (hash) => "/export/" + encodeURIComponent(hash);

/** Nothing open. @param {number} [token] @returns {LocalState} */
export const closed = (token = 0) => ({ status: "closed", track: null, src: null, token, format: null, notice: null });

/** Whether a strip is shown. @param {LocalState} s */
export const isOpen = (s) => s.status !== "closed";

/**
 * The state after `e`. Events about the element (pause, resume, playing, ended) do nothing while closed:
 * dropping the source makes the element say "pause" too, and that must not open anything again.
 * @param {LocalState} s
 * @param {LocalEvent} e
 * @returns {LocalState}
 */
export function step(s, e) {
  switch (e.type) {
    case "start":
      // The same track again, while it is open: carry on (play it if paused); nothing is fetched again.
      if (isOpen(s) && s.track && s.track.hash === e.track.hash) return s.status === "playing" || s.status === "loading" ? s : { ...s, status: "playing" };
      // A new track (or the first): the old source is dropped, a new token stales whatever was in flight.
      return { status: "loading", track: e.track, src: sourceOf(e.track.hash), token: s.token + 1, format: null, notice: null };
    case "pause":
      return s.status === "playing" || s.status === "loading" ? { ...s, status: "paused" } : s;
    case "resume":
      return s.status === "paused" || s.status === "ended" ? { ...s, status: "playing" } : s;
    case "playing":
      return isOpen(s) ? { ...s, status: "playing" } : s;
    case "ended":
      return isOpen(s) ? { ...s, status: "ended" } : s;
    case "close":
      return closed(s.token);
    case "format":
      return isOpen(s) && e.token === s.token ? { ...s, format: e.format } : s;
    case "error":
      if (!isOpen(s) || e.token !== s.token) return s;
      return { ...closed(s.token), notice: errorText({ format: e.format || s.format, status: e.status, code: e.code }) };
  }
  return s;
}

/**
 * What the strip shows, or null for no strip. `button` is the icon id and `label` the words of the one
 * play/pause button: pause while it plays or loads, play otherwise.
 * @param {LocalState} s
 */
export function view(s) {
  if (!isOpen(s) || !s.track) return null;
  const going = s.status === "playing" || s.status === "loading";
  return {
    kicker: ON_THIS_DEVICE,
    title: (s.track.title || "Unknown track"),
    artist: s.track.artist || "",
    button: going ? "pause" : "play",
    label: going ? "Pause" : "Play",
    loading: s.status === "loading",
  };
}

/** The element's MediaError codes (HTMLMediaElement). */
export const MEDIA_ERR_NETWORK = 2;
export const MEDIA_ERR_DECODE = 3;
export const MEDIA_ERR_SRC_NOT_SUPPORTED = 4;

/**
 * The toast for a failure. A known HTTP failure of the file says that; a network error says the
 * connection; anything else is the device refusing the format, named when it is known.
 * @param {{ format?: string | null, status?: number | null, code?: number | null }} f
 */
export function errorText({ format, status, code }) {
  if (status === 404) return "That track's file is gone from the node";
  if (status && status >= 400) return "Couldn't load that track (HTTP " + status + ")";
  if (code === MEDIA_ERR_NETWORK) return "Lost the connection while loading that track";
  return "This device can't play this file" + (format ? " (" + format + ")" : "");
}

/** MIME types for the formats the library holds, by file extension, for canPlayType. */
const MIME = {
  FLAC: "audio/flac",
  MP3: "audio/mpeg",
  AIFF: "audio/aiff",
  AIF: "audio/aiff",
  WAV: "audio/wav",
  OGG: "audio/ogg",
  OPUS: "audio/ogg; codecs=opus",
  M4A: "audio/mp4",
  AAC: "audio/aac",
};

/** The MIME type to ask canPlayType about, or null when unknown (then only playing it tells). @param {string | null} format */
export const mimeOf = (format) => (format && /** @type {Record<string, string>} */ (MIME)[format]) || null;

/**
 * The format of the download, upper case ("FLAC", "AIFF"), from its headers: the extension of the
 * filename in Content-Disposition (the node names it after the stored file), else the Content-Type's
 * subtype. null when neither says.
 * @param {string | null} contentType
 * @param {string | null} disposition
 */
export function formatOf(contentType, disposition) {
  const name = disposition && /filename="([^"]*)"/i.exec(disposition);
  const ext = name && /\.([A-Za-z0-9]{1,5})$/.exec(name[1]);
  if (ext) return ext[1].toUpperCase();
  const sub = contentType && /^audio\/(?:x-)?([a-z0-9]+)/i.exec(contentType.trim());
  if (!sub) return null;
  const s = sub[1].toUpperCase();
  return s === "MPEG" ? "MP3" : s;
}

/**
 * Whether to give up before playing: only when the type is known and the browser says outright it
 * can't ("" from canPlayType). "maybe" and "probably" are tried; an unknown type is tried too.
 * @param {string | null} mime
 * @param {string} answer canPlayType's answer for `mime`
 */
export const refused = (mime, answer) => !!mime && answer === "";

/**
 * The scrubber: where it is and how far it goes, in seconds, and the times beside it. A duration the
 * element does not know yet (NaN, Infinity) is 0, and the bar does nothing until it is known.
 * @param {number} current
 * @param {number} duration
 */
export function scrub(current, duration) {
  const max = Number.isFinite(duration) && duration > 0 ? duration : 0;
  const at = Math.max(0, Math.min(max, Number.isFinite(current) ? current : 0));
  return { max, at, percent: max ? Math.round((at / max) * 1000) / 10 : 0 };
}
