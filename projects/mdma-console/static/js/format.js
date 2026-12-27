// @ts-check
// Text the console shows for numbers and states: durations, counts, times, BPM, sync progress.
// Pure: no DOM, no store, no network. Tested in tests-js/format.test.js.

/**
 * "1 song", "2 songs": a count with its word, plural by adding an s.
 * @param {number} n
 * @param {string} w
 */
export const plural = (n, w) => n + " " + w + (n === 1 ? "" : "s");

/**
 * A duration in seconds as "m:ss", rounded to the second; never negative.
 * @param {number} secs
 */
export function fmt(secs) {
  const s = Math.max(0, Math.round(secs));
  return Math.floor(s / 60) + ":" + ("0" + (s % 60)).slice(-2);
}

/**
 * Milliseconds as "m:ss": a position floors, the time left is "ceil", a length is "round".
 * @param {number} ms
 * @param {"floor" | "ceil" | "round"} [round]
 */
export const fmtMs = (ms, round = "floor") => fmt(Math[round](ms / 1000));

/**
 * The time left as "-m:ss"; "-0:00" when the length is unknown (0).
 * @param {number} posMs
 * @param {number} durMs
 */
export const remainingText = (posMs, durMs) => "-" + (durMs ? fmtMs(durMs - posMs, "ceil") : "0:00");

/**
 * A position in a track as "m:ss / m:ss" (position, then length), or just the position when the length is unknown (0).
 * @param {number} posMs
 * @param {number} totalMs
 */
export const clockText = (posMs, totalMs) => fmtMs(posMs) + (totalMs ? " / " + fmtMs(totalMs, "round") : "");

/**
 * A length in seconds as "m:ss", or "h:mm:ss" from an hour up; rounded to the second, never negative.
 * @param {number} secs
 */
export function formatDuration(secs) {
  const s = Math.max(0, Math.round(secs));
  if (s < 3600) return fmt(s);
  return Math.floor(s / 3600) + ":" + ("0" + Math.floor((s % 3600) / 60)).slice(-2) + ":" + ("0" + (s % 60)).slice(-2);
}

/**
 * A size in bytes in decimal units, like the node's: "512 B", "1.4 GB".
 * @param {number} bytes
 */
export function formatBytes(bytes) {
  const units = ["B", "kB", "MB", "GB", "TB"];
  let n = Math.max(0, bytes);
  let i = 0;
  while (n >= 1000 && i < units.length - 1) {
    n /= 1000;
    i++;
  }
  return (i ? n.toFixed(1) : String(Math.round(n))) + " " + units[i];
}

/**
 * The total length of `tracks` as "N min", or "H h M min" from an hour up.
 * @param {{ duration_secs?: number | null }[]} tracks
 */
export function fmtTotal(tracks) {
  const s = tracks.reduce((a, t) => a + (t.duration_secs || 0), 0);
  const m = Math.round(s / 60);
  return m >= 60 ? Math.floor(m / 60) + " h " + (m % 60) + " min" : m + " min";
}

/**
 * "just now", "5 min ago", "3 h ago", "2 days ago", from a time in ms since the epoch.
 * @param {number} ms
 * @param {number} [now]
 */
export function ago(ms, now = Date.now()) {
  const min = Math.floor(Math.max(0, now - ms) / 60000);
  if (min < 1) return "just now";
  if (min < 60) return min + " min ago";
  if (min < 1440) return Math.floor(min / 60) + " h ago";
  return plural(Math.floor(min / 1440), "day") + " ago";
}

/**
 * The home page's greeting for the hour of the day (0..23).
 * @param {number} hour
 */
export function greeting(hour) {
  if (hour < 5) return "Good night";
  if (hour < 12) return "Good morning";
  if (hour < 18) return "Good afternoon";
  return "Good evening";
}

const HOUR_MS = 3600000;

/**
 * How many ms from `now` to the next hour's turn on the local clock (the greeting's next chance to change),
 * the clock `offset` minutes ahead of UTC at `now` (Date's own zone by default). When the clocks change, they
 * change at such a turn, so the wait ends at the change: the clock then reads another hour (forward) or the
 * same hour again (back), and the next wait is reckoned from there. A zone a half or quarter hour off UTC
 * turns its hours there too.
 * @param {Date} now
 * @param {(at: Date) => number} [offset]
 */
export function untilNextHour(now, offset = (at) => -at.getTimezoneOffset()) {
  const local = now.getTime() + offset(now) * 60000;
  return HOUR_MS - (((local % HOUR_MS) + HOUR_MS) % HOUR_MS);
}

/** @type {Record<string, string>} */
const PHASES = { fetching: "Fetching", matching: "Matching", syncing: "Downloading", rematching: "Matching", merging: "Merging" };

/**
 * What a running Bandcamp playlist sync `job` is doing: "Downloading 2/5", "Matching", ...
 * @param {{ phase: string, downloads?: { queued: number, completed: number } | null }} job
 */
export const phaseText = (job) => (PHASES[job.phase] || "Syncing") + (job.downloads && job.downloads.queued ? " " + job.downloads.completed + "/" + job.downloads.queued : "");

/**
 * The toast text of a done sync's `report`: "Synced from Bandcamp: +3 −1 ↕2, 2 pending".
 * @param {{ added: number, removed: number, moved: number, pending?: number }} r
 */
export const reportText = (r) => "Synced from Bandcamp: +" + r.added + " −" + r.removed + " ↕" + r.moved + (r.pending ? ", " + r.pending + " pending" : "");

/**
 * The line under an Up next row's title: artist and duration, whichever the track has ("" for no track).
 * @param {{ artist?: string | null, duration_secs?: number | null } | null | undefined} t
 */
export const subOf = (t) => (t ? [t.artist, t.duration_secs ? fmt(t.duration_secs) : null].filter(Boolean).join(" · ") : "");

/**
 * "N songs" and, only when there are any, "k unavailable": the one line for playlist cards and the playlist page.
 * @param {number} songs
 * @param {number} unavailable
 */
export function songCounts(songs, unavailable) {
  return [plural(songs, "song"), unavailable > 0 && unavailable + " unavailable"].filter(Boolean).join(" · ");
}

/**
 * A section heading's count, two digits at least: "07".
 * @param {number} n
 */
export const paddedCount = (n) => String(n).padStart(2, "0");

/**
 * A track's BPM rounded to `digits` decimals (a whole number by default), then `unit` (e.g. " BPM"); "" when it has none.
 * @param {{ bpm?: number | null }} t
 * @param {string} [unit]
 * @param {number} [digits]
 */
export const bpmText = (t, unit = "", digits = 0) => (t.bpm == null ? "" : t.bpm.toFixed(digits) + unit);
