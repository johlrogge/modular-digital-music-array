/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Up next's real rows in the full player's panel (#274): queue.js's rows drawn by trackList.js, the
// action menu on overlays.ts, and the panel's Clear, on an in-memory page (fakeBrowser.ts) behind a
// faked node. Everything happens through the page's own wiring: the
// player, queue, tracks and notation events, clicks and keys.
import { Browser, type El, install, type Txt } from "./fakeBrowser.ts";
import { type Answer, assertEquals, fakeNode, settle } from "./fakeNode.ts";

const doc = new Browser();
install(doc);
const panel = doc.el("div", { class: "q-scroll", "data-queue": "" });
const clearButton = doc.el("button", { class: "btn ghost", "data-clear": "" });
doc.body.append(
  doc.el("aside", { class: "side" }, clearButton, panel),
  doc.el("div", { id: "overlays" }),
  doc.el("div", { id: "toast" }, doc.el("span", { id: "toast-msg" }), doc.el("button", { id: "toast-act" })),
);

// Imported once the page is there, and wired as app.js wires it.
const core = await import("../static/js/core.js");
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
  doc.frame();
}

/** The row of the panel at queue index `at`. */
const rowAt = (at: number) => lists.rowAt(panel, at) as El | null;
const active = () => doc.activeElement as El | null;
const toastText = () => doc.querySelector("#toast-msg")!.textContent;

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
  Deno.test("an empty panel is drawn again on a " + event + " event", () => {
    queued([]);
    const empty = "Next · 0 songsNothing queuedOpen any track and choose Queue next or Queue last.";
    assertEquals(panel.text, empty);
    // What the last draw wrote is put back by the next one.
    (panel.querySelector(".q-label")!.firstChild as Txt).data = "drawn before the change";
    core.emit(event);
    doc.frame();
    assertEquals(panel.text, empty);
  });
}

Deno.test("the panel's rows are trackList rows, one per song, by queue index", () => {
  queued([A, B, A]);
  assertEquals(panel.querySelectorAll(".trow").map((r) => [r.closest("li")!.dataset.at, r.dataset.mid]), [["0", A], ["1", B], ["2", A]]);
});

for (const event of EVENTS) {
  Deno.test("a " + event + " event draws the rows anew, and the focused row keeps the focus", () => {
    queued([A, B, C]);
    const before = rowAt(1)!;
    before.focus();
    core.emit(event);
    doc.frame();
    const after = rowAt(1)!;
    assertEquals([after !== before, before.isConnected, active() === after], [true, false, true]);
  });
}

Deno.test("a row's open menu stays anchored, and keeps the focus, while each event draws the rows anew", () => {
  queued([A, B, C]);
  rowAt(1)!.querySelector(MENU_BUTTON)!.click();
  doc.frame();
  const menu = doc.querySelector("#menu")!;
  assertEquals([menu !== null, rowAt(1)!.querySelector(MENU_BUTTON)!.classList.contains("opening")], [true, true]);
  for (const event of EVENTS) {
    const old = rowAt(1)!.querySelector(MENU_BUTTON)!;
    core.emit(event);
    doc.mutated();
    const anchor = rowAt(1)!.querySelector(MENU_BUTTON)!;
    assertEquals(
      [event, old.isConnected, anchor.classList.contains("opening"), doc.querySelector("#menu") === menu, menu.contains(active())],
      [event, false, true, true, true],
    );
  }
  core.closeMenu();
  doc.frame();
});

Deno.test("Alt+Down moves the row, and the focus follows it to where it landed", async () => {
  await withNode({ status: 200, body: { queue: [B, A, C], previous: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    rowAt(0)!.focus();
    doc.press("ArrowDown", { altKey: true });
    await settle();
    doc.frame();
    assertEquals(edits(node), [{ expect: [A, B, C], queue: [B, A, C] }]);
    assertEquals([active() === rowAt(1), active()!.dataset.mid], [true, A]);
  });
});

Deno.test("Alt+Up on the first row and Alt+Down on the last move nothing and keep the browser's default", async () => {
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

Deno.test("a move the node refuses is said, and a later change of Up next leaves the focus where it was", async () => {
  await withNode({ status: 409, body: { error: "stale", queue: [A, B, C] } }, async (node) => {
    queued([A, B, C]);
    rowAt(0)!.focus();
    doc.press("ArrowDown", { altKey: true });
    await settle();
    assertEquals([edits(node).length, toastText()], [1, "Up next changed, try again"]);
    core.applyQueue([A, B, C, D]); // another device queued one
    doc.frame();
    assertEquals([active() === rowAt(0), active()!.dataset.mid], [true, A]);
  });
});

Deno.test("the panel's Clear clears the live Up next at once with 5 songs or fewer", async () => {
  await withNode({ status: 200, body: { queue: [], previous: [A, B, C] } }, async (node) => {
    queued([A, B]);
    (core.store.player as { queue: string[] }).queue = [A, B, C]; // newer than the rows: no event yet
    clearButton.click();
    await settle();
    assertEquals(edits(node), [{ expect: [A, B, C], queue: [] }]);
  });
});

Deno.test("the panel's Clear over 5 songs asks first, and clears on OK", async () => {
  const six = [A, B, C, D, A, B];
  await withNode({ status: 200, body: { queue: [], previous: six } }, async (node) => {
    queued(six);
    clearButton.click();
    doc.frame();
    const confirm = doc.querySelector("#confirm")!;
    assertEquals([confirm.querySelector("p")!.textContent, edits(node).length], ["This removes 6 songs from Up next.", 0]);
    confirm.querySelectorAll("button").find((b) => b.textContent === "Clear")!.click();
    await settle();
    doc.frame();
    assertEquals(edits(node), [{ expect: six, queue: [] }]);
  });
});

Deno.test("the panel's Clear over 5 songs sends nothing on Cancel", async () => {
  const six = [A, B, C, D, A, B];
  await withNode({ status: 200, body: { queue: [], previous: six } }, async (node) => {
    queued(six);
    clearButton.click();
    doc.frame();
    doc.querySelector("#confirm")!.querySelectorAll("button").find((b) => b.textContent === "Cancel")!.click();
    await settle();
    doc.frame();
    assertEquals([edits(node).length, doc.querySelector("#confirm")], [0, null]);
  });
});
