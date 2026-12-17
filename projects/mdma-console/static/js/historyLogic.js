// @ts-check
// Recently played (ADR-017 §2.10): the pages of GET /api/history, and the rows drawn from them. The
// node's library folds the plays (library_projection); nothing here counts anything. Pure: the loader
// takes the request as a parameter, so queue.js wires it to api() and the tests to a stub.
import { ago } from "./format.js";
import { placeholderTrack } from "./logic.js";

/** Plays in a page: the first, and each More. */
export const HISTORY_PAGE = 50;

/**
 * @typedef {{ hash: string, at_ms: number }} Play
 * @typedef {{ plays: Play[], next: Play | null }} Page
 * @typedef {"reload" | "more"} Op
 * @typedef {{ rows: Play[], next: Play | null, loaded: boolean, busy: boolean, error: string | null, failed: Op | null, more: boolean }} HistoryState
 */

/**
 * The path of a page: from the newest, or after `before` (the `next` the node gave with the page
 * before: the last play shown, by time and hash).
 * @param {Play | null} before
 */
export const historyUrl = (before) =>
  "/api/history?limit=" + HISTORY_PAGE + (before ? "&before=" + before.at_ms + "&before_hash=" + encodeURIComponent(before.hash) : "");

/**
 * The loader of the history: `get(path)` resolves the parsed page `{ plays, next }` (or rejects with
 * an Error). `reload()` starts over from the newest; `more()` fetches the page after the last play
 * shown. An answer that comes after a reload began is dropped. A failed page keeps the rows, says why
 * in `error` and which operation failed in `failed` ("reload": the first page or a start over; "more");
 * `retry()` runs that operation again. `onChange` is called after every change.
 * @param {(path: string) => Promise<Page>} get
 * @param {() => void} [onChange]
 */
export function historyLoader(get, onChange = () => {}) {
  /** @type {Play[]} */
  let rows = [];
  /** @type {Play | null} */
  let next = null;
  let loaded = false;
  let busy = false;
  /** @type {string | null} */
  let error = null;
  /** @type {Op | null} */
  let failed = null;
  let token = 0;

  /** @param {Op} op */
  async function run(op) {
    const append = op === "more";
    const mine = ++token;
    busy = true;
    onChange();
    try {
      const body = await get(historyUrl(append ? next : null));
      if (mine !== token) return;
      rows = append ? rows.concat(body.plays) : body.plays;
      next = body.next;
      loaded = true;
      error = null;
      failed = null;
    } catch (e) {
      if (mine !== token) return;
      error = e instanceof Error ? e.message : String(e);
      failed = op;
    }
    busy = false;
    onChange();
  }

  const more = async () => {
    if (busy || !loaded || next === null) return;
    await run("more");
  };

  return {
    /** @returns {HistoryState} */
    state: () => ({ rows, next, loaded, busy, error, failed, more: loaded && next !== null }),
    reload: () => run("reload"),
    more,
    /** Run again what failed; nothing when nothing did. */
    retry: () => (failed === "more" ? more() : failed === "reload" ? run("reload") : Promise.resolve()),
  };
}

/**
 * Whether the player went from `prev` to `next` by starting a play, which is a new row at the top of
 * Recently played: a different track is audible, or the same one started again from idle. A preview
 * starting or ending is not one (a preview records no play, and going back to the held track is not
 * a start), nor is a stop, a pause or a resume.
 * @param {{ state?: string, now?: string | null, preview?: unknown } | null | undefined} prev
 * @param {{ state?: string, now?: string | null, preview?: unknown } | null | undefined} next
 */
export function startedAPlay(prev, next) {
  if (!next || !next.now || next.state === "idle") return false;
  if ((prev && prev.preview) || next.preview) return false;
  return !prev || prev.state === "idle" || prev.now !== next.now;
}

/**
 * The rows of `plays` as tracks (the catalogue's, a placeholder for a hash it lacks), each with `at`,
 * its place in the list (a track played twice is two rows), and `playedAt`, when it was played.
 * @param {Play[]} plays
 * @param {Map<string, any>} tracks
 */
export const historyRows = (plays, tracks) => plays.map((p, at) => ({ ...(tracks.get(p.hash) || placeholderTrack(p.hash)), at, playedAt: p.at_ms }));

/** When a row was played, as the console says every time: "5 min ago".
 * @param {{ playedAt: number }} row
 * @param {number} [now]
 */
export const playedText = (row, now = Date.now()) => ago(row.playedAt, now);
