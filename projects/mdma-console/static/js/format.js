// Text the console shows for numbers and states: durations, counts, times, BPM, sync progress.
// Pure: no DOM, no store, no network. Tested in tests-js/format.test.js.

/** "1 song", "2 songs": a count with its word, plural by adding an s. */
export const plural = (n, w) => n + " " + w + (n === 1 ? "" : "s");

/** A duration in seconds as "m:ss", rounded to the second; never negative. */
export function fmt(secs) {
  const s = Math.max(0, Math.round(secs));
  return Math.floor(s / 60) + ":" + ("0" + (s % 60)).slice(-2);
}

/** The total length of `tracks` as "N min", or "H h M min" from an hour up. */
export function fmtTotal(tracks) {
  const s = tracks.reduce((a, t) => a + (t.duration_secs || 0), 0);
  const m = Math.round(s / 60);
  return m >= 60 ? Math.floor(m / 60) + " h " + (m % 60) + " min" : m + " min";
}

/** "just now", "5 min ago", "3 h ago", "2 days ago", from a time in ms since the epoch. */
export function ago(ms, now = Date.now()) {
  const min = Math.floor(Math.max(0, now - ms) / 60000);
  if (min < 1) return "just now";
  if (min < 60) return min + " min ago";
  if (min < 1440) return Math.floor(min / 60) + " h ago";
  return plural(Math.floor(min / 1440), "day") + " ago";
}

/** The home page's greeting for the hour of the day (0..23). */
export function greeting(hour) {
  if (hour < 5) return "Good night";
  if (hour < 12) return "Good morning";
  if (hour < 18) return "Good afternoon";
  return "Good evening";
}

const PHASES = { fetching: "Fetching", matching: "Matching", syncing: "Downloading", rematching: "Matching", merging: "Merging" };

/** What a running Bandcamp playlist sync `job` is doing: "Downloading 2/5", "Matching", ... */
export const phaseText = (job) => (PHASES[job.phase] || "Syncing") + (job.downloads && job.downloads.queued ? " " + job.downloads.completed + "/" + job.downloads.queued : "");

/** The toast text of a done sync's `report`: "Synced from Bandcamp: +3 −1 ↕2, 2 pending". */
export const reportText = (r) => "Synced from Bandcamp: +" + r.added + " −" + r.removed + " ↕" + r.moved + (r.pending ? ", " + r.pending + " pending" : "");

/** The line under an Up next row's title: artist and duration, whichever the track has ("" for no track). */
export const subOf = (t) => (t ? [t.artist, t.duration_secs ? fmt(t.duration_secs) : null].filter(Boolean).join(" · ") : "");

/** "N songs" and, only when there are any, "k unavailable": the one line for playlist cards and the playlist page. */
export function songCounts(songs, unavailable) {
  return [plural(songs, "song"), unavailable > 0 && unavailable + " unavailable"].filter(Boolean).join(" · ");
}

/** A section heading's count, two digits at least: "07". */
export const paddedCount = (n) => String(n).padStart(2, "0");

/** A track's BPM rounded to a whole number, then `unit` (e.g. " BPM"); "" when it has none. */
export const bpmText = (t, unit = "") => (t.bpm == null ? "" : Math.round(t.bpm) + unit);
