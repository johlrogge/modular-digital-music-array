/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Up next's panel (upNext.ts) as a pure update: what each action makes of the state and which effects
// it asks for. The panel on a page, with its rows, menus, Clear and swipes, is queueRows.test.ts.
import { assertEquals } from "./fakeNode.ts";
import { type Action, clearAsk, type Effect, initial, menuEntries, narrowOf, panelView, queueView, type State, type Synced, update, upNextPanel, upNextView, type ViewAction } from "../static/js/upNext.ts";
import { Browser } from "./fakeBrowser.ts";
import { renderer } from "../static/js/ui/reconcile.ts";
import { swipeBegan, swipeEnd, swipeMoved, swipeShown, takesSwipe } from "../static/js/trackRow.ts";
import type { ApiTrack } from "../types/api.d.ts";
import { handFrames } from "./handFrames.ts";

const A = "sha256:a", B = "sha256:b", C = "sha256:c";
const track = (hash: string, more: Partial<ApiTrack> = {}): ApiTrack => ({
  hash,
  title: "Song " + hash.slice(-1).toUpperCase(),
  artist: "Artist",
  album: null,
  track_number: null,
  disc: null,
  bpm: null,
  key: null,
  energy: null,
  duration_secs: null,
  added: null,
  cover_url: null,
  spectrum_url: null,
  marks: [],
  ...more,
});

function synced(queue: string[], tracks: ApiTrack[] = [track(A), track(B, { marks: ["liked"] }), track(C)]): Synced {
  return {
    items: queue,
    player: { state: "playing", now: null, queue, output: null, muted: null, preview: null },
    tracks: new Map(tracks.map((t) => [t.hash, t])),
    macros: [],
    notation: "camelot",
    sort: { by: "added", dir: "desc" } as const,
    now: 0,
  };
}

/** A browser's default root font size, in px: wide rows are 60px high at it, compact ones 81px. */
const REM = 16;

const start = (queue: string[]): State => initial(synced(queue), {}, "panel", REM).state;

/** `queue`'s panel with `height` px of its list seen, scrolled `top` px down: 60px rows, 4 of them drawn beyond each edge. */
const seenStart = (queue: string[], height: number, top = 0): State => after(start(queue), { type: "seen", top, height }).state;

/** `n` songs, A and B in turn. */
const many = (n: number) => Array.from({ length: n }, (_, i) => [A, B][i % 2]!);

/** The state and effects after `actions`, one after the other, from `state`. */
function after(state: State, ...actions: ViewAction[]): { state: State; effects: Effect[] } {
  const effects: Effect[] = [];
  for (const action of actions) {
    const step = update(state, action);
    state = step.state;
    effects.push(...step.effects);
  }
  return { state, effects };
}

Deno.test("Clear asks first over 5 songs only", () => {
  assertEquals([clearAsk(5), clearAsk(6)?.text], [null, "This removes 6 songs from Up next."]);
});

Deno.test("Clear clears the Up next it is given at once with 5 songs or fewer, and nothing when it is empty", () => {
  const s = start([A]);
  assertEquals(after(s, { type: "clear", queue: [A, B] }).effects, [{ type: "edit", expect: [A, B], next: [], label: "Cleared Up next" }]);
  assertEquals(after(s, { type: "clear", queue: [] }).effects, []);
});

Deno.test("Clear over 5 songs asks with a confirm, and its OK clears what was asked about", () => {
  const six = [A, B, C, A, B, C];
  const asked = after(start(six), { type: "clear", queue: six }).effects;
  assertEquals(asked, [{
    type: "confirm",
    title: "Clear Up next?",
    text: "This removes 6 songs from Up next.",
    ok: "Clear",
    yes: { type: "clear-confirmed", queue: six },
  }]);
  assertEquals(after(start(six), (asked[0] as { yes: Action }).yes).effects, [{ type: "edit", expect: six, next: [], label: "Cleared Up next" }]);
});

Deno.test("a row's menu edits: Move to next but on the first row, Remove, and the steps with room; no steps for one song", () => {
  const labels = (queue: string[], at: number) => menuEntries(queue, at, false).map((e) => e.label);
  assertEquals([labels([A, B, C], 0), labels([A, B, C], 2), labels([A], 0)], [
    ["Remove from Up next", "Move down (Alt+↓)"],
    ["Move to next", "Remove from Up next", "Move up (Alt+↑)"],
    ["Remove from Up next"],
  ]);
  assertEquals(menuEntries([A, B, C], 1, false).map((e) => e.act), [
    { type: "move-to-next", expect: [A, B, C], at: 1 },
    { type: "remove", expect: [A, B, C], at: 1 },
    { type: "move", expect: [A, B, C], from: 1, to: 0 },
    { type: "move", expect: [A, B, C], from: 1, to: 2 },
  ]);
});

Deno.test("opening a row's menu marks the row open and asks for the menu with its edits; its close clears it", () => {
  const opened = after(start([A, B, A]), { type: "row-open", key: A + "#1", anchor: "more" });
  assertEquals([opened.state.open, opened.effects.map((e) => e.type === "menu" ? [e.at, e.compact, e.track.hash, e.extra.length] : e.type)], [A + "#1", [[2, false, A, 3]]]);
  assertEquals(after(opened.state, { type: "menu-closed", key: B + "#0" }).state.open, A + "#1"); // another menu's close
  assertEquals(after(opened.state, { type: "menu-closed", key: A + "#1" }).state.open, null);
});

Deno.test("Alt-moves edit by the row's index, and a key on a row that went away does nothing", () => {
  const s = start([A, B, C]);
  assertEquals(after(s, { type: "row-key", key: A + "#0", act: { type: "move", to: 1 } }).effects, [{ type: "edit", expect: [A, B, C], next: [B, A, C], label: 'Moved "Song A"' }]);
  assertEquals(after(s, { type: "row-key", key: C + "#1", act: { type: "move", to: 1 } }).effects, []);
});

Deno.test("the heart and the mark keys act on the marks the row shows", () => {
  const s = start([A, B]);
  const marks = (key: string) => after(s, { type: "row-like", key }).effects.map((e) => e.type === "mark" ? [e.track.hash, e.mark, e.on] : e.type);
  assertEquals([marks(A + "#0"), marks(B + "#0")], [[[A, "liked", true]], [[B, "liked", false]]]);
});

Deno.test("a quick button waits for its request: a second press meanwhile asks nothing, and its answer frees it", () => {
  const key = A + "#0";
  const first = after(start([A]), { type: "row-quick", key, quick: "next" });
  assertEquals([first.state.busy, first.effects.length], [{ [key]: ["next"] }, 1]);
  assertEquals(after(first.state, { type: "row-quick", key, quick: "next" }).effects, []);
  assertEquals(after(first.state, { type: "quick-done", key, quick: "next" }).state.busy, {});
  // A key's request has no button to show it: it is never held.
  assertEquals(after(start([A]), { type: "row-key", key, act: { type: "queue", which: "next" } }).effects.map((e) => e.type === "queue" && e.busy), [false]);
});

Deno.test("a swipe locks to an axis after 10px, follows up to 160px, and commits past 96px when not too steep", () => {
  const s = swipeBegan(1, 300, 20);
  assertEquals(swipeShown(swipeMoved(s, "k", 295, 20, "left")), null); // too short to tell
  assertEquals(swipeMoved(s, "k", 295, 60, "left").by, "scroll"); // a scroll, for good
  const far = swipeMoved(s, "k", 100, 30, "left");
  assertEquals([swipeShown(far), swipeEnd(far)], [{ dx: 160, armed: true }, { commit: true, moved: true }]);
  const short = swipeMoved(s, "k", 250, 20, "left");
  assertEquals([swipeShown(short), swipeEnd(short)], [{ dx: 50, armed: false }, { commit: false, moved: true }]);
  const wrong = swipeMoved(s, "k", 400, 20, "left"); // to the right on a swipe to the left
  assertEquals([swipeShown(wrong), swipeEnd(wrong)], [{ dx: 0, armed: false }, { commit: false, moved: false }]);
  assertEquals(swipeEnd(s).commit, false); // no row took it
});

Deno.test("a row takes the list's swipe past 10px across the swipe's way, and then only it moves it", () => {
  const s = swipeBegan(1, 300, 20);
  const takes = (sw: typeof s | null, key: string, x: number, y: number, id = 1) => takesSwipe(sw, key, id, x, y, "left");
  assertEquals([takes(s, "k", 295, 20), takes(s, "k", 289, 20), takes(s, "k", 289, 40), takes(s, "k", 311, 20), takes(s, "k", 250, 20, 2), takes(null, "k", 250, 20)], [
    false, // within the slop: a tap stays a click
    true,
    false, // more down than across: a scroll
    false, // the other way
    false, // another finger
    false,
  ]);
  const taken = swipeMoved(s, "k", 280, 20, "left");
  assertEquals([takes(taken, "k", 299, 20), takes(taken, "other", 200, 20)], [true, false]);
});

Deno.test("a swipe on the panel removes its row by index; another finger, another row, and a swipe whose row went, do nothing", () => {
  const s = start([A, B, A]);
  const key = A + "#1";
  const swiped = after(
    s,
    { type: "list-touched", pointerId: 1, x: 300, y: 0 },
    { type: "list-touched", pointerId: 2, x: 300, y: 0 },
    { type: "row-swipe-moved", key: B + "#0", pointerId: 2, x: 0, y: 0 },
    { type: "row-swipe-moved", key, pointerId: 1, x: 150, y: 0 },
    { type: "row-swipe-moved", key: B + "#0", pointerId: 1, x: 0, y: 0 }, // taken by A#1 already
    { type: "list-swipe-ended", pointerId: 1 },
  );
  assertEquals([swiped.state.swipe, swiped.state.settling, swiped.effects], [null, true, [{ type: "edit", expect: [A, B, A], next: [A, B], label: 'Removed "Song A"' }]]);
  const pending = after(s, { type: "list-touched", pointerId: 1, x: 300, y: 0 }, { type: "synced", ...synced([A, B]) });
  assertEquals(pending.state.swipe !== null, true); // no row has it yet: it waits
  const gone = after(s, { type: "list-touched", pointerId: 1, x: 300, y: 0 }, { type: "row-swipe-moved", key, pointerId: 1, x: 250, y: 0 }, { type: "synced", ...synced([A, B]) });
  assertEquals(gone.state.swipe, null);
});

Deno.test("a touch the list made a scroll stays one until its finger is up: no row takes it, and a second finger starts nothing", () => {
  const s = start([A, B]);
  const key = A + "#0";
  const scrolled = after(s, { type: "list-touched", pointerId: 1, x: 300, y: 0 }, { type: "list-swipe-moved", pointerId: 1, x: 300, y: 40 });
  assertEquals(scrolled.state.swipe?.by, "scroll");
  const later = after(
    scrolled.state,
    { type: "row-swipe-moved", key, pointerId: 1, x: 100, y: 40 }, // a draw that came late: the row heard it
    { type: "list-touched", pointerId: 2, x: 300, y: 0 },
    { type: "row-swipe-moved", key, pointerId: 2, x: 100, y: 0 },
  );
  assertEquals([later.state.swipe, later.effects], [scrolled.state.swipe, []]);
  const up = after(later.state, { type: "list-swipe-ended", pointerId: 1 }, { type: "list-touched", pointerId: 2, x: 300, y: 0 });
  assertEquals([up.effects, up.state.settling, up.state.swipe?.by, up.state.swipe?.pointerId], [[], false, null, 2]);
});

Deno.test("the click a browser gives after a swipe or a drag opens nothing; a press ends that, and the next click opens", () => {
  const key = A + "#0";
  const s = after(start([A]), { type: "list-touched", pointerId: 1, x: 300, y: 0 }, { type: "row-swipe-moved", key, pointerId: 1, x: 250, y: 0 }, {
    type: "list-swipe-ended",
    pointerId: 1,
  }).state;
  const pressed = after(s, { type: "list-pressed" }, { type: "row-open", key, anchor: "row" });
  assertEquals(pressed.effects.map((e) => e.type), ["menu"]);
  const dragged = after(start([A, B]), { type: "row-drag-began", key, pointerId: 1, y: 30 }, { type: "row-drag-ended", key, pointerId: 1, y: 30 }).state;
  assertEquals([dragged.settling, after(dragged, { type: "row-open", key, anchor: "row" }).effects], [true, []]);
  const click = after(s, { type: "row-open", key, anchor: "row" });
  assertEquals([click.effects, after(click.state, { type: "row-open", key, anchor: "row" }).effects.map((e) => e.type)], [[], ["menu"]]);
});

/** `items` behind a count of the reads of its rows (index reads, as `slice`, `map` and a loop make them). */
function readCounted(items: string[]): { readonly list: string[]; readonly reads: () => number } {
  let reads = 0;
  const list = new Proxy(items, {
    get(target, key, receiver) {
      if (typeof key === "string" && /^\d+$/.test(key)) reads++;
      return Reflect.get(target, key, receiver);
    },
  });
  return { list, reads: () => reads };
}

/** A catalogue behind a count of its lookups. */
class CountedTracks extends Map<string, ApiTrack> {
  gets = 0;
  override get(hash: string): ApiTrack | undefined {
    this.gets++;
    return super.get(hash);
  }
}

Deno.test("a one-row sync, its update and its view, reads as much of Up next at 10,000 rows as at 1,000: the drawn rows, once", () => {
  const cost = (n: number) => {
    const queue = Array.from({ length: n }, (_, i) => [A, B, C][i % 3]!);
    const s = seenStart(queue, 600);
    const next = queue.slice();
    next[1] = C; // a drawn row changes
    const { list, reads } = readCounted(next);
    const tracks = new CountedTracks([[A, track(A)], [B, track(B)], [C, track(C)]]);
    const state = update(s, { type: "synced", ...synced(list), tracks }).state;
    panelView(state);
    return { reads: reads(), lookups: tracks.gets, drawn: state.rows.length, second: state.rows[1]!.hash };
  };
  const [small, big] = [cost(1000), cost(10000)];
  assertEquals(big, small);
  // 600px seen of 60px rows, and 4 more below: 14 drawn.
  assertEquals([big.drawn, big.second, big.reads <= 2 * big.drawn, big.lookups <= 2 * big.drawn], [14, C, true, true]);
});

Deno.test("a one-row change keeps every other row the same object, and the list too, so the draw skips them", () => {
  const s = start([A, B, C]);
  const D = "sha256:d"; // not in the catalogue: a placeholder
  const next = after(s, { type: "synced", ...synced([A, D, C]) }).state;
  assertEquals([next.rows.map((r, i) => r === s.rows[i]), next.ctx === s.ctx, next.rows[1]!.hash], [[true, false, true], true, D]);
  // A sync that changes nothing keeps every row.
  assertEquals(after(next, { type: "synced", ...synced([A, D, C]) }).state.rows === next.rows, true);
});

/** Which of `s`'s drawn rows `t` keeps, as objects, and whether it keeps the list: a kept row in a kept list is not drawn again. */
const kept = (s: State, t: State) => ({ rows: s.rows.map((r) => t.rows.includes(r)), ctx: t.ctx === s.ctx });

Deno.test("a song queued last beyond the drawn rows draws none of them again", () => {
  const long = Array.from({ length: 100 }, (_, i) => [A, B, C][i % 3]!);
  const s = seenStart(long, 600);
  const t = after(s, { type: "synced", ...synced([...long, A]) }).state;
  assertEquals(kept(s, t), { rows: Array(14).fill(true), ctx: true });
});

Deno.test("a song queued last among the drawn rows draws only itself and the row that was last", () => {
  const s = start([A, B, C]);
  const t = after(s, { type: "synced", ...synced([A, B, C, A]) }).state;
  assertEquals([kept(s, t), t.rows.length, t.rows[2]!.last, t.rows[3]!.last], [{ rows: [true, true, false], ctx: true }, 4, false, true]);
});

Deno.test("a removed song draws again only the rows after it, whose index changed", () => {
  const s = seenStart([A, B, C, A, C], 600);
  const t = after(s, { type: "synced", ...synced([A, B, A, C]) }).state; // the first C goes
  assertEquals(kept(s, t), { rows: [true, true, false, false, false], ctx: true });
});

Deno.test("what the list's state marks on a row changes that row alone: the menu, the Tab stop, a swipe's moves", () => {
  const s = start([A, B, C]);
  const same = (t: State) => t.rows.map((r, i) => r === s.rows[i]);
  const opened = after(s, { type: "row-open", key: B + "#0", anchor: "more" }).state;
  const stop = after(s, { type: "row-focus", key: C + "#0" }).state;
  const touched = after(s, { type: "list-touched", pointerId: 1, x: 300, y: 0 }).state;
  const swiped = after(touched, { type: "row-swipe-moved", key: B + "#0", pointerId: 1, x: 250, y: 0 }).state;
  const further = after(swiped, { type: "row-swipe-moved", key: B + "#0", pointerId: 1, x: 200, y: 0 }).state;
  assertEquals([same(opened), same(stop), same(touched)], [[true, false, true], [false, true, false], [true, true, true]]);
  // Once a row has the swipe, its moves change neither the other rows nor the list they are drawn in.
  assertEquals([further.rows.map((r, i) => r === swiped.rows[i]), further.ctx === swiped.ctx, further.rows[1]!.swipe], [[true, false, true], true, { dx: 100, armed: true }]);
});

/* ------------------------------------------------------------ the window (#274, S3.2) */

/** The places of `s`'s drawn rows, as runs: [first, last] of each. */
function runs(s: State): [number, number][] {
  const out: [number, number][] = [];
  for (const p of s.places) {
    const last = out.at(-1);
    if (last && last[1] === p - 1) last[1] = p;
    else out.push([p, p]);
  }
  return out;
}

Deno.test("the list draws the rows seen and 4 beyond each edge, whatever its length; nothing seen yet draws the first 4", () => {
  assertEquals([runs(start(many(10000))), runs(seenStart(many(10000), 600)), runs(seenStart(many(10000), 600, 60 * 5000))], [[[0, 3]], [[0, 13]], [[4996, 5013]]]);
  // A list that shrank below its scroll draws its end.
  assertEquals(runs(after(seenStart(many(10000), 600, 60 * 5000), { type: "synced", ...synced(many(100)) }).state), [[86, 99]]);
});

Deno.test("a list emptied while scrolled down starts at its top when it has rows again: its owner drew no list meanwhile", () => {
  const emptied = after(seenStart(many(1000), 600, 30000), { type: "synced", ...synced([]) }).state;
  const again = after(emptied, { type: "synced", ...synced(many(1000)) }).state;
  assertEquals([emptied.seen, runs(again)], [{ top: 0, height: 600 }, [[0, 13]]]);
});

Deno.test("a scroll that moves the window builds each drawn row once: two catalogue reads a row", () => {
  const tracks = new CountedTracks([[A, track(A)], [B, track(B)]]);
  const s = after(seenStart(many(1000), 600), { type: "synced", ...synced(many(1000)), tracks }).state;
  tracks.gets = 0;
  const down = update(s, { type: "seen", top: 6000, height: 600 }).state;
  assertEquals([down.rows.length, tracks.gets], [18, 2 * 18]);
});

Deno.test("a scroll that draws the same rows changes nothing; one that draws others draws them, each at its index", () => {
  const s = seenStart(many(1000), 600, 30); // rows 0 to 14
  assertEquals(update(s, { type: "seen", top: 50, height: 600 }).state === s, true);
  const down = after(s, { type: "seen", top: 6000, height: 600 }).state;
  assertEquals([runs(down), down.rows.map((r) => r.at)[0], down.keys[0]], [[[96, 113]], 96, A + "#48"]);
});

Deno.test("the compact layout's rows are two lines high, and with them the window; a larger root font makes both taller", () => {
  const compact = after(seenStart(many(1000), 810), { type: "resized", width: 360 }).state;
  const large = initial(synced(many(1000)), {}, "panel", 24).state;
  const largeCompact = after(large, { type: "resized", width: 360 }, { type: "seen", top: 0, height: 1160 }).state;
  // 81px rows: 810px seen is 10 of them, 4 more below; at 24px, 80px wide and 116px compact rows.
  assertEquals([runs(compact), runs(largeCompact)], [[[0, 13]], [[0, 13]]]);
});

Deno.test("a menu kept open while the list scrolls away keeps its row drawn, until it closes", () => {
  const opened = after(seenStart(many(1000), 600), { type: "row-open", key: A + "#1", anchor: "more" }).state;
  const away = after(opened, { type: "seen", top: 30000, height: 600 }).state;
  assertEquals([runs(away), away.rows[0]!.open], [[[2, 2], [496, 513]], true]);
  assertEquals(runs(after(away, { type: "menu-closed", key: A + "#1" }).state), [[496, 513]]);
});

Deno.test("a swiped row stays drawn while the list scrolls away under it, and so does the Tab stop", () => {
  const s = after(seenStart(many(1000), 600), { type: "row-focus", key: B + "#0" }, { type: "list-touched", pointerId: 1, x: 300, y: 0 }, {
    type: "row-swipe-moved",
    key: A + "#2",
    pointerId: 1,
    x: 250,
    y: 0,
  }).state;
  assertEquals(runs(after(s, { type: "seen", top: 30000, height: 600 }).state), [[1, 1], [4, 4], [496, 513]]);
});

Deno.test("a menu that fails to open is reported, and its row is not left open", () => {
  const doc = new Browser();
  const box = doc.el("div");
  doc.body.append(box);
  const frames: (() => void)[] = [];
  const flush = () => frames.splice(0).forEach((f) => f());
  const reports: unknown[] = [];
  const fails = () => {
    throw new Error("no menu");
  };
  upNextPanel(box as unknown as HTMLElement, synced([A, B]), {}, {
    doc,
    frames: handFrames(doc, (draw) => frames.push(draw)),
    report: (error) => reports.push(error),
    confirm: () => {},
    node: { edit: () => Promise.resolve(), queue: () => Promise.resolve(), mark: () => {}, preview: () => {}, editor: () => {}, menu: fails },
    storage: { get: () => null, set: () => {} },
    remPx: () => 16,
    sort: () => {},
    lists: { add: () => () => {} },
  });
  flush();
  const row = box.querySelectorAll(".trow")[1]!;
  row.querySelector('button[aria-haspopup="menu"]')!.click();
  flush();
  assertEquals([reports.map((e) => (e as Error).message), row.classList.contains("sel")], [["no menu"], false]);
});

/**
 * The panel on a fake page, drawn from `queue`, its rows made from a root font of `rem` px: its draws are
 * counted, and run only when a test says (`frame`); after each, the observers tell what they see, as a
 * browser's do after a draw. `seen` gives its list `height` px, as the panel's layout does.
 */
function mounted(queue: string[], rem = REM) {
  const doc = new Browser();
  const box = doc.el("div");
  doc.body.append(box);
  const frames: (() => void)[] = [];
  const edits: (readonly string[])[] = [];
  const menus: (string | undefined)[] = [];
  let draws = 0;
  const dispatch = upNextPanel(box as unknown as HTMLElement, synced(queue), {}, {
    doc,
    frames: handFrames(doc, (draw) => frames.push(() => (draws++, draw()))),
    report: (error) => {
      throw error;
    },
    confirm: () => {},
    node: {
      edit: (_, next) => (edits.push(next), Promise.resolve()),
      queue: () => Promise.resolve(),
      mark: () => {},
      preview: () => {},
      editor: () => {},
      menu: (anchor) => menus.push(anchor.closest("li")?.dataset.at),
    },
    storage: { get: () => null, set: () => {} },
    remPx: () => rem,
    sort: () => {},
    lists: { add: () => () => {} },
  });
  /** Runs the frames asked for, the observers telling what they see after each, until none is asked for. */
  const frame = () => {
    while (frames.length) {
      frames.splice(0).forEach((f) => f());
      doc.deliver();
    }
  };
  frame();
  const counted = () => {
    const was = draws;
    frame();
    return draws - was;
  };
  const list = () => box.querySelector("ul.trows")!;
  /** The list is `height` px high, as the panel lays it out, and `width` px wide. */
  const seen = (height: number, width = 360) => {
    doc.resize(box.querySelector(".tlist")!, { width, height: height + 40 });
    doc.resize(list(), { width, height });
    list().clientHeight = height;
    frame();
  };
  /** The list scrolled to `top`, as a user scrolls it. */
  const scrolled = (top: number) => {
    const ul = list();
    ul.scrollHeight = 1e9;
    ul.scrollTop = top;
    ul.fire("scroll");
    frame();
  };
  /** The `data-at` of the drawn rows, as runs: [first, last] of each. */
  const drawn = () => {
    const out: [number, number][] = [];
    for (const li of box.querySelectorAll("li[data-at]")) {
      const at = Number(li.dataset.at);
      const last = out.at(-1);
      if (last && last[1] === at - 1) last[1] = at;
      else out.push([at, at]);
    }
    return out;
  };
  return { doc, box, dispatch, frame, counted, edits, menus, list, seen, scrolled, drawn };
}

Deno.test("a one-row edit with no drag draws the panel once: no row's size asks for another draw", () => {
  const p = mounted([A, B, C]);
  for (const li of p.box.querySelectorAll("li")) p.doc.resize(li, { width: 300, height: 52 });
  assertEquals(p.counted(), 0);
  p.dispatch({ type: "synced", ...synced([A, C, C]) });
  assertEquals([p.counted(), p.box.querySelectorAll(".trow").map((r) => r.dataset.mid)], [1, [A, C, C]]);
});

Deno.test("the panel's list is drawn in its own height and scroll: the rows seen and 4 beyond, gaps for the rest, the count under it", () => {
  const p = mounted(many(10000));
  p.seen(600);
  const gaps = () => p.list().querySelectorAll("li.gap").map((li) => li.style.getPropertyValue("--height"));
  // Compact (360px wide): 81px rows, 600px seen is 8 of them, and 4 more.
  assertEquals([p.drawn(), gaps(), p.list().style.getPropertyValue("--row"), p.box.querySelector(".loadmore")!.text], [[[0, 11]], [(9988 * 81) + "px"], "81px", "10000 tracks"]);
  p.scrolled(81 * 5000);
  assertEquals([p.drawn(), gaps()], [[[4996, 5011]], [(4996 * 81) + "px", (4988 * 81) + "px"]]);
});

Deno.test("a larger root font makes the panel's rows taller, so a large text size isn't clipped", () => {
  const wide = mounted([A, B], 24);
  assertEquals(wide.list().style.getPropertyValue("--row"), "80px");
  wide.seen(600);
  assertEquals(wide.list().style.getPropertyValue("--row"), "116px");
});

Deno.test("a player event that changes nothing drawn changes no node of a long panel scrolled down, and the next one draws what changed", () => {
  const p = mounted(many(10000));
  p.seen(600);
  p.scrolled(81 * 5000);
  let changed = 0;
  p.doc.recorders.add({ target: p.box, changed: () => void changed++ });
  const s = synced(many(10000));
  p.dispatch({ type: "synced", ...s, player: { ...s.player } });
  p.frame();
  const none = changed;
  p.dispatch({ type: "synced", ...s, tracks: new Map([[A, track(A, { title: "Retitled" })], [B, track(B)]]) });
  p.frame();
  assertEquals([none, changed > 0], [0, true]);
});

Deno.test("a menu kept open while the panel scrolls away keeps its row and node, and the rows seen are drawn besides", () => {
  const p = mounted(many(1000));
  p.seen(600);
  const li = p.box.querySelector('li[data-at="2"]')!;
  li.querySelector(".trow")!.click(); // compact: the menu opens at the row
  p.frame();
  p.scrolled(81 * 500);
  assertEquals([p.menus, p.drawn(), p.box.querySelector('li[data-at="2"]') === li, li.querySelector(".trow")!.classList.contains("sel")], [["2"], [[2, 2], [496, 511]], true, true]);
});

Deno.test("a drag lands a row further for each row's height the pointer went, to the nearest, even let go before the drag is drawn", () => {
  const p = mounted([A, B, C]);
  const handle = p.box.querySelector(".handle")!;
  handle.pointer("pointerdown", { pointerId: 1, clientY: 0, button: 0 });
  handle.pointer("pointerup", { pointerId: 1, clientY: 91, button: 0 }); // 60px rows: 1.5 rows, to the nearest 2
  assertEquals(p.edits, [[B, C, A]]);
  p.frame();
});

/** Where a drag of `key` in `s` from y 0 would land: the place of the row marked `drop`. */
const dropOf = (s: State, key: string, y: number, scrolled = 0) =>
  after(s, { type: "row-drag-began", key, pointerId: 1, y: 0 }, ...(scrolled ? [{ type: "drag-scrolled", by: scrolled } as const] : []), {
    type: "row-drag-moved",
    key,
    pointerId: 1,
    y,
  }).state.rows.findIndex((r) => r.drop);

Deno.test("a dragged row lands a row further for every row's height the pointer and the scroll took it, to the nearest, within the list", () => {
  const s = start([A, B, C]);
  assertEquals([dropOf(s, A + "#0", 29), dropOf(s, A + "#0", 31), dropOf(s, A + "#0", 89), dropOf(s, A + "#0", 91), dropOf(s, A + "#0", 40, 50), dropOf(s, A + "#0", 1000)], [0, 1, 1, 2, 2, 2]);
  assertEquals([dropOf(s, C + "#0", -31), dropOf(s, C + "#0", -1000)], [1, 0]);
  // The compact layout's rows are 81px: 100px is one of them, and two wide ones.
  assertEquals([dropOf(after(s, { type: "resized", width: 360 }).state, A + "#0", 100), dropOf(s, A + "#0", 100)], [1, 2]);
});

Deno.test("a drag moves its row by index on letting go; a second pointer, a drop on its own place and Esc move nothing", () => {
  const s = start([A, B, A]);
  const key = A + "#1";
  const moved = after(
    s,
    { type: "row-drag-began", key, pointerId: 1, y: 150 },
    { type: "row-drag-began", key: B + "#0", pointerId: 2, y: 90 }, // ignored
    { type: "row-drag-ended", key: B + "#0", pointerId: 2, y: 0 }, // not its pointer
    { type: "row-drag-moved", key, pointerId: 1, y: 10 },
    { type: "row-drag-ended", key, pointerId: 1, y: 10 },
  );
  assertEquals([moved.state.drag, moved.effects], [null, [{ type: "edit", expect: [A, B, A], next: [A, A, B], label: 'Moved "Song A"' }]]);
  const began = { type: "row-drag-began", key, pointerId: 1, y: 150 } as const;
  assertEquals(after(s, began, { type: "row-drag-ended", key, pointerId: 1, y: 155 }).effects, []);
  const cancelled = after(s, began, { type: "row-drag-cancelled", key }, { type: "row-drag-ended", key, pointerId: 1, y: 10 });
  assertEquals([cancelled.state.drag, cancelled.effects], [null, []]);
});

Deno.test("a drag counts what the panel scrolled under it, and ends when its row goes or the browser takes the pointer", () => {
  const s = start([A, B, C]);
  const key = A + "#0";
  const began = { type: "row-drag-began", key, pointerId: 1, y: 30 } as const;
  const scrolled = after(s, began, { type: "drag-scrolled", by: 100 }, { type: "row-drag-ended", key, pointerId: 1, y: 60 });
  assertEquals(scrolled.effects, [{ type: "edit", expect: [A, B, C], next: [B, C, A], label: 'Moved "Song A"' }]);
  assertEquals(after(s, began, { type: "synced", ...synced([B, C]) }).state.drag, null); // the drag ends with its row
  assertEquals(after(s, { type: "row-drag-began", key, pointerId: 1, y: 30 }, { type: "row-drag-dropped", key, pointerId: 1 }).state.drag, null);
  assertEquals(after(start([A]), { type: "row-drag-began", key, pointerId: 1, y: 30 }).state.drag, null); // one song: nothing to reorder
});

Deno.test("a drag across rows not drawn keeps its row drawn as the list scrolls away, and lands as far as the scroll took it", () => {
  const key = C + "#0";
  const s = after(seenStart([C, ...many(999)], 600), { type: "row-drag-began", key, pointerId: 1, y: 30 }).state;
  // The list scrolls 100 rows under the pointer, which stays where it is.
  const away = after(s, { type: "drag-scrolled", by: 6000 }, { type: "seen", top: 6000, height: 600 }, { type: "row-drag-moved", key, pointerId: 1, y: 30 }).state;
  assertEquals([runs(away), away.rows.find((r) => r.drop)?.at, away.rows[0]!.dragging], [[[0, 0], [96, 113]], 100, true]);
  const edit = after(away, { type: "row-drag-ended", key, pointerId: 1, y: 30 }).effects[0] as Extract<Effect, { type: "edit" }>;
  assertEquals([edit.next.indexOf(C), edit.next.length], [100, 1000]);
});

/* ------------------------------------------------------------ the view (#274, S2) */

const viewStart = (queue: string[], s: Synced = synced(queue)): State => initial(s, {}, "view", REM).state;
const matching =(...hashes: string[]): ViewAction => ({ type: "narrowed", narrow: { kind: "matched", set: new Set(hashes), filters: 0 } });
const failed: ViewAction = { type: "narrowed", narrow: { kind: "failed", reason: "The node is not answering." } };

Deno.test("narrow.js's states are the view's narrowing: all, the server's set with the filters on, or none on a failure, saying why", () => {
  const set = new Set([A]);
  const ctx = { nFilters: 2 };
  const matched = narrowOf({ kind: "matched", data: set }, ctx) as { kind: string; set: unknown; filters: number };
  assertEquals(
    [narrowOf({ kind: "all" }, ctx), [matched.kind, matched.set === set, matched.filters], narrowOf({ kind: "failed", error: { status: 0 } }, ctx)],
    [{ kind: "all" }, ["matched", true, 2], { kind: "failed", reason: "The node did not answer. Try again in a moment." }],
  );
  // A lookup that answers more than the set (the library's) says where the set is in its answer.
  const library = narrowOf({ kind: "matched", data: { tracks: set, playlists: null } }, ctx, (data) => (data as { tracks: Set<string> }).tracks) as { set: unknown };
  assertEquals(library.set === set, true);
});

Deno.test("a narrowed view draws only the rows its set holds, each keyed as in the whole Up next and at its queue index", () => {
  const s = after(viewStart([A, B, A, C]), matching(A)).state;
  assertEquals([s.rows.map((r) => [r.key, r.at]), s.matched], [[[A + "#0", 0], [A + "#1", 2]], 2]);
  // B alone: its one copy, at 1.
  assertEquals(after(viewStart([A, B, A, C]), matching(B)).state.rows.map((r) => [r.key, r.at]), [[B + "#0", 1]]);
});

Deno.test("a failed search draws no rows, never the unnarrowed ones; Show all asks to clear the narrowing", () => {
  const s = after(viewStart([A, B]), failed).state;
  assertEquals([s.rows.length, s.matched, after(s, { type: "show-all" }).effects], [0, 0, [{ type: "show-all" }]]);
});

Deno.test("the same narrowing told again changes nothing: the view isn't drawn again", () => {
  const set = new Set([A]);
  const s = after(viewStart([A, B]), { type: "narrowed", narrow: { kind: "matched", set, filters: 0 } }).state;
  const all = viewStart([A]);
  assertEquals([update(s, { type: "narrowed", narrow: { kind: "matched", set, filters: 0 } }).state === s, update(all, { type: "narrowed", narrow: { kind: "all" } }).state === all], [true, true]);
});

Deno.test("while narrowed, reordering is off: no handle, no menu steps, no drag, no Alt-move; a drag under way ends", () => {
  const s = after(viewStart([A, B, C]), matching(A, B)).state;
  const menu = after(s, { type: "row-open", key: B + "#0", anchor: "more" }).effects[0] as Extract<Effect, { type: "menu" }>;
  assertEquals([s.ctx.reorder?.enabled, menu.at, menu.extra.map((e) => e.label)], [false, 1, ["Move to next", "Remove from Up next"]]);
  assertEquals([after(s, { type: "row-drag-began", key: A + "#0", pointerId: 1, y: 0 }).state.drag, after(s, { type: "row-key", key: A + "#0", act: { type: "move", to: 1 } }).effects], [null, []]);
  const dragging = after(viewStart([A, B, C]), { type: "row-drag-began", key: A + "#0", pointerId: 1, y: 0 }).state;
  assertEquals([dragging.drag !== null, after(dragging, matching(A)).state.drag], [true, null]);
});

Deno.test("a narrowed row's edits go by its queue index: Remove from its menu removes the copy the user sees", () => {
  const s = after(viewStart([A, B, A, C]), matching(A)).state;
  const menu = after(s, { type: "row-open", key: A + "#1", anchor: "more" }).effects[0] as Extract<Effect, { type: "menu" }>;
  const remove = menu.extra.find((e) => e.label === "Remove from Up next")!.act;
  assertEquals(after(s, remove).effects.map((e) => e.type === "edit" && e.next), [[A, B, C]]);
});

Deno.test("a narrowed view draws the window of the rows it shows, each at its queue index, and its scroll moves through them", () => {
  const s = after(viewStart(many(200)), matching(A), { type: "seen", top: 0, height: 600 }).state;
  const down = after(s, { type: "seen", top: 60 * 50, height: 600 }).state;
  assertEquals([runs(s), s.matched, s.rows.at(-1)!.at, runs(down), down.rows[0]!.at], [[[0, 13]], 100, 26, [[46, 63]], 92]);
});

/** The view drawn from `s` on a fake page: the text of each top-level element, in order. */
function drawnTexts(s: State): string[] {
  const doc = new Browser();
  const box = doc.el("div");
  renderer<ViewAction>(box, doc, () => {})(queueView(s));
  return box.children.map((c) => (c as unknown as { text: string }).text);
}

Deno.test("the view shows Now playing while something plays, then the count, the filter bar while narrowed, and the rows", () => {
  const playing = synced([A, B]);
  const nowC = { ...playing, player: { ...playing.player, now: C } };
  const idle = { ...playing, player: { ...playing.player, state: "idle" as const, now: C } };
  const texts = drawnTexts(after(viewStart([A, B], nowC), matching(A)).state);
  assertEquals(texts.slice(0, 4), ["Now playing", "SCSong CArtist", "Next · 2 songs", "Showing 1 of 2 · filteredReordering is off while filteredShow all"]);
  assertEquals(drawnTexts(viewStart([A, B], idle))[0], "Ready · 2 songs");
  assertEquals(drawnTexts(after(viewStart([A, B]), failed).state), ["Next · 2 songs", "Showing 0 of 2 · filteredSearch failed, nothing shownShow all"]);
  assertEquals(drawnTexts(viewStart([])), ["Next · 0 songs", "Nothing queuedOpen any track and choose Queue next or Queue last."]);
});

Deno.test("a column resized by a key is kept; a cell telling its width keeps nothing", () => {
  const s = after(viewStart([A, B]), { type: "resized", width: 1000 }, { type: "col-measured", id: "bpm", px: 64 }, { type: "col-measured", id: "key", px: 72 });
  assertEquals(s.effects, []);
  assertEquals(after(s.state, { type: "col-stepped", id: "bpm", by: 8 }).effects, [{ type: "save-widths", widths: { bpm: 72, key: 64 } }]);
});

/** The view on a fake page, drawn from `queue`, its frames run when a test says; what its effects asked is collected. */
function viewMounted(queue: string[]) {
  const doc = new Browser();
  const box = doc.el("div");
  doc.body.append(box);
  const frames: (() => void)[] = [];
  const menus: (string | undefined)[] = [];
  const asked: string[] = [];
  const kept: [string, string][] = [];
  const root = upNextView(box as unknown as HTMLElement, synced(queue), {}, {
    doc,
    frames: handFrames(doc, (draw) => frames.push(draw)),
    report: (error) => {
      throw error;
    },
    confirm: () => {},
    node: {
      edit: () => Promise.resolve(),
      queue: () => Promise.resolve(),
      mark: () => {},
      preview: () => {},
      editor: () => {},
      menu: (anchor) => menus.push(anchor.closest("li")?.dataset.at),
    },
    storage: { get: () => null, set: (k, v) => kept.push([k, v]) },
    remPx: () => 16,
    sort: () => {},
    lists: { add: () => () => {} },
    clearNarrowing: () => asked.push("clear narrowing"),
  });
  const frame = () => {
    while (frames.length) frames.splice(0).forEach((f) => f());
  };
  frame();
  return { doc, box, root, frame, menus, asked, kept };
}

Deno.test("a narrowed row's menu opens at its own row, found by its queue index", () => {
  const v = viewMounted([A, B, A, C]);
  v.root.dispatch(matching(A, C));
  v.frame();
  const more = (at: string) => v.box.querySelector('li[data-at="' + at + '"] button[aria-haspopup="menu"]')!;
  more("2").click(); // A's second copy, the second row drawn
  more("3").click(); // C, the third row drawn, at 3
  v.root.dispatch(matching(B)); // not drawn yet: the page still shows A, A, C
  more("2").click(); // a row the narrowing took away opens nothing
  v.frame();
  more("1").click(); // B, the one row drawn now
  assertEquals(v.menus, ["2", "3", "1"]);
});

Deno.test("a menu asked for before Up next's change is drawn opens at the row the page shows for it", () => {
  const v = viewMounted([A, B, C]);
  const bMenu = v.box.querySelector('li[data-at="1"] button[aria-haspopup="menu"]')!;
  v.root.dispatch({ type: "synced", ...synced([C, A, B]) }); // B is at 2 now; the page still shows it at 1
  bMenu.click();
  assertEquals(v.menus, ["1"]);
});

Deno.test("the view's Show all clears the narrowing; a stopped view draws nothing and takes no action after", () => {
  const v = viewMounted([A, B]);
  v.root.dispatch(failed);
  v.frame();
  v.box.querySelector(".qfilter button")!.click();
  v.root.stop();
  const left = v.box.children.length;
  v.root.dispatch({ type: "synced", ...synced([A, B, C]) });
  v.frame();
  assertEquals([v.asked, left, v.box.children.length], [["clear narrowing"], 0, 0]);
});

/* ------------------------------------------------------------ focus from the state (#274, S2.2) */

/** Each drawn row that carries a focus token (RowIn.focusAsk): its key and the token. */
const asks = (s: State) => s.rows.filter((r) => r.focusAsk !== null).map((r) => [r.key, r.focusAsk]);
const step = (key: string, by: 1 | -1 | "first" | "last" | "page-up" | "page-down"): ViewAction => ({ type: "row-step", key, by });

Deno.test("a key step moves the Tab stop among the drawn rows and asks for its focus; a step past an end asks again", () => {
  const s = start([A, B, C]);
  const down = after(s, step(A + "#0", 1)).state;
  const end = after(down, step(B + "#0", "last")).state;
  const past = after(end, step(C + "#0", 1)).state;
  const home = after(past, step(C + "#0", "first")).state;
  const up = after(home, step(A + "#0", -1)).state;
  assertEquals(asks(s), []); // a first draw asks for nothing
  assertEquals([down.tabStop, asks(down)], [B + "#0", [[B + "#0", 1]]]);
  assertEquals([end.tabStop, asks(end), asks(past), asks(home), asks(up)], [C + "#0", [[C + "#0", 2]], [[C + "#0", 3]], [[A + "#0", 4]], [[A + "#0", 5]]]);
  // Only the old and the new Tab stop change object: the draw skips the rest.
  assertEquals(down.rows.map((r, i) => r === s.rows[i]), [false, false, true]);
});

Deno.test("only the row a step went to carries the ask: a click elsewhere takes it away, a removed head's next row asks nothing", () => {
  const stepped = after(start([A, B, C]), step(A + "#0", 1)).state;
  const clicked = after(stepped, { type: "row-focus", key: C + "#0" }).state;
  assertEquals([clicked.tabStop, asks(clicked)], [C + "#0", []]);
  // The playing track leaves Up next's head: the new first row is the Tab stop, and takes no focus.
  const played = after(start([A, B, C]), { type: "synced", ...synced([B, C]) }).state;
  assertEquals([played.rows[0]!.tabStop, asks(played)], [true, []]);
});

Deno.test("a player event and a row removed above keep the stepped row's ask as it was: nothing asks for the focus again", () => {
  const s = after(start([A, B, C]), step(A + "#0", 1), step(B + "#0", 1)).state; // C, asked twice
  const evented = after(s, { type: "synced", ...synced([A, B, C]), player: { ...s.player, state: "paused" } }).state;
  const removed = after(s, { type: "synced", ...synced([B, C]) }).state; // A, above C, goes
  assertEquals([asks(evented), evented.tabStop, asks(removed), removed.tabStop], [[[C + "#0", 2]], C + "#0", [[C + "#0", 2]], C + "#0"]);
});

Deno.test("a step to the window's edge and past it draws the row it goes to, which carries the ask in that draw", () => {
  const s = seenStart(many(130), 600); // rows 0 to 13
  const edge = after(s, step(s.keys[13]!, 1));
  const past = after(edge.state, step(A + "#7", 1)).state;
  assertEquals([edge.state.tabStop, runs(edge.state), asks(edge.state), edge.effects], [A + "#7", [[0, 14]], [[A + "#7", 1]], []]);
  assertEquals([runs(past), asks(past)], [[[0, 13], [15, 15]], [[B + "#7", 2]]]);
});

Deno.test("End and Home go to the real ends of 10,000 rows: the row is drawn after a gap and asked for, in one draw", () => {
  const s = seenStart(many(10000), 600);
  const end = after(s, step(s.keys[3]!, "last"));
  assertEquals([end.state.tabStop, runs(end.state), asks(end.state), end.effects], [B + "#4999", [[0, 13], [9999, 9999]], [[B + "#4999", 1]], []]);
  // The browser scrolled the last row into view; Home goes back.
  const home = after(end.state, { type: "seen", top: 599400, height: 600 }, step(B + "#4999", "first")).state;
  assertEquals([home.tabStop, runs(home), asks(home)], [A + "#0", [[0, 0], [9986, 9999]], [[A + "#0", 2]]]);
});

Deno.test("PageDown and PageUp move a page, the rows seen less one, clamped to the ends; before anything is seen, one row", () => {
  const s = seenStart(many(100), 600); // 10 rows seen: a page is 9
  const at = (t: State) => t.rows.find((r) => r.tabStop)!.at;
  const down = after(s, step(A + "#0", "page-down")).state;
  const twice = after(down, step(B + "#4", "page-down")).state;
  const up = after(twice, step(A + "#9", "page-up")).state;
  const top = after(up, step(B + "#4", "page-up"), step(A + "#0", "page-up")).state;
  const bottom = after(s, step(B + "#47", "page-down")).state;
  assertEquals([at(down), at(twice), at(up), at(top), asks(top), at(bottom)], [9, 18, 9, 0, [[A + "#0", 5]], 99]);
  assertEquals(at(after(start(many(100)), step(A + "#0", "page-down")).state), 1);
});

Deno.test("on a page of its own, End on 10,000 rows focuses the last row as the draw creates it, once; Home the first, PageDown a page on", () => {
  const p = mounted(many(10000));
  p.seen(600); // compact: 81px rows, 7 seen, a page of 6
  const trowAt = (at: number) => p.box.querySelector('li[data-at="' + at + '"] .trow');
  trowAt(0)!.focus();
  p.frame();
  const end = p.doc.press("End");
  p.frame();
  const last = trowAt(9999)!;
  assertEquals([end.defaultPrevented, p.doc.activeElement === last, last.focusCalls.length, last.scrolls.length], [true, true, 1, 1]);
  p.doc.press("Home");
  p.frame();
  p.doc.press("PageDown");
  p.frame();
  assertEquals([p.doc.activeElement === trowAt(6), trowAt(0)!.focusCalls.length], [true, 2]);
});

Deno.test("narrowed, a step goes only through the rows the view shows", () => {
  const s = after(viewStart([A, B, A, C, A]), matching(A)).state;
  const down = after(s, step(A + "#0", 1)).state;
  const end = after(down, step(A + "#1", "last")).state;
  assertEquals(
    [down.tabStop, asks(down), end.tabStop, asks(end), end.rows.find((r) => r.tabStop)!.at],
    [A + "#1", [[A + "#1", 1]], A + "#2", [[A + "#2", 2]], 4],
  );
});

Deno.test("a step from a row that went away does nothing", () => {
  const s = start([A, B]);
  assertEquals(update(s, step(C + "#0", 1)).state === s, true);
});
