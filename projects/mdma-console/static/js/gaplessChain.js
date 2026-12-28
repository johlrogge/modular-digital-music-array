// @ts-check
// An item as an ordered list of parts with lengths, played across the joins with a few ms of gap
// (ADR-064 §3). Listen along (listen.js) plays every item through one: a track is one part, a recording
// the parts of its listen answer (ADR-065). The chain looks like one element to its user: a global
// position over all the parts, paused, ended (after the last part), readyState, play, pause and seek.
//
// Two audio elements take turns: while one plays a part, the other holds the next part, loaded ahead
// (PRELOAD_MS before the end). A timer starts it HANDOFF_LEAD_MS before the part ends (the `ended`
// event is the fallback for a background tab, where timers are slowed), and then the two swap roles.
// Two elements, not a playlist on one, because setting `src` always drops the decoder and the buffered
// data; that is the gap. It is the best an <audio> element can do (a few ms), short of decoding the
// recording into the Web Audio API, which a multi-gigabyte FLAC rules out.
//
// The lengths are the ones given (for a recording, the library's: the node's part plan uses the same,
// so the global positions agree). A part of unknown length is unbounded: only a single or last part
// may be one (a track's file before its metadata).
//
// The item the node plays next (#295): `follow` offers it, as one part that starts where the node says
// the item ends. It is played as one more part: loaded into the spare PRELOAD_MS before the item ends,
// by the same rule as a part, and started at the item's end. When the node switches to it, `join` makes it the
// chain's item without a reload: the element that already plays it plays on, or, when the node switched
// first, the spare takes over at the node's position. Another offer, or none, drops the spare.
//
// Importing it does nothing; the elements and timers are made by `gaplessChain()`, injectable for tests.

/**
 * @typedef {{ url: string, duration_ms: number | null }} Part
 * @typedef {{ key: string, part: Part, at: number }} Next the item played next: its key, its one part, and the global ms the item before ends at
 * @typedef {"playing" | "seeked" | "error"} ChainEvent the current element's events the chain passes on
 * @typedef {{
 *   src: string, currentTime: number, paused: boolean, ended: boolean, readyState: number, volume: number,
 *   preload: string, error: { code: number } | null,
 *   play(): Promise<void>, pause(): void, load(): void,
 *   getAttribute(name: string): string | null, removeAttribute(name: string): void,
 *   addEventListener(type: string, fn: (e: { target: unknown }) => void): void,
 * }} Element the part of HTMLAudioElement the chain uses
 * @typedef {{ make: () => Element, setTimer: (fn: () => void, ms: number) => unknown, clearTimer: (id: unknown) => void }} Env
 */

/**
 * How long before a part ends the next one starts loading (ms): the next part of a recording, and the
 * track the node plays next (ADR-064 S3's 20 s). The one place this is said.
 */
export const PRELOAD_MS = 20000;

/**
 * How long before a part ends the next one is started (ms): the time a start takes, so the join has
 * no gap. The outgoing part plays out, so the join overlaps by up to this much and nothing is cut.
 */
export const HANDOFF_LEAD_MS = 20;

/**
 * Where global position `ms` of the whole item falls: the index of the part and the offset into it.
 * A position past the end is the end of the last part; before 0, the start of the first. A part of
 * length 0 is never landed in (except as the last one).
 * @param {number[]} lengths
 * @param {number} ms
 * @returns {{ index: number, offset: number }}
 */
export function locate(lengths, ms) {
  const at = Math.max(0, ms);
  let start = 0;
  for (let index = 0; index < lengths.length; index++) {
    const end = start + lengths[index];
    if (at < end || index === lengths.length - 1) return { index, offset: Math.min(at - start, lengths[index]) };
    start = end;
  }
  return { index: 0, offset: 0 };
}

/**
 * The global position (ms) of `offset` ms into part `index`.
 * @param {number[]} lengths
 * @param {number} index
 * @param {number} offset
 */
export const globalPosition = (lengths, index, offset) => lengths.slice(0, index).reduce((a, b) => a + b, 0) + offset;

/**
 * The part that follows `index`, or null after the last one.
 * @param {number} count how many parts there are
 * @param {number} index
 * @returns {number | null}
 */
export const nextPart = (count, index) => (index + 1 < count ? index + 1 : null);

/**
 * The part to start loading into the spare element now, or null: the one after `index` once the
 * current part has `remaining` ms or less to go, unless it is already loaded (`loaded`).
 * @param {number} count
 * @param {number} index the part playing
 * @param {number | null} loaded the part the spare element holds, if any
 * @param {number} remaining ms left of the part playing
 * @returns {number | null}
 */
export function preloadPart(count, index, loaded, remaining) {
  const next = nextPart(count, index);
  return next !== null && next !== loaded && remaining <= PRELOAD_MS ? next : null;
}

/**
 * How long to wait (ms) before starting the next part so that it begins as the current one ends:
 * what is left of the part minus the start-up lead, never negative.
 * @param {number} remaining ms left of the part playing
 */
export const handoffDelay = (remaining) => Math.max(0, remaining - HANDOFF_LEAD_MS);

/** The lengths to play by: an unknown one is unbounded. @param {Part[]} parts */
export const lengthsOf = (parts) => parts.map((p) => (p.duration_ms == null ? Infinity : p.duration_ms));

/** @returns {Element} */
const audioElement = () => /** @type {Element} */ (/** @type {unknown} */ (new Audio()));

/** The browser's: <audio> elements and setTimeout. @returns {Env} */
const browser = () => ({ make: audioElement, setTimer: (fn, ms) => setTimeout(fn, ms), clearTimer: (id) => clearTimeout(/** @type {number} */ (id)) });

/**
 * A chain of two elements, empty until `load`.
 * @param {Env} [env]
 */
export function gaplessChain(env = browser()) {
  /** @type {Part[]} */
  let own = []; // the item's parts
  /** @type {Next | null} */
  let followed = null; // the item played next, if offered
  /** @type {Part[]} */
  let parts = []; // what is played: the item's parts, then the followed one
  /** @type {number[]} */
  let lengths = [];
  let index = 0; // the part `audio` holds
  /** @type {number | null} */
  let pending = null; // ms into the part to seek to once its metadata is in
  /** @type {number | null} */
  let loaded = null; // the part `spare` holds, if any
  /** @type {unknown} */
  let timer = null;
  /** @type {Map<ChainEvent, ((e: unknown) => void)[]>} */
  const heard = new Map();

  const element = () => {
    const a = env.make();
    a.preload = "auto";
    return a;
  };
  let audio = element();
  let spare = element();

  /** @param {ChainEvent} type @param {unknown} e */
  const emit = (type, e) => (heard.get(type) || []).forEach((fn) => fn(e));
  const stopTimer = () => {
    if (timer !== null) env.clearTimer(timer);
    timer = null;
  };
  /** Let go of what `a` holds. @param {Element} a */
  const empty = (a) => {
    a.pause();
    a.removeAttribute("src");
    a.load();
  };
  /** A play the chain starts itself (a join): the browser has allowed this item already. @param {Element} a */
  const start = (a) => a.play().catch(() => {});
  const remaining = () => lengths[index] - audio.currentTime * 1000;
  /** Whether the followed item plays already (the item's end came before the node's switch). */
  const intoFollowed = () => followed !== null && index >= own.length;

  /** The parts and lengths to play by: the item's, then the followed one from where the item ends. */
  const rebuild = () => {
    const mine = lengthsOf(own);
    if (followed && own.length) mine[own.length - 1] = Math.max(0, followed.at - globalPosition(mine, own.length - 1, 0));
    parts = followed ? [...own, followed.part] : own;
    lengths = followed ? [...mine, Infinity] : mine;
  };

  /** Load part `part` into the playing element, from `offset` ms; the spare is let go of. @param {number} part @param {number} offset */
  const loadPart = (part, offset) => {
    stopTimer();
    index = part;
    pending = offset;
    empty(spare); // also ends a tail that is still playing out
    loaded = null;
    audio.src = parts[part].url;
  };

  /** Keep the spare loaded with the part that follows, once the end is near; time its start. */
  const prepare = () => {
    // A spare still playing out the tail of the part before is not free to load.
    const free = spare.ended || !spare.getAttribute("src");
    const part = free ? preloadPart(parts.length, index, loaded, remaining()) : null;
    if (part !== null) {
      spare.src = parts[part].url;
      loaded = part;
    }
    stopTimer();
    if (loaded === index + 1 && !audio.paused) timer = env.setTimer(next, handoffDelay(remaining()));
  };

  /**
   * The end of the part: the spare takes over where it is loaded, else the element loads the next one.
   * The spare starts HANDOFF_LEAD_MS early, so the join overlaps by up to that; the outgoing element
   * plays out its tail and is emptied on its own `ended`. After the last part the chain has ended.
   */
  function next() {
    stopTimer();
    const to = nextPart(parts.length, index);
    if (to === null) return;
    advance(to);
    start(audio);
  }

  /**
   * Make part `to` the playing one: the spare where it holds it (the outgoing element is returned, to
   * play out its tail or be let go of), else loaded into the playing element from its start.
   * @param {number} to
   * @returns {Element | null} the element that played before, when the spare took over
   */
  function advance(to) {
    if (loaded !== to) {
      loadPart(to, 0);
      return null;
    }
    const done = audio;
    audio = spare;
    spare = done;
    index = to;
    loaded = null;
    if (done.ended) empty(done); // joined on its own end: no tail left to play out
    return done;
  }

  /** Both elements are listened to; what the playing one says counts, the spare only lets go. @param {Element} a */
  const wire = (a) => {
    const current = () => a === audio;
    a.addEventListener("loadedmetadata", () => {
      if (!current() || pending === null) return;
      a.currentTime = pending / 1000;
      pending = null;
    });
    a.addEventListener("timeupdate", () => current() && prepare());
    a.addEventListener("play", () => current() && prepare());
    a.addEventListener("pause", () => current() && stopTimer());
    a.addEventListener("ended", () => {
      if (current()) next();
      else if (loaded === null) empty(a); // the tail of the part before played out
    });
    a.addEventListener("playing", (e) => current() && emit("playing", e));
    a.addEventListener("seeked", (e) => current() && emit("seeked", e));
    a.addEventListener("error", (e) => {
      if (current()) return emit("error", e);
      // The next part did not load ahead: at the join it is loaded into the playing element, whose error counts.
      if (loaded !== null) {
        loaded = null;
        empty(a);
      }
    });
  };
  wire(audio);
  wire(spare);

  return {
    /** Play `items` from global `atMs` (paused until `play`). @param {Part[]} items @param {number} atMs */
    load(items, atMs) {
      own = items;
      followed = null;
      rebuild();
      const where = locate(lengths, atMs);
      loadPart(where.index, where.offset);
    },
    /**
     * Offer the item played next, or none (any time: the spare is loaded with it PRELOAD_MS before the
     * item's end; another offer, or none, lets go of what it held). It is taken until it plays:
     * once the item's end started it, only the node's switch (`join`, or a `load` elsewhere) decides.
     * @param {Next | null} n
     */
    follow(n) {
      if (intoFollowed() || !own.length) return;
      if (n && followed && n.key === followed.key && n.part.url === followed.part.url && n.at === followed.at) return;
      if (loaded !== null && loaded >= own.length) {
        empty(spare); // it held the item offered before
        loaded = null;
      }
      followed = n;
      rebuild();
      if (audio.getAttribute("src")) prepare();
    },
    /** The key of the item offered as next, null when none. */
    get following() {
      return followed ? followed.key : null;
    },
    /** The item offered as next plays already: the item's end started it, before the node's switch. */
    get followingPlays() {
      return intoFollowed();
    },
    /**
     * The node switched to the item followed (`items`, at global `atMs`): it becomes the chain's item
     * without a reload. Where it plays already it plays on (the drift rule keeps it in step); else the
     * spare takes over at `atMs`, playing or paused as before, and the rest of the item before stops.
     * With nothing followed it is a `load`.
     * @param {Part[]} items
     * @param {number} atMs
     */
    join(items, atMs) {
      if (!followed || items.length !== 1 || items[0].url !== followed.part.url) return this.load(items, atMs);
      const switched = !intoFollowed();
      if (switched) {
        stopTimer();
        const playing = !audio.paused;
        const done = advance(own.length);
        if (done) empty(done); // the node moved on: the rest of the item before is not heard
        pending = null;
        if (audio.readyState === 0) pending = atMs;
        else audio.currentTime = atMs / 1000;
        if (playing) start(audio);
      }
      own = items;
      followed = null;
      index = 0;
      rebuild();
    },
    /** Go to global `ms`: within the part as soon as it has metadata, else by loading the part it falls in. @param {number} ms */
    seek(ms) {
      if (!parts.length) return;
      const where = locate(lengths, ms);
      if (where.index !== index) {
        const playing = !audio.paused;
        loadPart(where.index, where.offset);
        if (playing) start(audio);
      } else if (audio.readyState === 0) {
        pending = where.offset;
      } else {
        audio.currentTime = where.offset / 1000;
      }
    },
    /** Start (or go on) playing the current part; the browser's answer, as the element gives it. */
    play: () => audio.play(),
    pause() {
      stopTimer();
      audio.pause();
    },
    /** Let go of every part: no more requests, no buffer kept. */
    empty() {
      stopTimer();
      empty(audio);
      empty(spare);
      own = [];
      followed = null;
      parts = [];
      lengths = [];
      index = 0;
      loaded = null;
      pending = null;
    },
    /** Hear the playing element's `type` (playing, seeked, error). @param {ChainEvent} type @param {(e: unknown) => void} fn */
    on(type, fn) {
      heard.set(type, [...(heard.get(type) || []), fn]);
    },
    /** The global position (ms): the parts before plus where the playing one is. */
    get ms() {
      return globalPosition(lengths, index, audio.currentTime * 1000);
    },
    get paused() {
      return audio.paused;
    },
    /** The last part played to its end. */
    get ended() {
      return audio.ended && nextPart(parts.length, index) === null;
    },
    get readyState() {
      return audio.readyState;
    },
    /** The address of the part playing, null when empty. */
    get src() {
      return audio.getAttribute("src");
    },
    get error() {
      return audio.error;
    },
    get volume() {
      return audio.volume;
    },
    set volume(v) {
      audio.volume = v;
      spare.volume = v;
    },
  };
}

/** @typedef {ReturnType<typeof gaplessChain>} Chain */
