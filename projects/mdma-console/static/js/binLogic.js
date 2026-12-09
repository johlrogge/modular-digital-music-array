// @ts-check
// The bin's decisions and words (ADR-055): how a binned track is named, what the purge and empty
// questions say, how the track bin's refusals read, what an empty of every kind reports, and the
// set operations of moving tracks to the bin and back. Pure: the requests come in as arguments, so
// nothing here touches the page. bin.js and binView.js draw it. Tested in tests-js/binLogic.test.js.
import { plural, formatBytes, ago } from "./format.js";
import { reason } from "./errors.js";
import { refusalsFrom } from "./destructive.js";
import { BIN_REFUSALS } from "./recordingsLogic.js";
import { NOT_RUNNING } from "./navLogic.js";

/**
 * @typedef {import("./errors.js").Failure} Failure
 * @typedef {{ hash: string, artist: string | null, title: string | null, binned_at: string, bytes: number, playlist_refs: number }} BinnedTrack a row of GET /api/bin/tracks
 * @typedef {{ tracks: number, trackBytes: number, playlists: number, recordings: number, archived?: number }} BinCounts
 * @typedef {{ kind: "tracks" | "playlists" | "recordings", answer?: any, error?: Failure }} EmptyResult what one kind's empty route did: its answer, or why it failed
 */

/** What the console says when a restore finds the track purged (409, reason "purged"). */
export const PURGED_HINT = "Its audio was purged; add the file again to bring it back.";

/**
 * A binned track's name: "Title – Artist", whichever it has.
 * @param {{ artist: string | null, title: string | null }} row
 */
export const trackLabel = (row) => [row.title, row.artist].filter(Boolean).join(" – ") || "Untitled track";

/** @param {BinnedTrack} row */
export const trackPurgeTitle = (row) => "Purge “" + trackLabel(row) + "”?";

/**
 * The purge question's text (ADR-055): the audio goes for good, and the playlists that name the track
 * will show it as unavailable.
 * @param {BinnedTrack} row
 */
export function trackPurgeText(row) {
  const refs = row.playlist_refs;
  const base = "The audio file (" + formatBytes(row.bytes) + ") is deleted for good and cannot be undone.";
  if (!refs) return base;
  return base + " It is in " + plural(refs, "playlist") + "; " + (refs === 1 ? "that line" : "those lines") + " will show as unavailable.";
}

/**
 * The line under a binned track: artist, when it was binned, its size and the playlists it is in.
 * @param {BinnedTrack} row
 * @param {number} [now]
 */
export function trackBinSub(row, now = Date.now()) {
  const at = Date.parse(row.binned_at);
  return [row.artist, Number.isNaN(at) ? "" : ago(at, now), formatBytes(row.bytes), row.playlist_refs ? "in " + plural(row.playlist_refs, "playlist") : ""].filter(Boolean).join(" · ");
}

/**
 * What is in the bin, from the three lists (`recordings` is null when that source is not running).
 * Only recordings in state "binned" count: the recordings' list also holds purged ones, whose audio is already gone.
 * @param {{ tracks: BinnedTrack[], playlists: unknown[], recordings: { state: string }[] | null }} lists
 * @returns {BinCounts}
 */
export const binCounts = ({ tracks, playlists, recordings }) => ({
  tracks: tracks.length,
  trackBytes: tracks.reduce((sum, t) => sum + t.bytes, 0),
  playlists: playlists.length,
  recordings: recordings ? recordings.filter((r) => r.state === "binned").length : 0,
});

/**
 * The question before "Empty bin" (ADR-055 §10): each kind that has something, the tracks with their
 * size, and, when the number is known and not zero, the archived duplicate copies that are kept.
 * @param {BinCounts} c
 */
export function emptyConfirm(c) {
  const parts = [];
  if (c.tracks) parts.push(plural(c.tracks, "track") + " (" + formatBytes(c.trackBytes) + ")");
  if (c.playlists) parts.push(plural(c.playlists, "playlist"));
  if (c.recordings) parts.push(plural(c.recordings, "recording"));
  const kept = !c.archived ? "" : c.archived === 1 ? " 1 archived duplicate copy is kept." : " " + c.archived + " archived duplicate copies are kept.";
  return { title: "Empty the bin?", text: "Deletes for good: " + parts.join(", ") + ". This cannot be undone." + kept };
}

/** The kinds of the bin, in the order the page shows and empties them. */
export const KINDS = /** @type {const} */ (["tracks", "playlists", "recordings"]);

/**
 * @typedef {{ list: any[] } | { absent: true } | { failed: true } | undefined} SectionState one section's last answer: its rows, "not running", "could not be listed", or none yet
 */

/**
 * What "Empty bin" would do, from what each section last said: `ready` once every kind has answered
 * and none failed to list (nothing is deleted that was not shown); `counts` of what is there; `kinds`
 * the kinds that have something (a source that is not running has nothing).
 * @param {{ tracks?: SectionState, playlists?: SectionState, recordings?: SectionState }} states
 */
export function emptyPlan(states) {
  const lists = { tracks: /** @type {any[]} */ ([]), playlists: /** @type {any[]} */ ([]), recordings: /** @type {any[] | null} */ (null) };
  let ready = true;
  for (const kind of KINDS) {
    const s = /** @type {any} */ (states[kind]);
    if (!s || s.failed) ready = false;
    else if (s.list) lists[kind] = s.list;
  }
  const counts = binCounts(lists);
  return { ready, counts, kinds: ready ? KINDS.filter((k) => counts[k]) : [] };
}

/**
 * Empty each of `kinds` in turn with `perform[kind]()`; a failure is kept in its result and the next
 * kind still runs.
 * @param {("tracks" | "playlists" | "recordings")[]} kinds
 * @param {Record<string, () => Promise<any>>} perform
 * @returns {Promise<EmptyResult[]>}
 */
export async function emptyKinds(kinds, perform) {
  /** @type {EmptyResult[]} */
  const results = [];
  for (const kind of kinds) {
    try {
      results.push({ kind, answer: await perform[kind]() });
    } catch (caught) {
      results.push({ kind, error: /** @type {Failure} */ (caught) });
    }
  }
  return results;
}

/** The 409 and 500 refusals of the track bin routes, by the `reason` they carry (the `reasons` of destructive.js's helpers). */
export const TRACK_REFUSALS = refusalsFrom({
  purged: () => PURGED_HINT,
  busy: () => "The library is busy; try again in a moment.",
  not_binned: () => "That track is not in the bin.",
  purge_failed: (body) => {
    const done = body.done || { deleted: 0, freed: 0 };
    return "The purge stopped after " + plural(done.deleted, "track") + " (" + formatBytes(done.freed) + "): " + body.message + ". Run it again to finish.";
  },
});

/** The sentence of a track the library does not have (404). */
const TRACK_GONE = "That track is no longer in the library.";

/** The track bin requests' own failures by status (the `own` of destructive.js's helpers). */
export const TRACK_OWN = { 404: TRACK_GONE };

/**
 * Why a track bin request failed, as a sentence: the refusal's, "no longer in the library" for a 404,
 * else the node's own words.
 * @param {Failure} e
 */
export const trackBinWhy = (e) => TRACK_REFUSALS(e) || (e && e.status === 404 ? TRACK_GONE : reason(e));

/**
 * What a failed read of the recordings bin says when the recordings source is not among the node's
 * sources (the registry, GET /api/sources, says so): the section's load throws this, never a 503.
 */
export const sourceAbsent = () => Object.assign(new Error("the recordings source is not running"), { absent: true });

/** What the Recordings section says when a source did not describe itself (timed out, or too old): its capabilities are unknown. */
export const NO_SOURCE_ANSWER = "No answer from the recordings source";

/**
 * Whether the node's sources (GET /api/sources: `{ type: "described", data: { capabilities } }` or
 * `{ type: "undescribed", data }` each) include one with the recordings capability: "present", "absent"
 * (every source described itself and none has it), or "unknown" (none has it, but a source did not
 * describe itself: it may be the recordings source).
 * @param {unknown} entries
 * @returns {"present" | "absent" | "unknown"}
 */
export function recordingsSource(entries) {
  const list = Array.isArray(entries) ? entries : [];
  if (list.some((e) => e && e.type === "described" && e.data && Array.isArray(e.data.capabilities) && e.data.capabilities.includes("recordings"))) return "present";
  return list.some((e) => e && e.type === "undescribed") ? "unknown" : "absent";
}

/**
 * The note for the Recordings section when the source is not running (see `sourceAbsent`), else null:
 * a failed read of the list is a failure like any other kind's.
 * @param {{ absent?: boolean } | null | undefined} e
 * @returns {[string, string] | null}
 */
export const recordingsAbsent = (e) => (e && e.absent === true ? [NOT_RUNNING, "The recordings source is not running on this node."] : null);

/**
 * @param {EmptyResult} r
 * @returns {string}
 */
function emptied(r) {
  const a = r.answer;
  if (r.kind === "tracks") return plural(a.tracks, "track") + " (" + formatBytes(a.freed) + " freed)";
  // The playlists' answer says only that they went ({ deleted: true }): no count to report.
  if (r.kind === "playlists") return "all playlists";
  return [plural(a.recordings, "recording"), a.freed_text].filter(Boolean).join(", ");
}

/**
 * Why one kind's empty failed, in words.
 * @param {EmptyResult} r
 */
function emptyFailed(r) {
  const e = /** @type {Failure} */ (r.error);
  if (r.kind === "tracks") return trackBinWhy(e);
  if (r.kind === "recordings") return BIN_REFUSALS(e) || reason(e);
  return reason(e);
}

/**
 * What emptying the bin did, kind by kind: the kinds that were emptied, then each that was not, with
 * why. `ok` is false when any failed. A failure in one kind never hides the others.
 * @param {EmptyResult[]} results
 * @returns {{ ok: boolean, text: string }}
 */
export function emptySummary(results) {
  if (!results.length) return { ok: true, text: "The bin is empty" };
  const done = results.filter((r) => !r.error).map(emptied);
  const failed = results.filter((r) => r.error).map((r) => "Couldn't empty " + r.kind + ": " + emptyFailed(r));
  const said = done.length ? "Bin emptied: " + done.join(", ") : "";
  if (!failed.length) return { ok: true, text: said };
  const sentence = (/** @type {string} */ s) => (/[.!?]$/.test(s) ? s : s + ".");
  return { ok: false, text: [said, ...failed].filter(Boolean).map(sentence).join(" ") };
}

/**
 * Run `one(hash)` for each hash in turn, keeping what worked and what failed (and why).
 * @param {string[]} hashes
 * @param {(hash: string) => Promise<unknown>} one
 * @returns {Promise<{ done: string[], failed: { hash: string, error: Failure }[] }>}
 */
async function eachOf(hashes, one) {
  /** @type {string[]} */
  const done = [];
  /** @type {{ hash: string, error: Failure }[]} */
  const failed = [];
  for (const hash of hashes) {
    try {
      await one(hash);
      done.push(hash);
    } catch (caught) {
      failed.push({ hash, error: /** @type {Failure} */ (caught) });
    }
  }
  return { done, failed };
}

/**
 * Move each of `hashes` to the bin with `binOne(hash)`; every one is tried.
 * @param {string[]} hashes
 * @param {(hash: string) => Promise<unknown>} binOne
 */
export async function binMany(hashes, binOne) {
  const { done, failed } = await eachOf(hashes, binOne);
  return { binned: done, failed };
}

/**
 * Take each of `hashes` out of the bin with `restoreOne(hash)`; every one is tried.
 * @param {string[]} hashes
 * @param {(hash: string) => Promise<unknown>} restoreOne
 */
export const restoreMany = eachOf;

/**
 * The toast for a set moved to the bin: all, some (and why the first of the rest failed), or none.
 * @param {number} total
 * @param {{ binned: string[], failed: { error: Failure }[] }} out
 */
export function movedText(total, out) {
  if (!out.failed.length) return "Moved " + plural(out.binned.length, "song") + " to bin";
  const why = trackBinWhy(out.failed[0].error);
  if (!out.binned.length) return "Couldn't move to bin: " + why;
  return "Moved " + out.binned.length + " of " + plural(total, "song") + " to bin; " + out.failed.length + " failed: " + why;
}

/**
 * The toast shown while a set is being moved (the request goes track by track).
 * @param {number} total
 */
export const movingText = (total) => "Moving " + plural(total, "song") + " to bin…";

/**
 * The toast for an Undo of a set: all, or some and why the first of the rest failed.
 * @param {number} total
 * @param {{ done: string[], failed: { error: Failure }[] }} out
 */
export function restoredText(total, out) {
  if (!out.failed.length) return "Restored " + plural(out.done.length, "song");
  const why = trackBinWhy(out.failed[0].error);
  if (!out.done.length) return "Couldn't restore: " + why;
  return "Restored " + out.done.length + " of " + plural(total, "song") + "; " + out.failed.length + " failed: " + why;
}
