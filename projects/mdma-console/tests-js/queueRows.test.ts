/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Up next's real rows in the full player's panel (#274): upNext.ts's utsikt rows (trackRow.ts), fed by
// queue.js, the action menu on overlays.ts, and the panel's Clear, on an in-memory page (fakeBrowser.ts)
// behind a faked node. Everything happens through the page's own wiring: the player, queue, tracks,
// notation and marks events, clicks, keys, touches and the observers utsikt watches with.
import { Browser, type El, install, type Txt } from "./fakeBrowser.ts";
import { type Answer, assertEquals, fakeNode, settle } from "./fakeNode.ts";

const doc = new Browser();
install(doc);
const panel = doc.el("div", { class: "q-panel", "data-queue": "" }); // as app.html has it: upNext.ts draws the scroller in it
const clearButton = doc.el("button", { class: "btn ghost", "data-clear": "" });
doc.body.append(
  doc.el("aside", { class: "side" }, clearButton, panel),
  doc.el("div", { id: "overlays" }),
  doc.el("div", { id: "toast" }),
);

// Imported once the page is there, and wired as app.js wires it.
const core = await import("../static/js/core.js");
const layer = await import("../static/js/overlays.ts");
const lists = await import("../static/js/lists.js");
const queue = await import("../static/js/queue.js");
const { placeholderTrack } = await import("../static/js/logic.js");
core.init();
lists.init();
queue.init();

const EVENTS = ["player", "queue", "tracks", "notation"];
const EDIT = "POST /api/queue/edit";
const MENU_BUTTON = '[aria-haspopup="menu"]';
const A = "sha256:a", B = "sha256:b", C = "sha256:c", D = "sha256:d";
for (const hash of [A, B, C, D]) core.store.tracks.set(hash, { ...placeholderTrack(hash), title: "Song " + hash.slice(-1), artist: "Artist" });

/** Up next is `hashes`, said by an event, and drawn. */
function queued(hashes: string[]): void {
  (core.store.player as { queue: string[] }).queue = hashes.slice();
  core.emit("queue");
  doc.animate();
}

/**
 * The tests share one page, so each starts from a panel with no gesture, menu, focus or settling left by
 * another, ended as a user would end them: the menu closed, Esc (a drag's gesture), every pointer the
 * tests use let go of, a mouse press in the list (ends a settling swipe or drag), the player idle.
 */
function fresh(): void {
  layer.closeMenu();
  (core.store.player as { state: string }).state = "idle";
  core.emit("player");
  queued([]); // what a test wrote on a row's nodes goes with them: a row nothing changed in is not drawn again
  queued([A]);
  const list = panel.querySelector("ul.trows")!;
  for (const pointerId of [3, 7, 9]) list.pointer("pointercancel", { pointerType: "touch", pointerId });
  doc.activeElement = null;
  doc.press("Escape");
  list.pointer("pointerdown", { pointerType: "mouse", pointerId: 99 });
  list.pointer("pointerup", { pointerType: "mouse", pointerId: 99 });
  doc.animate();
  doc.activeElement = null;
}

/** A test of this page, from a fresh panel (see `fresh`), whatever ran before it. */
function test(name: string, fn: () => void | Promise<void>): void {
  Deno.test(name, async () => {
    fresh();
    await fn();
  });
}

/** The row of the panel at queue index `at`. */
const rowAt = (at: number) => panel.querySelector('li[data-at="' + at + '"] .trow') as El | null;
const active = () => doc.activeElement as El | null;
/** What the toast says, drawn in its frame (toast.ts). */
const toastText = () => {
  doc.animate();
  return doc.querySelector("#toast-msg")!.textContent;
};

/** The node answers each edit with `answer`; restored after `fn`. */
async function withNode(answer: Answer, fn: (node: ReturnType<typeof fakeNode>) => Promise<void> | void): Promise<void> {
  const node = fakeNode({ [EDIT]: answer });
  try {
    await fn(node);
  } finally {
    node.restore();
    doc.activeElement = null;
  }
}

const edits = (node: ReturnType<typeof fakeNode>) => node.posts().filter((s) => s.path === "/api/queue/edit").map((s) => s.body);

for (const event of EVENTS) {
  test("an empty panel is drawn again on a " + event + " event", () => {
    queued([]);
    const empty = "Next · 0 songsNothing queuedOpen any track and choose Queue next or Queue last.";
    assertEquals(panel.text, empty);
    // What the last draw wrote is put back by the next one.
    (panel.querySelector(".q-label")!.firstChild as Txt).data = "drawn before the change";
    core.emit(event);
    doc.animate();
    assertEquals(panel.text, empty);
  });
}

test("the panel's rows are trackList rows, one per song, by queue index", () => {
  queued([A, B, A]);
  assertEquals(panel.querySelectorAll(".trow").map((r) => [r.closest("li")!.dataset.at, r.dataset.mid]), [["0", A], ["1", B], ["2", A]]);
});

/** Writes over the title of the row at `at`, as a stale draw would have left it: the next draw must put it back. */
function staleTitle(at: number): El {
  const title = rowAt(at)!.querySelector(".t")!;
  (title.firstChild as Txt).data = "drawn before the change";
  return title;
}

/** The catalogue holds a newer copy of B, titled `title`, while `fn` runs: the next event draws it. */
function retitledB(title: string, fn: () => void): void {
  const t = core.store.tracks.get(B)!;
  core.store.tracks.set(B, { ...t, title });
  try {
    fn();
  } finally {
    core.store.tracks.set(B, t);
  }
}

// The rows are utsikt's, keyed hash#nth (#274's plan): a redraw keeps a row's node, where the DOM rows
// were made anew, so the focus never leaves it. Each event reads the store anew, so the newer copy of a
// track is what it draws; the row's title shows the redraw happened.
for (const event of EVENTS) {
  test("a " + event + " event draws a row whose track changed, and the focused row keeps the focus", () => {
    queued([A, B, C]);
    const before = rowAt(1)!;
    before.focus();
    doc.animate(); // the focus is drawn: the row is the Tab stop
    retitledB("Song b, newer", () => {
      core.emit(event);
      doc.animate();
    });
    const after = rowAt(1)!;
    assertEquals([after === before, after.querySelector(".t")!.textContent, active() === after], [true, "Song b, newer", true]);
  });
}

// utsikt's memo (v0.20.0): a row whose data is the same object as at the last draw is skipped, nothing
// under it read or written. What a test writes on a row's nodes shows which rows a draw went through.
test("a one-row change of Up next draws that row alone: the others keep their nodes, as they were drawn", () => {
  queued([A, B, C]);
  rowAt(0)!.focus(); // the Tab stop is a row that stays: one that goes would move it
  doc.animate();
  doc.activeElement = null;
  const [a, c] = [rowAt(0)!, rowAt(2)!];
  for (const at of [0, 1, 2]) staleTitle(at);
  queued([A, D, C]);
  assertEquals(
    [rowAt(0) === a, rowAt(2) === c, panel.querySelectorAll(".trow .t").map((t) => t.textContent)],
    [true, true, ["drawn before the change", "Song d", "drawn before the change"]],
  );
});

test("a row's menu opening draws that row alone, and its close draws it again", () => {
  queued([A, B, C]);
  rowAt(1)!.focus(); // the Tab stop is the row the menu is of, as the menu's close gives it the focus back
  doc.animate();
  const [first, , last] = [0, 1, 2].map(staleTitle);
  clickedWithMouse(rowAt(1)!.querySelector(MENU_BUTTON)!);
  doc.animate();
  const opened = [rowAt(1)!.classList.contains("sel"), first!.textContent, last!.textContent];
  layer.closeMenu();
  doc.animate();
  assertEquals(
    [opened, rowAt(1)!.classList.contains("sel"), first!.textContent, last!.textContent],
    [[true, "drawn before the change", "drawn before the change"], false, "drawn before the change", "drawn before the change"],
  );
});

test("a row's open menu stays anchored, and keeps the focus, while each event draws its row anew", () => {
  queued([A, B, C]);
  clickedWithMouse(rowAt(1)!.querySelector(MENU_BUTTON)!);
  doc.animate();
  const menu = doc.querySelector("#menu")!;
  assertEquals([menu !== null, rowAt(1)!.querySelector(MENU_BUTTON)!.classList.contains("opening")], [true, true]);
  for (const event of EVENTS) {
    const old = rowAt(1)!.querySelector(MENU_BUTTON)!;
    // The event draws the newer copy of the track: the row is drawn anew, at the same nodes.
    retitledB("Song b, " + event, () => {
      core.emit(event);
      doc.mutated();
    });
    const anchor = rowAt(1)!.querySelector(MENU_BUTTON)!;
    assertEquals(
      [event, rowAt(1)!.querySelector(".t")!.textContent, anchor === old, anchor.classList.contains("opening"), doc.querySelector("#menu") === menu, menu.contains(active())],
      [event, "Song b, " + event, true, true, true, true],
    );
  }
  layer.closeMenu();
  doc.animate();
  assertEquals([rowAt(1)!.querySelector(MENU_BUTTON)!.classList.contains("opening"), rowAt(1)!.classList.contains("sel")], [false, false]);
});

test("Alt+Down moves the row, and the focus follows it to where it landed", async () => {
  await withNode({ status: 200, body: { queue: [B, A, C], previous: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    rowAt(0)!.focus();
    doc.press("ArrowDown", { altKey: true });
    await settle();
    doc.animate();
    assertEquals(edits(node), [{ expect: [A, B, C], queue: [B, A, C] }]);
    assertEquals([active() === rowAt(1), active()!.dataset.mid], [true, A]);
  });
});

test("Alt+Up on the first row and Alt+Down on the last move nothing and keep the browser's default", async () => {
  await withNode({ status: 200, body: { queue: [A, B, C], previous: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    rowAt(0)!.focus();
    const up = doc.press("ArrowUp", { altKey: true });
    rowAt(2)!.focus();
    const down = doc.press("ArrowDown", { altKey: true });
    await settle();
    assertEquals([edits(node), up.defaultPrevented, down.defaultPrevented], [[], false, false]);
  });
});

test("a move the node refuses is said, and a later change of Up next leaves the focus where it was", async () => {
  await withNode({ status: 409, body: { error: "stale", queue: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    rowAt(0)!.focus();
    doc.press("ArrowDown", { altKey: true });
    await settle();
    assertEquals([edits(node).length, toastText()], [1, "Up next changed, try again"]);
    core.applyQueue([A, B, C, D]); // another device queued one
    doc.animate();
    assertEquals([active() === rowAt(0), active()!.dataset.mid], [true, A]);
  });
});

test("the panel's Clear clears the live Up next at once with 5 songs or fewer", async () => {
  await withNode({ status: 200, body: { queue: [], previous: [A, B, C] } }, async (node) => {
    queued([A, B]);
    (core.store.player as { queue: string[] }).queue = [A, B, C]; // newer than the rows: no event yet
    clearButton.click();
    await settle();
    assertEquals(edits(node), [{ expect: [A, B, C], queue: [] }]);
  });
});

test("the panel's Clear over 5 songs asks first, and clears on OK", async () => {
  const six = [A, B, C, D, A, B];
  await withNode({ status: 200, body: { queue: [], previous: six } }, async (node) => {
    queued(six);
    clearButton.click();
    doc.animate();
    const confirm = doc.querySelector("#confirm")!;
    assertEquals([confirm.querySelector("p")!.textContent, edits(node).length], ["This removes 6 songs from Up next.", 0]);
    confirm.querySelectorAll("button").find((b) => b.textContent === "Clear")!.click();
    await settle();
    doc.animate();
    assertEquals(edits(node), [{ expect: six, queue: [] }]);
  });
});

test("the panel's Clear over 5 songs sends nothing on Cancel", async () => {
  const six = [A, B, C, D, A, B];
  await withNode({ status: 200, body: { queue: [], previous: six } }, async (node) => {
    queued(six);
    clearButton.click();
    doc.animate();
    doc.querySelector("#confirm")!.querySelectorAll("button").find((b) => b.textContent === "Cancel")!.click();
    await settle();
    doc.animate();
    assertEquals([edits(node).length, doc.querySelector("#confirm")], [0, null]);
  });
});

test("Clear with an empty Up next sends nothing and asks nothing", async () => {
  await withNode({ status: 200, body: { queue: [], previous: [] } }, async (node) => {
    queued([]);
    clearButton.click();
    await settle();
    doc.animate();
    assertEquals([edits(node), doc.querySelector("#confirm")], [[], null]);
  });
});

/* ------------------------------------------------------------ what the panel draws and counts */

/** The player is in `state`, said by an event, and drawn. */
function playerIs(state: "idle" | "playing"): void {
  (core.store.player as { state: string }).state = state;
  core.emit("player");
  doc.animate();
}

test("the panel counts its songs: Ready while nothing plays, Next while it does, and the list's foot says the tracks", () => {
  queued([A, B, A]);
  const label = () => panel.querySelector(".q-label")!.textContent;
  const foot = () => panel.querySelector(".loadmore")!.textContent;
  assertEquals([label(), foot()], ["Ready · 3 songs", "3 tracks"]);
  playerIs("playing");
  assertEquals(label(), "Next · 3 songs");
  queued([A]);
  assertEquals([label(), foot()], ["Next · 1 song", "1 track"]);
  playerIs("idle");
});

test("a queue event's sync and draw read as much of Up next at 10,000 songs as at 1,000", () => {
  /** The reads of Up next's songs (index reads) that a one-song change of an Up next of `n` makes, through the page's own wiring. */
  const reads = (n: number) => {
    queued(Array.from({ length: n }, (_, i) => [A, B, C, D][i % 4]!));
    const next = (core.store.player as { queue: string[] }).queue.slice();
    next[1] = D;
    let count = 0;
    (core.store.player as { queue: string[] }).queue = new Proxy(next, {
      get(target, key, receiver) {
        if (typeof key === "string" && /^\d+$/.test(key)) count++;
        return Reflect.get(target, key, receiver);
      },
    });
    core.emit("queue");
    doc.animate();
    return { count, drawn: rowAt(1)!.dataset.mid };
  };
  const [small, big] = [reads(1000), reads(10000)];
  queued([]);
  // The same reads, whatever else of the page a test left drawn: the panel reads its drawn rows (upNext.test.ts counts them).
  assertEquals(big, small);
});

test("the panel's list draws the rows its height shows and 4 beyond, the count under them, and its own scroll draws the rows it comes to", () => {
  queued(Array.from({ length: 1000 }, (_, i) => [A, B, C, D][i % 4]!));
  const ul = panel.querySelector("ul.trows")!;
  const drawn = () => panel.querySelectorAll("li[data-at]").map((li) => Number(li.dataset.at));
  const scroll = (top: number) => {
    ul.scrollTop = top;
    ul.fire("scroll");
    doc.animate();
  };
  Object.assign(ul, { scrollHeight: 60000, clientHeight: 600 });
  doc.resize(ul, { width: 300, height: 600 }); // the panel's layout gives the list its height
  doc.animate();
  try {
    // 60px rows (the panel is not measured here, so not compact): 10 seen, 4 more below.
    assertEquals([drawn(), panel.querySelector(".loadmore")!.textContent], [Array.from({ length: 14 }, (_, i) => i), "1000 tracks"]);
    rowAt(1)!.focus(); // the Tab stop, kept drawn wherever the list scrolls
    doc.animate();
    scroll(60000);
    assertEquals([drawn(), doc.activeElement === rowAt(1)], [[1, ...Array.from({ length: 14 }, (_, i) => 986 + i)], true]);
  } finally {
    scroll(0);
    doc.resize(ul, { width: 0, height: 0 });
    doc.animate();
    queued([]);
  }
});

test("a change of the key notation alone draws the Key cells anew, in the new notation", () => {
  const t = core.store.tracks.get(A)!;
  const was = core.getKeyNotation();
  core.store.tracks.set(A, { ...t, key: { musical: "A minor", camelot: "8A", open_key: "1m" } });
  try {
    core.setKeyNotation("camelot");
    queued([A, B]);
    const cell = () => rowAt(0)!.querySelector('[data-col="key"]')!.textContent;
    const before = cell();
    core.setKeyNotation("musical"); // the notation event, and nothing else
    doc.animate();
    assertEquals([before, cell()], ["8A", "A minor"]);
  } finally {
    core.store.tracks.set(A, t);
    core.setKeyNotation(was);
    doc.animate();
  }
});

test("a marks event draws the heart anew", () => {
  queued([A, B]);
  const heart = () => rowAt(0)!.querySelector(".heart-btn")!.classList.contains("on");
  assertEquals(heart(), false);
  const t = core.store.tracks.get(A)!;
  core.store.tracks.set(A, { ...t, marks: ["liked"] });
  try {
    core.emit("marks");
    doc.animate();
    assertEquals(heart(), true);
  } finally {
    core.store.tracks.set(A, t);
    core.emit("marks");
    doc.animate();
  }
});

test("a compact panel places the menu at the row, and a wide one at the more button", () => {
  queued([A, B, C]);
  const list = panel.querySelector(".tlist")!;
  doc.resize(list, { width: 360, height: 0 });
  doc.animate();
  assertEquals(panel.querySelector(".tlist")!.classList.contains("compact"), true);
  clickedWithMouse(rowAt(1)!);
  doc.animate();
  assertEquals([rowAt(1)!.classList.contains("opening"), rowAt(1)!.querySelector(MENU_BUTTON)!.classList.contains("opening")], [true, false]);
  layer.closeMenu();
  doc.resize(list, { width: 0, height: 0 });
  doc.animate();
  assertEquals([panel.querySelector(".tlist")!.classList.contains("compact"), rowAt(1)!.classList.contains("opening")], [false, false]);
});

/* ------------------------------------------------------------ the row menu's edits */

/** A mouse's click on `el`, with the press and release before it, as a browser gives them. */
function clickedWithMouse(el: El): void {
  el.pointer("pointerdown", { pointerType: "mouse", pointerId: 11 });
  el.pointer("pointerup", { pointerType: "mouse", pointerId: 11 });
  el.click();
}

/** Opens the menu of the row at `at` and chooses `label`. */
function choose(at: number, label: string): void {
  clickedWithMouse(rowAt(at)!.querySelector(MENU_BUTTON)!);
  doc.animate();
  const item = doc.querySelector("#menu")!.querySelectorAll("button").find((b) => b.textContent === label);
  if (!item) throw new Error("no menu item " + label);
  item.click();
}

/** The labels of the menu of the row at `at`. */
function menuLabels(at: number): string[] {
  clickedWithMouse(rowAt(at)!.querySelector(MENU_BUTTON)!);
  doc.animate();
  const labels = doc.querySelector("#menu")!.querySelectorAll("button").map((b) => b.textContent);
  layer.closeMenu();
  doc.animate();
  return labels;
}

test("a row's menu offers Move to next (but on the first row), Remove, and the moves that have room", () => {
  queued([A, B, C]);
  const ours = (at: number) => menuLabels(at).filter((l) => ["Move to next", "Remove from Up next", "Move up (Alt+↑)", "Move down (Alt+↓)"].includes(l));
  assertEquals([ours(0), ours(1), ours(2)], [
    ["Remove from Up next", "Move down (Alt+↓)"],
    ["Move to next", "Remove from Up next", "Move up (Alt+↑)", "Move down (Alt+↓)"],
    ["Move to next", "Remove from Up next", "Move up (Alt+↑)"],
  ]);
  queued([A]);
  assertEquals(ours(0), ["Remove from Up next"]);
});

test("the menu's Remove, Move to next and Move down edit Up next by index, on the Up next the menu was opened on", async () => {
  await withNode({ status: 200, body: { queue: [A, B, A], previous: [A, B, A] } }, async (node) => {
    queued([A, B, A]);
    choose(2, "Remove from Up next");
    await settle();
    choose(2, "Move to next");
    await settle();
    choose(0, "Move down (Alt+↓)");
    await settle();
    assertEquals(edits(node), [
      { expect: [A, B, A], queue: [A, B] },
      { expect: [A, B, A], queue: [A, A, B] },
      { expect: [A, B, A], queue: [B, A, A] },
    ]);
    assertEquals(toastText(), 'Moved "Song a"');
  });
});

test("a remove the node refuses is said, and the row stays", async () => {
  await withNode({ status: 409, body: { error: "stale", queue: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    choose(1, "Remove from Up next");
    await settle();
    doc.animate();
    assertEquals([edits(node).length, toastText(), panel.querySelectorAll(".trow").map((r) => r.dataset.mid)], [1, "Up next changed, try again", [A, B, C]]);
  });
});

test("a single song has no moves: Alt+Up and Alt+Down keep the browser's default and send nothing", async () => {
  await withNode({ status: 200, body: { queue: [A], previous: [A] } }, async (node) => {
    queued([A]);
    rowAt(0)!.focus();
    const up = doc.press("ArrowUp", { altKey: true });
    const down = doc.press("ArrowDown", { altKey: true });
    await settle();
    assertEquals([edits(node), up.defaultPrevented, down.defaultPrevented, rowAt(0)!.querySelector(".handle")!.classList.contains("off")], [[], false, false, true]);
  });
});

/* ------------------------------------------------------------ swipe left removes */

const touch = (x: number, y = 20) => ({ pointerType: "touch", pointerId: 7, clientX: x, clientY: y });
const swipeOf = (at: number) => {
  const row = rowAt(at)!;
  return [row.style.getPropertyValue("--swipe-dx"), row.closest("li")!.querySelector(".swipe")!.getAttribute("class"), row.classList.contains("swiping")];
};

test("a swipe left follows the finger, arms the hint past the threshold, and removes the row when let go", async () => {
  await withNode({ status: 200, body: { queue: [A, C], previous: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    const row = rowAt(1)!;
    row.pointer("pointerdown", touch(300));
    doc.animate(); // the press is drawn: the rows know of the swipe
    row.pointer("pointermove", touch(250));
    doc.animate();
    assertEquals(swipeOf(1), ["-50px", "swipe left", true]);
    row.pointer("pointermove", touch(100));
    doc.animate();
    assertEquals(swipeOf(1), ["-160px", "swipe left armed", true]); // it follows the finger up to 160px
    row.pointer("pointerup", touch(100));
    await settle();
    doc.animate();
    assertEquals([edits(node), toastText()], [[{ expect: [A, B, C], queue: [A, C] }], 'Removed "Song b"']);
    assertEquals(panel.querySelectorAll(".trow").map((r) => r.dataset.mid), [A, C]);
  });
});

test("a short swipe snaps back, and the click after it does not open the menu; the next tap does", async () => {
  await withNode({ status: 200, body: { queue: [A, B, C], previous: [A, B, C] } }, (node) => {
    queued([A, B, C]);
    const row = rowAt(1)!;
    row.pointer("pointerdown", touch(300));
    doc.animate();
    row.pointer("pointermove", touch(250));
    row.pointer("pointerup", touch(250));
    row.click();
    doc.animate();
    assertEquals([edits(node), swipeOf(1), doc.querySelector("#menu")], [[], ["", "swipe left", false], null]);
    row.pointer("pointerdown", touch(300));
    row.pointer("pointerup", touch(300));
    row.click();
    doc.animate();
    assertEquals(doc.querySelector("#menu") !== null, true);
    layer.closeMenu();
    doc.animate();
  });
});

test("a mostly vertical touch is a scroll: the row does not move and nothing is removed", async () => {
  await withNode({ status: 200, body: { queue: [A, C], previous: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    const row = rowAt(1)!;
    row.pointer("pointerdown", touch(300, 20));
    doc.animate();
    row.pointer("pointermove", touch(290, 80));
    row.pointer("pointermove", touch(100, 80)); // the gesture is a scroll for good: going across now moves nothing
    row.pointer("pointerup", touch(100, 80));
    await settle();
    doc.animate();
    assertEquals([edits(node), swipeOf(1)], [[], ["", "swipe left", false]]);
  });
});

test("a swipe the browser takes (pointercancel) snaps back and removes nothing", async () => {
  await withNode({ status: 200, body: { queue: [A, C], previous: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    const row = rowAt(1)!;
    row.pointer("pointerdown", touch(300));
    doc.animate();
    row.pointer("pointermove", touch(100));
    row.pointer("pointercancel", touch(100));
    await settle();
    doc.animate();
    assertEquals([edits(node), swipeOf(1)], [[], ["", "swipe left", false]]);
  });
});

test("a mouse starts no swipe, and a tap on a row's button, drifting within the slop, stays its click", async () => {
  await withNode({ status: 200, body: { queue: [A, C], previous: [A, B, C] } }, (node) => {
    queued([A, B, C]);
    const row = rowAt(1)!;
    row.pointer("pointerdown", { pointerType: "mouse", clientX: 300 });
    row.pointer("pointermove", { pointerType: "mouse", clientX: 100 });
    row.pointer("pointerup", { pointerType: "mouse", clientX: 100 });
    const more = row.querySelector(MENU_BUTTON)!;
    more.pointer("pointerdown", touch(300));
    doc.animate();
    more.pointer("pointermove", touch(295));
    assertEquals([more.captured, row.captured], [7, null]); // the browser's own capture of a touch, not the row's
    more.pointer("pointerup", touch(295));
    more.click();
    doc.animate();
    assertEquals([edits(node), swipeOf(1), doc.querySelector("#menu") !== null], [[], ["", "swipe left", false], true]);
    layer.closeMenu();
    doc.animate();
  });
});

test("a swipe can start on a row's button: past the slop the row takes the finger, and removes the row when let go", async () => {
  await withNode({ status: 200, body: { queue: [A, C], previous: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    const row = rowAt(1)!;
    const more = row.querySelector(MENU_BUTTON)!;
    more.pointer("pointerdown", touch(300));
    doc.animate();
    more.pointer("pointermove", touch(280)); // past the slop: the row takes the finger from the button
    const captured = [more.captured, row.captured];
    row.pointer("pointermove", touch(150)); // the browser now sends it to the row
    doc.animate();
    const shown = swipeOf(1);
    row.pointer("pointerup", touch(150));
    row.click(); // the browser's click after the swipe
    await settle();
    doc.animate();
    assertEquals([captured, shown], [[null, 7], ["-150px", "swipe left armed", true]]);
    assertEquals([edits(node), doc.querySelector("#menu")], [[{ expect: [A, B, C], queue: [A, C] }], null]);
  });
});

/* ------------------------------------------------------------ drag to reorder */

const handleAt = (at: number) => rowAt(at)!.closest("li")!.querySelector(".handle")!;
const mouse = (y: number) => ({ pointerId: 9, clientX: 10, clientY: y });
/** Each row's li classes, in order: where the drag is and where it would land. */
const marks = () => panel.querySelectorAll("li").map((li) => li.getAttribute("class") ?? "");

test("a drag on a row's handle shows where it lands, and letting go moves it there through the edit route", async () => {
  await withNode({ status: 200, body: { queue: [B, C, A], previous: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    const handle = handleAt(0);
    handle.pointer("pointerdown", mouse(30));
    // A drag autoscrolls in every frame while it lasts: the page never settles, so it runs a frame at a time.
    doc.step();
    assertEquals([handle.captured, marks()], [9, ["dragging drop", "", ""]]); // where it began, it lands on itself: no line
    handle.pointer("pointermove", mouse(160)); // 130px down: two 60px rows, to the nearest
    doc.step();
    assertEquals(marks(), ["dragging", "", "drop"]);
    handle.pointer("pointerup", mouse(160));
    await settle();
    doc.animate();
    assertEquals(edits(node), [{ expect: [A, B, C], queue: [B, C, A] }]);
    assertEquals([toastText(), panel.querySelectorAll(".trow").map((r) => r.dataset.mid), marks()], ['Moved "Song a"', [B, C, A], ["", "", ""]]);
  });
});

test("Esc cancels a drag: nothing moves, and the pointer's letting go does nothing more", async () => {
  await withNode({ status: 200, body: { queue: [B, C, A], previous: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    const handle = handleAt(0);
    handle.pointer("pointerdown", mouse(30));
    handle.pointer("pointermove", mouse(160));
    // A drag autoscrolls in every frame while it lasts: the page never settles, so it runs a frame at a time.
    doc.step();
    doc.press("Escape");
    doc.animate();
    assertEquals(marks(), ["", "", ""]);
    handle.pointer("pointerup", mouse(160));
    await settle();
    doc.animate();
    assertEquals(edits(node), []);
  });
});

test("a drag the browser takes (pointercancel), or one let go where it began, moves nothing", async () => {
  await withNode({ status: 200, body: { queue: [B, C, A], previous: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    const handle = handleAt(0);
    handle.pointer("pointerdown", mouse(30));
    handle.pointer("pointermove", mouse(160));
    handle.pointer("pointercancel", mouse(160));
    doc.animate();
    handleAt(1).pointer("pointerdown", mouse(90));
    handleAt(1).pointer("pointermove", mouse(100));
    handleAt(1).pointer("pointerup", mouse(100));
    await settle();
    doc.animate();
    assertEquals([edits(node), marks()], [[], ["", "", ""]]);
  });
});

test("a drag the node refuses is said, and the rows stay as they were", async () => {
  await withNode({ status: 409, body: { error: "stale", queue: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    const handle = handleAt(2);
    handle.pointer("pointerdown", mouse(150));
    handle.pointer("pointermove", mouse(20));
    handle.pointer("pointerup", mouse(20));
    await settle();
    doc.animate();
    assertEquals(edits(node), [{ expect: [A, B, C], queue: [C, A, B] }]);
    assertEquals([toastText(), panel.querySelectorAll(".trow").map((r) => r.dataset.mid)], ["Up next changed, try again", [A, B, C]]);
  });
});

test("the click after a drag opens no menu, and only the main button drags", async () => {
  await withNode({ status: 200, body: { queue: [B, A, C], previous: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    const handle = handleAt(0);
    handle.pointer("pointerdown", { ...mouse(30), button: 2 });
    assertEquals([handle.captured, marks()], [null, ["", "", ""]]);
    handle.pointer("pointerup", { ...mouse(30), button: 2 });
    handle.pointer("pointerdown", mouse(30));
    handle.pointer("pointermove", mouse(100));
    handle.pointer("pointerup", mouse(100));
    handle.click(); // the browser's click after letting go, at the handle that held the pointer
    await settle();
    doc.animate();
    assertEquals([edits(node), doc.querySelector("#menu")], [[{ expect: [A, B, C], queue: [B, A, C] }], null]);
  });
});

test("a single song does not drag: its handle is off and captures nothing", async () => {
  await withNode({ status: 200, body: { queue: [A], previous: [A] } }, async (node) => {
    queued([A]);
    const handle = handleAt(0);
    handle.pointer("pointerdown", mouse(30));
    handle.pointer("pointermove", mouse(200));
    handle.pointer("pointerup", mouse(200));
    await settle();
    assertEquals([handle.classList.contains("off"), handle.captured, edits(node), marks()], [true, null, [], [""]]);
  });
});

test("near the bottom of the panel's list a drag scrolls the list, and the row lands as far as the scroll took it", async () => {
  await withNode({ status: 200, body: { queue: [B, C, D, A], previous: [A, B, C, D] } }, async (node) => {
    queued([A, B, C, D]);
    // The list is the panel's scroller (its own height, from the panel's layout).
    const scroller = panel.querySelector("ul.trows")!;
    Object.assign(scroller, { rect: { x: 0, y: 0, width: 300, height: 180 }, scrollHeight: 1000, clientHeight: 180 });
    const handle = handleAt(0);
    handle.pointer("pointerdown", mouse(30));
    // A drag autoscrolls in every frame while it lasts: the page never settles, so it runs a frame at a time.
    doc.step(); // the drag is drawn: the list now autoscrolls, and hears where the pointer goes
    handle.pointer("pointermove", mouse(179)); // 149px alone is 2.48 rows of 60px: it would land after C, not D
    doc.step();
    doc.step();
    const scrolled = scroller.scrollTop as number;
    handle.pointer("pointerup", mouse(179));
    await settle();
    doc.animate();
    assertEquals([scrolled > 11, edits(node)], [true, [{ expect: [A, B, C, D], queue: [B, C, D, A] }]]);
    scroller.scrollTop = 0;
  });
});

/* ------------------------------------------------------------ what is utsikt's stays utsikt's */

test("a submenu from a row's menu (Set energy) stays anchored at the row across each event's redraw, and nothing but utsikt writes on the row", () => {
  queued([A, B, C]);
  const more = rowAt(1)!.querySelector(MENU_BUTTON)!;
  const writes: unknown[] = [];
  const toggle = more.classList.toggle;
  (more.classList as { toggle: typeof toggle }).toggle = (...args) => (writes.push(args), toggle(...args));
  try {
    choose(1, "Set energy ›");
    doc.animate();
    const menu = doc.querySelector("#menu")!;
    const marked = () => [rowAt(1)!.querySelector(MENU_BUTTON) === more, more.classList.contains("opening"), rowAt(1)!.classList.contains("sel")];
    assertEquals([menu.querySelector(".mh .t")!.textContent, marked()], ["Energy", [true, true, true]]);
    for (const event of EVENTS) {
      core.emit(event);
      doc.mutated();
      assertEquals([event, doc.querySelector("#menu") === menu, marked()], [event, true, [true, true, true]]);
    }
    layer.closeMenu();
    doc.animate();
    assertEquals([marked(), writes], [[true, false, false], []]);
  } finally {
    (more.classList as { toggle: typeof toggle }).toggle = toggle;
  }
});

test("a mouse press after a touch swipe ends it: the click opens the menu, a mouse captures nothing", async () => {
  await withNode({ status: 200, body: { queue: [A, B, C], previous: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    const row = rowAt(1)!;
    row.pointer("pointerdown", touch(300));
    doc.animate();
    row.pointer("pointermove", touch(250));
    row.pointer("pointerup", touch(250)); // a short swipe: no click comes after it
    doc.animate();
    const li = row.closest("li")!;
    li.pointer("pointerdown", { pointerType: "mouse", pointerId: 3, clientX: 10 });
    const captured = [li.captured, row.captured];
    li.pointer("pointerup", { pointerType: "mouse", pointerId: 3, clientX: 10 });
    row.click();
    doc.animate();
    await settle();
    assertEquals([edits(node), captured, doc.querySelector("#menu") !== null], [[], [null, null], true]);
    layer.closeMenu();
    doc.animate();
  });
});

test("the panel's Tab stop is the row's own, drawn from its state, and j from the bare page enters at it at the draw", () => {
  queued([A, B, C]);
  const tabs = () => panel.querySelectorAll(".trow").map((r) => r.getAttribute("tabindex"));
  const drawn = tabs();
  rowAt(2)!.focus();
  const unwritten = tabs(); // before the draw the focus asks for: nothing wrote on the rows
  doc.animate();
  assertEquals([unwritten, tabs()], [drawn, ["-1", "-1", "0"]]);
  doc.activeElement = null;
  const e = doc.press("j");
  const atKey = [e.defaultPrevented, active()];
  doc.animate();
  assertEquals([atKey, active() === rowAt(2)], [[true, null], true]);
  doc.activeElement = null;
});

// From the bare page (#274 S4.4): j and k enter the list at its Tab stop, g at its first row, G at its last,
// through the registry of mounted lists (rowWorld.js) and the list's own state: the focus comes at the draw.
const BARE_KEYS: [string, { shiftKey?: boolean }, number][] = [["j", {}, 1], ["k", {}, 1], ["J", {}, 1], ["g", {}, 0], ["G", { shiftKey: true }, 2]];
for (const [key, held, to] of BARE_KEYS) {
  test(key + " from the bare page enters the panel at row " + to + ", at the draw", () => {
    queued([A, B, C]);
    rowAt(1)!.focus(); // the Tab stop
    doc.animate();
    doc.activeElement = null;
    const e = doc.press(key, held);
    doc.animate();
    assertEquals([e.defaultPrevented, active() === rowAt(to)], [true, true]);
    doc.activeElement = null;
  });
}

test("from the bare page, a key with a modifier, Shift on j, the arrows and Home are left to the browser, and so is j while something has the focus", () => {
  queued([A, B, C]);
  for (const [key, held] of [["j", { ctrlKey: true }], ["g", { altKey: true }], ["j", { shiftKey: true }], ["ArrowDown", {}], ["Home", {}]] as const) {
    doc.activeElement = null;
    const e = doc.press(key, held);
    doc.animate();
    assertEquals([key, held, e.defaultPrevented, active()], [key, held, false, null]);
  }
  clearButton.focus();
  const e = doc.press("j");
  doc.animate();
  assertEquals([e.defaultPrevented, active() === clearButton], [false, true]);
  doc.activeElement = null;
});

test("an empty panel has no row to enter: j from the bare page is left to the browser", () => {
  queued([]);
  doc.activeElement = null;
  const e = doc.press("j");
  doc.animate();
  assertEquals([e.defaultPrevented, active()], [false, null]);
});

// Focus from the state (#274, S2.2): a row key gives an action, utsikt stops its default, and the draw
// focuses the row the state names, scrolling it into view: one focus and one scroll, both at the draw,
// none at the key.
const KEY_STEPS: [string, { shiftKey?: boolean }, number, number][] = [
  ["ArrowDown", {}, 0, 1],
  ["j", {}, 0, 1],
  ["ArrowUp", {}, 2, 1],
  ["k", {}, 2, 1],
  ["Home", {}, 2, 0],
  ["g", {}, 2, 0],
  ["End", {}, 0, 2],
  ["G", { shiftKey: true }, 0, 2],
];
for (const [key, held, from, to] of KEY_STEPS) {
  test(key + " on a panel row moves the focus from row " + from + " to row " + to + " at the draw, through utsikt alone", () => {
    queued([A, B, C]);
    rowAt(from)!.focus();
    doc.animate();
    const target = rowAt(to)!;
    const [focused, scrolled] = [target.focusCalls.length, target.scrolls.length];
    const e = doc.press(key, held);
    const atKey = [e.defaultPrevented, active() === rowAt(from), target.focusCalls.length - focused, target.scrolls.length - scrolled];
    doc.animate();
    const tabs = panel.querySelectorAll(".trow").map((r) => r.getAttribute("tabindex"));
    assertEquals(
      [atKey, active() === target, target.focusCalls.length - focused, target.scrolls.length - scrolled, tabs[to]],
      [[true, true, 0, 0], true, 1, 1, "0"],
    );
    doc.activeElement = null;
  });
}

/** The panel's row at `at` focused by a key step from the row above it, as a user gets there. */
function steppedTo(at: number): El {
  rowAt(at - 1)!.focus();
  doc.animate();
  doc.press("ArrowDown");
  doc.animate();
  const row = rowAt(at)!;
  if (active() !== row) throw new Error("the step did not focus row " + at);
  return row;
}

test("a player event keeps a stepped row's focus and Tab stop, and asks for no focus or scroll again", () => {
  queued([A, B, C]);
  const row = steppedTo(2);
  const [focused, scrolled] = [row.focusCalls.length, row.scrolls.length];
  (core.store.player as { state: string }).state = "paused";
  core.emit("player");
  doc.animate();
  assertEquals([rowAt(2) === row, active() === row, row.getAttribute("tabindex"), row.focusCalls.length - focused, row.scrolls.length - scrolled], [true, true, "0", 0, 0]);
  doc.activeElement = null;
});

test("a row removed above the focused one keeps the focus on the same row, its node and Tab stop", () => {
  queued([A, B, C]);
  const row = steppedTo(2); // C
  const [focused, scrolled] = [row.focusCalls.length, row.scrolls.length];
  queued([B, C]); // A, above it, goes
  assertEquals(
    [rowAt(1) === row, active() === row, row.dataset.mid, row.getAttribute("tabindex"), row.focusCalls.length - focused, row.scrolls.length - scrolled],
    [true, true, C, "0", 0, 0],
  );
  doc.activeElement = null;
});

test("Up next's head leaving it moves no focus: the new first row is the Tab stop, and the page keeps its focus", () => {
  queued([A, B, C]);
  rowAt(0)!.focus(); // A is the Tab stop, and the focus leaves the page
  doc.animate();
  doc.activeElement = null;
  const first = rowAt(1)!; // B, which becomes the first row
  const calls = first.focusCalls.length;
  queued([B, C]);
  assertEquals([rowAt(0) === first, first.getAttribute("tabindex"), first.focusCalls.length - calls, active()], [true, "0", 0, null]);
});

// The panel's paging step is upNext.test.ts's, on a page of its own: this page's panel keeps the pages a test drew.

test("a menu opened before the draw catches up opens at the track's row, found by key, not by an index the draw hasn't drawn", () => {
  queued([A, B]);
  (core.store.player as { queue: string[] }).queue = [C, A, B];
  core.emit("queue"); // the state has [C, A, B]; the page still shows [A, B]
  clickedWithMouse(rowAt(1)!.querySelector(MENU_BUTTON)!); // B, at 2 in the state, at 1 on the page
  doc.animate();
  const menu = doc.querySelector("#menu");
  assertEquals([menu !== null, menu?.querySelector(".t")?.textContent, rowAt(2)!.dataset.mid, rowAt(2)!.querySelector(MENU_BUTTON)!.classList.contains("opening")], [true, "Song b", B, true]);
  layer.closeMenu();
  doc.animate();
});
