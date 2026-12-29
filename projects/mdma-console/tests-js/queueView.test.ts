/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The `#/queue` view (#274, S2) on an in-memory page (fakeBrowser.ts) behind a faked node: queue.js's
// route, drawn by router.js, with upNext.ts's utsikt root for Up next, narrow.js's bar above it
// and Recently played below it. Everything happens through the page's own wiring: the router, the
// player, queue and tracks events, clicks, keys and pointers.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals, fakeNode, settle } from "./fakeNode.ts";

const doc = new Browser();
install(doc);
const viewRoot = doc.el("section", { id: "view" });
doc.body.append(
  viewRoot,
  doc.el("div", { id: "overlays" }),
  doc.el("div", { id: "toast" }),
);
// The address bar: the router reads it; a test moves it and draws the route, as a hashchange does.
let hash = "#/queue";
(globalThis as Record<string, unknown>).location = {
  get hash() {
    return hash;
  },
};

const A = "sha256:a", B = "sha256:b", C = "sha256:c", D = "sha256:d";
const EDIT = "POST /api/queue/edit";
const HISTORY = "GET /api/history?limit=50";
const plays = { status: 200, body: { plays: [{ hash: C, at_ms: 2 }, { hash: D, at_ms: 1 }], next: null } };
// One node for the page; a test sets the answers it needs.
const node = fakeNode({ [HISTORY]: plays, [EDIT]: { status: 200, body: { queue: [], previous: [] } } });

// Imported once the page is there, and wired as app.js wires it.
const core = await import("../static/js/core.js");
const layer = await import("../static/js/overlays.ts");
const router = await import("../static/js/router.js");
const lists = await import("../static/js/lists.js");
const queue = await import("../static/js/queue.js");
const { placeholderTrack } = await import("../static/js/logic.js");
const { browserStorage } = await import("../static/js/storage.ts");
const { widthsKey } = await import("../static/js/trackListLogic.js");
core.init();
lists.init();
queue.init();
router.route("settings", (root: El) => root.append(doc.el("h1")));
/** The views' narrowing texts (core.js store.nb), by view key. */
const narrowing = core.store.nb as Record<string, string>;
for (const h of [A, B, C, D]) core.store.tracks.set(h, { ...placeholderTrack(h), title: "Song " + h.slice(-1), artist: "Artist" });

/** The route at `to` drawn, as the router draws it on a hashchange. */
function go(to: string): void {
  hash = to;
  router.renderRoute();
  doc.animate();
}

/** Up next is `hashes`, said by an event, and drawn. */
function queued(hashes: string[]): void {
  (core.store.player as { queue: string[] }).queue = hashes.slice();
  core.emit("queue");
  doc.animate();
}

const qview = () => viewRoot.querySelector(".qview")!;
const history = () => viewRoot.querySelector(".qhistory")!;
/** Up next's rows: [queue index, track] of each. */
const rows = () => qview().querySelectorAll("li[data-at] .trow[data-mid]").map((r) => [r.closest("li")!.dataset.at, r.dataset.mid]);
const rowAt = (at: number) => qview().querySelector('li[data-at="' + at + '"] .trow')!;
const menuButton = (at: number) => rowAt(at).querySelector('button[aria-haspopup="menu"]')!;
const clearButton = () => viewRoot.querySelector(".topbar button")!;
const edits = () => node.posts().filter((s) => s.path === "/api/queue/edit").map((s) => s.body);
/** What the toast says, drawn in its frame (toast.ts). */
const toastText = () => {
  doc.animate();
  return doc.querySelector("#toast-msg")!.textContent;
};

/**
 * The view's search: `text` typed into its bar, the server answering with `matched`. narrow.js keeps an
 * answer per query for the module's life (cleared by narrow.js init's tracks listener, which needs the
 * filter sheet's page): so each test searches for a text of its own, and this checks the node was asked.
 */
async function narrowedTo(text: string, matched: string[]): Promise<void> {
  const path = "/api/tracks/match?q=" + text;
  node.answers["GET " + path] = { status: 200, body: matched };
  const asked = () => node.sent.filter((s) => s.path === path).length;
  const before = asked();
  narrowing.queue = text;
  core.emit("filters", "queue");
  await settle();
  doc.animate();
  // The view drew this test's answer, not one narrow.js kept from another test.
  if (asked() !== before + 1) throw new Error("the view did not ask the node for " + path);
}

/** Each test starts on a fresh `#/queue`: nothing narrowed, no menu, the player idle, nothing sent. */
function test(name: string, fn: () => void | Promise<void>): void {
  Deno.test(name, async () => {
    layer.closeMenu();
    narrowing.queue = "";
    (core.store.player as { state: string; now: string | null }).state = "idle";
    (core.store.player as { now: string | null }).now = null;
    (core.store.player as { queue: string[] }).queue = [];
    Object.assign(core.store.player, { ref: null, recording: null, recording_error: null });
    node.answers[HISTORY] = plays;
    go("#/settings");
    go("#/queue");
    await settle();
    doc.animate();
    node.sent.splice(0);
    doc.activeElement = null;
    await fn();
  });
}

test("the view draws Up next's rows by queue index, under the count, and says when nothing is queued", () => {
  assertEquals(qview().text, "Next · 0 songsNothing queuedOpen any track and choose Queue next or Queue last.");
  queued([A, B, A]);
  assertEquals([rows(), qview().querySelector(".q-label")!.textContent], [[["0", A], ["1", B], ["2", A]], "Ready · 3 songs"]);
});

test("Now playing shows what plays, above the count", () => {
  queued([A]);
  Object.assign(core.store.player, { state: "playing", now: C });
  core.emit("player");
  doc.animate();
  assertEquals([qview().querySelector(".qnow .t")!.textContent, qview().querySelectorAll(".q-label").map((l) => l.textContent)], ["Song c", ["Now playing", "Next · 1 song"]]);
});

test("Now playing names a recording as the bar does, never as an unknown track", () => {
  queued([A]);
  const recording = { id: "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9", name: "Friday night", title: "Friday night", artist: "DJ Roger", cover_url: null };
  Object.assign(core.store.player, { state: "playing", now: "recording:" + recording.id, ref: { recording: recording.id }, recording, recording_error: null });
  core.emit("player");
  doc.animate();
  const shown = () => [qview().querySelector(".qnow .t")!.textContent, qview().querySelector(".qnow .m")!.textContent];
  const named = shown();
  // Untitled, it is named as the recordings page names it; unread, it says why.
  Object.assign(core.store.player, { recording: { ...recording, name: "2026-03-14", title: null } });
  core.emit("player");
  doc.animate();
  const untitled = shown();
  Object.assign(core.store.player, { recording: null, recording_error: "the library: timed out" });
  core.emit("player");
  doc.animate();
  assertEquals([named, untitled, shown()], [
    ["Friday night", "Playing recording"],
    ["2026-03-14", "Playing recording"],
    ["Recording", "Playing recording (details unavailable: the library: timed out)"],
  ]);
});

test("the topbar's Clear clears the live Up next at once with 5 songs or fewer", async () => {
  queued([A, B]);
  (core.store.player as { queue: string[] }).queue = [A, B, C]; // newer than the rows: no event yet
  clearButton().click();
  await settle();
  assertEquals(edits(), [{ expect: [A, B, C], queue: [] }]);
});

test("the topbar's Clear over 5 songs asks first: Cancel sends nothing, OK clears", async () => {
  const six = [A, B, C, D, A, B];
  queued(six);
  clearButton().click();
  doc.animate();
  const choose = (label: string) => doc.querySelector("#confirm")!.querySelectorAll("button").find((b) => b.textContent === label)!.click();
  assertEquals(doc.querySelector("#confirm p")!.textContent, "This removes 6 songs from Up next.");
  choose("Cancel");
  await settle();
  doc.animate();
  const cancelled = [edits().length, doc.querySelector("#confirm")];
  clearButton().click();
  doc.animate();
  choose("Clear");
  await settle();
  assertEquals([cancelled, edits()], [[0, null], [{ expect: six, queue: [] }]]);
});

/** Opens the menu of the row at `at` and picks `label` in it. */
function choose(at: number, label: string): void {
  menuButton(at).click();
  doc.animate();
  doc.querySelector("#menu")!.querySelectorAll("button").find((b) => b.textContent!.includes(label))!.click();
}

test("the menu's Remove edits Up next by index, and a refusal is said with the rows as they were", async () => {
  queued([A, B, A]);
  node.answers[EDIT] = { status: 200, body: { queue: [A, B], previous: [A, B, A] } };
  choose(2, "Remove from Up next");
  await settle();
  doc.animate();
  assertEquals([edits(), rows()], [[{ expect: [A, B, A], queue: [A, B] }], [["0", A], ["1", B]]]);
  node.answers[EDIT] = { status: 409, body: { error: "stale", queue: [A, B] } };
  choose(0, "Remove from Up next");
  await settle();
  doc.animate();
  assertEquals([toastText(), rows()], ["Up next changed, try again", [["0", A], ["1", B]]]);
});

test("a start while something plays is the console's own refusal; one playback refuses is said in its words", async () => {
  // The body the console's /api/start sends when something is loaded (player.rs busy_reply).
  node.answers["POST /api/start"] = { status: 409, body: { error: "busy", reason: "busy" } };
  node.answers["GET /api/player"] = { status: 200, body: { state: core.store.player.state, now: core.store.player.now, queue: [], preview: null } };
  try {
    await core.actions.start();
    await settle();
    const busy = toastText();
    node.answers["POST /api/start"] = { status: 409, body: { error: "Previewing: go back first" } };
    await core.actions.start();
    await settle();
    const refused = toastText();
    // Playback's own words, even "busy", are its refusal: only the console's reason is its own.
    node.answers["POST /api/start"] = { status: 409, body: { error: "busy" } };
    await core.actions.start();
    await settle();
    assertEquals([busy, refused, toastText()], ["Already playing", "Couldn't change Up next: Previewing: go back first", "Couldn't change Up next: busy"]);
  } finally {
    delete node.answers["POST /api/start"];
    delete node.answers["GET /api/player"];
  }
});

test("a Remove that playback refuses is said in playback's words, not as a change elsewhere", async () => {
  queued([A, B]);
  node.answers[EDIT] = { status: 409, body: { error: "Previewing: go back first" } };
  // A refusal reads the player again (core.js queueCall): it answers as it was.
  node.answers["GET /api/player"] = { status: 200, body: { state: core.store.player.state, now: core.store.player.now, queue: [A, B], preview: null } };
  try {
    choose(0, "Remove from Up next");
    await settle();
    doc.animate();
    assertEquals([toastText(), rows()], ["Couldn't change Up next: Previewing: go back first", [["0", A], ["1", B]]]);
  } finally {
    delete node.answers["GET /api/player"];
  }
});

test("Alt+Down moves a row, and the focus follows it", async () => {
  queued([A, B, C]);
  node.answers[EDIT] = { status: 200, body: { queue: [B, A, C], previous: [A, B, C] } };
  rowAt(0).focus();
  doc.animate();
  doc.press("ArrowDown", { altKey: true });
  await settle();
  doc.animate();
  assertEquals([edits(), rows().map(([, h]) => h), doc.activeElement === rowAt(1)], [[{ expect: [A, B, C], queue: [B, A, C] }], [B, A, C], true]);
});

test("narrowed, the view draws only the matching rows with the filter bar, offers no moves, and Show all clears the search", async () => {
  queued([A, B, A, C]);
  await narrowedTo("ac", [A, C]);
  const bar = qview().querySelector(".qfilter")!;
  menuButton(2).click(); // A's second copy, drawn second
  doc.animate();
  const menu = doc.querySelector("#menu")!;
  const opened = [menu.querySelector(".t")?.textContent, rowAt(2).querySelector('button[aria-haspopup="menu"]')!.classList.contains("opening")];
  const labels = menu.querySelectorAll("button").map((b) => b.textContent).filter((t) => /Up next|Move to next|Move (up|down)/.test(t!)); // the Up next moves, not the track's own items
  layer.closeMenu();
  doc.animate();
  assertEquals(
    [rows(), bar.querySelector(".msg")!.textContent, rowAt(0).closest("li")!.querySelector(".handle")!.classList.contains("off"), opened, labels],
    [[["0", A], ["2", A], ["3", C]], "Showing 3 of 4 · filteredReordering is off while filtered", true, ["Song a", true], ["Move to next", "Remove from Up next"]],
  );
  bar.querySelector("button")!.click();
  await settle();
  doc.animate();
  assertEquals([narrowing.queue, rows().length, qview().querySelector(".qfilter")], ["", 4, null]);
});

test("a narrowed row's Remove removes the copy the user sees", async () => {
  queued([A, B, A, C]);
  await narrowedTo("aa", [A]);
  const shown = rows(); // its own answer: A's two copies, not C
  node.answers[EDIT] = { status: 200, body: { queue: [A, B, C], previous: [A, B, A, C] } };
  choose(2, "Remove from Up next");
  await settle();
  assertEquals([shown, edits()], [[["0", A], ["2", A]], [{ expect: [A, B, A, C], queue: [A, B, C] }]]);
});

test("a failed search shows no rows, never the unnarrowed ones", async () => {
  queued([A, B]);
  node.answers["GET /api/tracks/match?q=zz"] = "offline";
  narrowing.queue = "zz";
  core.emit("filters", "queue");
  await settle();
  doc.animate();
  assertEquals([rows(), qview().querySelector(".qfilter .sub")!.textContent], [[], "Search failed, nothing shown"]);
});

/** The nodes changed under `el` while `fn` runs. */
function changesUnder(el: El, fn: () => void): number {
  let n = 0;
  const watch = { target: el, changed: () => void n++ };
  doc.recorders.add(watch);
  try {
    fn();
  } finally {
    doc.recorders.delete(watch);
  }
  return n;
}

test("a player event that changes nothing Up next shows changes no node in the view or in Recently played", async () => {
  queued([A, B, C]);
  await settle();
  doc.animate();
  const before = history().querySelectorAll(".trow").length;
  const changed = [qview(), history()].map((el) =>
    changesUnder(el, () => {
      core.emit("player");
      doc.animate();
    })
  );
  assertEquals([before, changed], [2, [0, 0]]);
});

test("a play that starts reloads Recently played; a player event with the same play doesn't", async () => {
  queued([A]);
  Object.assign(core.store.player, { state: "playing", now: B });
  core.emit("player");
  core.emit("player");
  await settle();
  assertEquals(node.sent.filter((s) => s.path === "/api/history?limit=50").length, 1);
});

test("a drag held near the window's bottom scrolls the page, and the row lands under the pointer after the scroll", async () => {
  const page = doc.viewport;
  Object.assign(page, { innerHeight: 180, pageHeight: 1000 });
  try {
    queued([A, B, C, D]);
    node.answers[EDIT] = { status: 200, body: { queue: [B, C, D, A], previous: [A, B, C, D] } };
    const handle = rowAt(0).closest("li")!.querySelector(".handle")!;
    const mouse = (y: number) => ({ pointerId: 9, clientX: 10, clientY: y });
    handle.pointer("pointerdown", mouse(30));
    // A drag autoscrolls in every frame while it lasts: the page never settles, so it runs a frame at a time.
    doc.step(); // the drag is drawn: the view autoscrolls the page, and hears where the pointer goes
    handle.pointer("pointermove", mouse(179)); // 149px alone is 2.48 rows of 60px: A would land after C, not D
    doc.step();
    doc.step();
    const scrolled = page.scrollY;
    handle.pointer("pointerup", mouse(179));
    await settle();
    doc.animate();
    assertEquals([scrolled > 11, edits()], [true, [{ expect: [A, B, C, D], queue: [B, C, D, A] }]]);
  } finally {
    page.scrollTo(0, 0);
    Object.assign(page, { innerHeight: 0, pageHeight: Infinity });
  }
});

test("leaving the page mid-drag leaves no gesture listening on the document, and the view is fed no more", () => {
  queued([A, B, C]);
  const handle = rowAt(0).closest("li")!.querySelector(".handle")!;
  const listening = () => doc.listeners.length + doc.capturing.length;
  const idle = listening();
  handle.pointer("pointerdown", { pointerId: 9, clientX: 10, clientY: 30 });
  doc.step(); // a drag autoscrolls in every frame while it lasts: the page never settles
  const dragging = rowAt(0).closest("li")!.classList.contains("dragging");
  const box = qview();
  go("#/settings");
  queued([C, B, A]);
  assertEquals([dragging, listening(), box.children.length, viewRoot.querySelector(".qview")], [true, idle, 0, null]);
});

test("a column's divider resizes it by pointer and by keys, Enter puts it back, and the widths are kept", () => {
  queued([A, B]);
  const list = qview().querySelector(".tlist")!;
  doc.resize(list, { width: 1000, height: 400 });
  doc.animate();
  /** The header cells laid out at `widths`, as the browser tells it after a draw. */
  const laidOut = (widths: Record<string, number>) => {
    for (const [id, width] of Object.entries(widths)) doc.resize(qview().querySelector('.th[data-col="' + id + '"]')!, { width, height: 32 });
    doc.animate();
  };
  laidOut({ title: 400, bpm: 64, key: 72, energy: 72, duration: 56 });
  const rz = () => qview().querySelector('.rz[data-col="bpm"]')!;
  const kept = () => JSON.parse(browserStorage.get(widthsKey("queue")) ?? "{}");
  rz().pointer("pointerdown", { pointerId: 3, clientX: 100 });
  doc.animate();
  rz().pointer("pointermove", { pointerId: 3, clientX: 110 });
  rz().pointer("pointerup", { pointerId: 3, clientX: 110 });
  doc.animate();
  const dragged = kept();
  laidOut({ bpm: 74, key: 62 });
  rz().focus();
  doc.press("ArrowLeft");
  const stepped = kept();
  doc.press("Enter");
  doc.animate();
  assertEquals([dragged, stepped, kept(), list.style.getPropertyValue("--tlist-cols").includes("64px")], [{ bpm: 74, key: 62 }, { bpm: 66, key: 70 }, { key: 70 }, true]);
  browserStorage.set(widthsKey("queue"), "{}");
});

// Focus from the state (#274, S2.2), as in the panel (queueRows.test.ts): the key gives an action, and
// the draw focuses the row and scrolls it into view, once.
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
  test(key + " on a view row moves the focus from row " + from + " to row " + to + " at the draw, through utsikt alone", () => {
    queued([A, B, C]);
    rowAt(from).focus();
    doc.animate();
    const target = rowAt(to);
    const [focused, scrolled] = [target.focusCalls.length, target.scrolls.length];
    const e = doc.press(key, held);
    const atKey = [e.defaultPrevented, doc.activeElement === rowAt(from), target.focusCalls.length - focused, target.scrolls.length - scrolled];
    doc.animate();
    assertEquals(
      [atKey, doc.activeElement === target, target.focusCalls.length - focused, target.scrolls.length - scrolled, target.getAttribute("tabindex")],
      [[true, true, 0, 0], true, 1, 1, "0"],
    );
  });
}

test("narrowed, Down and End step only through the rows the view shows", async () => {
  queued([A, B, A, C, A]);
  await narrowedTo("aaa", [A]);
  rowAt(0).focus();
  doc.animate();
  const e = doc.press("ArrowDown");
  const atKey = [e.defaultPrevented, doc.activeElement === rowAt(0), rowAt(2).focusCalls.length]; // no focus moved at the key
  doc.animate();
  const down = [doc.activeElement === rowAt(2), rowAt(2).focusCalls.length]; // B, at 1, is not shown
  doc.press("End");
  doc.animate();
  assertEquals([atKey, down, doc.activeElement === rowAt(4)], [[true, true, 0], [true, 1], true]);
});

test("a player event and a row removed above keep the view's focused row, and ask for no focus again", () => {
  queued([A, B, C]);
  rowAt(1).focus();
  doc.animate();
  doc.press("ArrowDown");
  doc.animate();
  const row = rowAt(2); // C
  const [focused, scrolled] = [row.focusCalls.length, row.scrolls.length];
  (core.store.player as { state: string }).state = "paused";
  core.emit("player");
  doc.animate();
  queued([B, C]); // A, above it, goes
  assertEquals(
    [rowAt(1) === row, doc.activeElement === row, row.getAttribute("tabindex"), row.focusCalls.length - focused, row.scrolls.length - scrolled],
    [true, true, "0", 0, 0],
  );
});

/** The window `innerHeight` px high, scrolled to `y`, while `fn` runs; the frame after each is run, and what it tells drawn. */
async function inWindow(innerHeight: number, fn: (scroll: (y: number) => void) => void | Promise<void>): Promise<void> {
  const page = doc.viewport;
  const drawn = () => {
    doc.tick();
    doc.animate();
  };
  Object.assign(page, { pageHeight: 1e9 });
  page.resize(innerHeight);
  drawn();
  try {
    await fn((y) => {
      page.scrollTo(0, y);
      drawn();
    });
  } finally {
    page.scrollTo(0, 0);
    page.resize(0);
    drawn();
    Object.assign(page, { pageHeight: Infinity });
  }
}

/** The `data-at` of the rows drawn in `el`, as runs: [first, last] of each. */
function runsIn(el: El): [number, number][] {
  const out: [number, number][] = [];
  for (const li of el.querySelectorAll("li[data-at]")) {
    const at = Number(li.dataset.at);
    const last = out.at(-1);
    if (last && last[1] === at - 1) last[1] = at;
    else out.push([at, at]);
  }
  return out;
}

test("End on 10,000 rows of the view focuses the last one as the draw creates it, after a gap; Home the first, PageDown a page on", async () => {
  await inWindow(600, () => {
    queued(Array.from({ length: 10000 }, (_, i) => [A, B, C, D][i % 4]!));
    doc.tick(); // the new list tells what the window shows of it
    doc.animate();
    rowAt(0).focus();
    doc.animate();
    doc.press("End");
    doc.animate();
    const end = [runsIn(qview()), doc.activeElement === rowAt(9999), rowAt(9999).focusCalls.length, rowAt(9999).scrolls.length];
    doc.press("Home");
    doc.animate();
    doc.press("PageDown"); // 600px of 60px rows: a page is 9
    doc.animate();
    assertEquals([end, doc.activeElement === rowAt(9), rowAt(9).focusCalls.length], [[[[0, 13], [9999, 9999]], true, 1, 1], true, 1]);
  });
});

test("a drag held at the window's bottom scrolls the page across rows not drawn, keeps its row and pointer, and lands as far as the page went", async () => {
  await inWindow(600, async () => {
    queued([D, ...Array.from({ length: 999 }, (_, i) => [A, B, C][i % 3]!)]);
    doc.tick();
    doc.animate();
    const li = rowAt(0).closest("li")!;
    const handle = li.querySelector(".handle")!;
    const mouse = (y: number) => ({ pointerId: 9, clientX: 10, clientY: y });
    handle.pointer("pointerdown", mouse(30));
    // A drag autoscrolls in every frame while it lasts: the page never settles, so it runs a frame at a time.
    doc.step();
    handle.pointer("pointermove", mouse(599));
    for (let i = 0; i < 100; i++) doc.step();
    const scrolled = doc.viewport.scrollY;
    const during = [runsIn(qview())[0], runsIn(qview()).at(-1)![0] > 20, rowAt(0).closest("li") === li, li.classList.contains("dragging"), handle.captured];
    handle.pointer("pointerup", mouse(599));
    await settle();
    doc.animate();
    const moved = edits()[0] as { expect: string[]; queue: string[] };
    assertEquals([scrolled > 600, during, moved.queue.indexOf(D)], [true, [[0, 0], true, true, true, 9], Math.round((569 + scrolled) / 60)]);
  });
});

test("Up next and Recently played are windowed on one page, each by what the window shows of its own list", async () => {
  const fifty = Array.from({ length: 50 }, (_, i) => ({ hash: [A, B, C, D][i % 4]!, at_ms: 1000 - i }));
  node.answers[HISTORY] = { status: 200, body: { plays: fifty, next: null } };
  go("#/settings");
  go("#/queue");
  await settle();
  doc.animate();
  await inWindow(600, (scroll) => {
    queued(Array.from({ length: 1000 }, (_, i) => [A, B, C, D][i % 4]!));
    // Where each list is on the page: Up next's 1,000 rows of 60px from 100, Recently played's from 60,200.
    qview().querySelector("ul.trows")!.rect = { x: 0, y: 100, width: 300, height: 60000 };
    history().querySelector("ul.trows")!.rect = { x: 0, y: 60200, width: 300, height: 3000 };
    scroll(30100); // Up next's 500th row at the top
    const middle = [runsIn(qview()), runsIn(history())];
    scroll(60200 + 600); // Recently played's 10th row at the top
    assertEquals([middle, runsIn(qview()), runsIn(history())], [[[[496, 513]], [[0, 13]]], [[986, 999]], [[6, 23]]]);
  });
});

// #262 S5.0, the stale window that was: when a Clear shrinks Up next above Recently played, the page lays
// Recently played out higher with no scroll, and only a draw tells its window. utsikt v0.27.0 (#57)
// re-measures every root's `watch.viewport` on the page's frame queue after any root's draw that changed
// something, so Up next's draw moves Recently played's window. The fake page lays nothing out: the test
// moves the lists' boxes by hand, as a browser would after the Clear.
test("a Clear moves Recently played up under its window, and the window follows it with no scroll", async () => {
  const many = Array.from({ length: 2000 }, (_, i) => ({ hash: [A, B, C, D][i % 4]!, at_ms: 5000 - i }));
  node.answers[HISTORY] = { status: 200, body: { plays: many, next: null } };
  go("#/settings");
  go("#/queue");
  await settle();
  doc.animate();
  await inWindow(600, (scroll) => {
    queued(Array.from({ length: 1000 }, (_, i) => [A, B, C, D][i % 4]!));
    // Up next's 1,000 rows of 60px from 100; Recently played's 2,000 from 60,200.
    qview().querySelector("ul.trows")!.rect = { x: 0, y: 100, width: 300, height: 60000 };
    history().querySelector("ul.trows")!.rect = { x: 0, y: 60200, width: 300, height: 120000 };
    scroll(60200 + 30000); // Recently played's 500th row at the top
    const before = runsIn(history());
    // The Clear: Up next has no rows, and the page lays Recently played out right under it, 60,000px
    // higher. The page is still long enough, so the browser keeps its scroll: no scroll event.
    qview().querySelector("ul.trows")!.rect = { x: 0, y: 100, width: 300, height: 0 };
    history().querySelector("ul.trows")!.rect = { x: 0, y: 200, width: 300, height: 120000 };
    queued([]);
    doc.tick();
    doc.animate();
    // Row 1,500 at the top now, 1,000 rows on from where the window was.
    assertEquals([before, runsIn(history())], [[[496, 513]], [[1496, 1513]]]);
  });
});

/* ------------------------------------------------------------ Recently played on utsikt (#274 S3.1) */

/** Recently played's rows: [index, track, when played] of each. */
const played = () =>
  history().querySelectorAll("li[data-at] .trow[data-mid]").map((r) => [r.closest("li")!.dataset.at, r.dataset.mid, r.querySelector(".played-at")!.textContent]);

test("Recently played draws each play as a track row, newest first, with when it was played", async () => {
  await settle();
  doc.animate();
  // The plays are at 2 and 1 ms after the epoch: days ago, told from the time the root was fed.
  assertEquals([history().querySelector(".q-label")!.textContent, played().map(([at, hash, when]) => [at, hash, / days ago$/.test(when!)])], [
    "Recently played",
    [["0", C, true], ["1", D, true]],
  ]);
});

test("a swipe right on a Recently played row queues its track last, and changes no Up next", async () => {
  await settle();
  doc.animate();
  node.answers["POST /api/queue"] = { status: 200, body: { queue: [D], skipped: [] } };
  const row = history().querySelectorAll(".trow")[1]!; // D
  const touch = (x: number) => ({ pointerType: "touch", pointerId: 7, clientX: x, clientY: 20 });
  row.pointer("pointerdown", touch(100));
  doc.animate(); // the press is drawn: the rows know of the swipe
  row.pointer("pointermove", touch(150));
  doc.animate();
  row.pointer("pointermove", touch(260));
  doc.animate();
  const hint = row.closest("li")!.querySelector(".swipe")!.getAttribute("class");
  row.pointer("pointerup", touch(260));
  await settle();
  doc.animate();
  const queued = node.posts().filter((s) => s.path === "/api/queue").map((s) => s.body);
  assertEquals([hint, queued.length, JSON.stringify(queued[0]).includes(D), edits()], ["swipe armed", 1, true, []]);
});

test("More loads Recently played's next 50 plays after the last one shown, and the rows follow on", async () => {
  const fifty = Array.from({ length: 50 }, (_, i) => ({ hash: [A, B, C, D][i % 4]!, at_ms: 1000 - i }));
  node.answers[HISTORY] = { status: 200, body: { plays: fifty, next: fifty[49] } };
  go("#/settings");
  go("#/queue");
  await settle();
  doc.animate();
  // A window that shows every row: the list draws them all.
  await inWindow(4000, async () => {
    const before = played().length;
    const more = () => history().querySelector(".more-history")!;
    const path = "/api/history?limit=50&before=951&before_hash=" + encodeURIComponent(B);
    node.answers["GET " + path] = { status: 200, body: { plays: [{ hash: C, at_ms: 5 }], next: null } };
    const label = more().textContent;
    more().click();
    await settle();
    doc.animate();
    assertEquals(
      [before, label, node.sent.filter((s) => s.path === path).length, played().length, played().at(-1)!.slice(0, 2), history().querySelector(".more-history")],
      [50, "More", 1, 51, ["50", C], null],
    );
  });
});
