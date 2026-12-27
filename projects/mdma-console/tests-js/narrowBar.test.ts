/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The narrowing bar as an utsikt root (#262 S5.3a): narrow.js's narrowedView, the controller of every
// narrowed view, on an in-memory page (fakeBrowser.ts), its lookup a stub the test answers when it likes,
// its timers a clock the test moves. The design's refresh paths, through the page's own wiring (events,
// typing, clicks, keys): filters and sort for this key and for others, typing and its pause, the focus in
// the field and on a chip across a bar drawn anew, a removed chip's focus to its neighbour, a stale answer
// dropped, the workbench's cursor-relative chips, the failure toast, and the bar's stop. The pure parts
// (update, chipsOf, clearChip) as data. The persistence and its v2 to v3 migration, read at init.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals, clock, fakeNode, settle } from "./fakeNode.ts";
import type { ApiResolved } from "../types/api.d.ts";

const doc = new Browser();
install(doc);
const viewRoot = doc.el("section", { id: "view" });
doc.body.append(
  viewRoot,
  doc.el("div", { id: "overlays" }),
  doc.el("div", { id: "toast" }, doc.el("span", { id: "toast-msg" }), doc.el("button", { id: "toast-act" })),
);
(globalThis as Record<string, unknown>).location = { hash: "#/settings" };

// Kept by an older console, before init reads them: v2 filters (a tempo range) and the old global ones.
sessionStorage.clear();
sessionStorage.setItem("mdma-f.v2", JSON.stringify({ old: { bmin: "118", bmax: "126" }, kept: { mark: "liked" } }));
sessionStorage.setItem("mdma-f.v3", JSON.stringify({ kept: { mark: "fire" } }));

const KEYS = [{ musical: "A minor", camelot: "8A", open_key: "1m", note: "A", mode: "min" }];
const node = fakeNode({ "GET /api/keys?v=wheel": { status: 200, body: KEYS } });
const core = await import("../static/js/core.js");
const narrow = await import("../static/js/narrow.js");
const bar = await import("../static/js/narrowBar.ts");
const { relativeChips } = await import("../static/js/relativeLogic.js");
const { FROM_CURSOR } = await import("../static/js/logic.js");
core.init();
narrow.init();
await settle();
const migrated = { f: JSON.parse(JSON.stringify(core.store.f)), v2: sessionStorage.getItem("mdma-f.v2") };

const store = core.store as unknown as {
  nb: Record<string, string>;
  f: Record<string, unknown>;
  sort: { by: string; dir: string };
};

type Render = { state: { kind: string; data?: unknown; resolved?: unknown; error?: unknown }; ctx: { keep: boolean; text: string; narrowed: boolean; nFilters: number } };
interface Asked {
  text: string;
  f: Record<string, unknown>;
  answer: (data: unknown) => void;
  fail: (error: unknown) => void;
}

/** A narrowed view of the key "t" in the page: its asks wait until the test answers them. */
function mounted(o: Record<string, unknown> = {}) {
  const asks: Asked[] = [];
  const rendered: Render[] = [];
  const time = clock();
  const view = narrow.narrowedView({
    key: "t",
    placeholder: "Filter these",
    fetch: (text: string, f: Record<string, unknown>) =>
      new Promise((answer, fail) => asks.push({ text, f, answer, fail })),
    render: (state: Render["state"], ctx: Render["ctx"]) => void rendered.push({ state, ctx }),
    env: time.env,
    ...o,
  });
  viewRoot.append(view.el);
  views.push(view);
  return { view, asks, rendered, time };
}
const views: { dispose: () => void }[] = [];

/** What the page has to do settled, and its frames drawn. */
async function drawn(): Promise<void> {
  await settle();
  doc.animate();
  await settle();
  doc.animate();
}

const field = () => viewRoot.querySelector('#view input[type="search"]')!;
const chips = () => viewRoot.querySelectorAll(".nb .chips .chip");
const chipTexts = () => chips().map((c) => c.querySelector("span")!.textContent);
const chip = (text: string) => chips().find((c) => c.querySelector("span")!.textContent === text)!;
const filtersButton = () => viewRoot.querySelector(".filters-btn")!;
const badge = () => filtersButton().querySelector(".badge")?.textContent ?? null;
const sortLabel = () => viewRoot.querySelector(".sort-btn .lbl")?.textContent ?? null;

/** How many times anything under `#view` changes while `fn` runs. */
async function changesDuring(fn: () => void | Promise<void>): Promise<number> {
  let n = 0;
  const watch = { target: viewRoot, changed: () => void n++ };
  doc.recorders.add(watch);
  try {
    await fn();
  } finally {
    doc.recorders.delete(watch);
  }
  return n;
}

/** Each test starts on an empty page: the key "t" with no text and no filters, sorted by when added. */
function test(name: string, fn: () => void | Promise<void>): void {
  Deno.test(name, async () => {
    for (const v of views.splice(0)) v.dispose();
    core.closeMenu();
    viewRoot.replaceChildren();
    doc.recorders.clear();
    for (const key of ["t", "other"]) {
      store.nb[key] = "";
      store.f[key] = {};
    }
    store.sort = { by: "added", dir: "desc" };
    doc.activeElement = null;
    await drawn();
    await fn();
  });
}

/* ------------------------------------------------------------ persistence */

Deno.test("init moves the v2 filters to v3 once, their tempo range a centre and tolerance, the v3 ones winning, and forgets v2", () => {
  assertEquals(
    [migrated.f.old, migrated.f.kept, migrated.v2, JSON.parse(sessionStorage.getItem("mdma-f.v3")!).old],
    [{ bc: "122", bt: "4", bu: "bpm" }, { mark: "fire" }, null, { bc: "122", bt: "4", bu: "bpm" }],
  );
});

/* ------------------------------------------------------------ the page's paths */

test("a first draw reads what the bar is told once: the library's placeholder groups the whole catalogue", async () => {
  let placeholders = 0;
  let hints = 0;
  const { view } = mounted({
    placeholder: () => (placeholders++, "Filter 3 albums"),
    hint: () => (hints++, "Showing albums"),
  });
  view.refresh({ bar: true });
  await drawn();
  assertEquals([placeholders, hints, field().getAttribute("placeholder"), viewRoot.querySelector(".nb .hint")!.textContent], [1, 1, "Filter 3 albums", "Showing albums"]);
});

test("the bar is drawn on its first ask, also one that is not told to draw the bar anew", async () => {
  const { view } = mounted();
  view.refresh();
  await drawn();
  assertEquals(field().getAttribute("placeholder"), "Filter these");
});

test("the bar draws the field, Filters with no badge, no chips and no Sort for a view in its own order", async () => {
  const { view } = mounted();
  view.refresh({ bar: true });
  await drawn();
  assertEquals(
    [field().getAttribute("placeholder"), field().getAttribute("aria-label"), filtersButton().getAttribute("aria-label"), badge(), chipTexts(), sortLabel()],
    ["Filter these", "Filter these", "Filters", null, [], null],
  );
});

test("a filters event for the bar's key asks again and draws the badge and chips anew; one for another key asks nothing and draws nothing", async () => {
  const { view, asks, rendered } = mounted();
  view.refresh({ bar: true });
  asks[0]!.answer(null);
  await drawn();
  store.f.t = { mark: "liked", unanalysed: true };
  core.emit("filters", "t");
  await drawn();
  assertEquals([asks.length, asks[1]!.f.mark, badge(), filtersButton().getAttribute("aria-label"), chipTexts()], [2, "liked", "2", "Filters, 2 on", ["Liked", "Unanalysed"]]);
  asks[1]!.answer(new Set(["sha256:a"]));
  await drawn();
  assertEquals(rendered.map((r) => [r.state.kind, r.ctx.narrowed, r.ctx.nFilters]), [["all", false, 0], ["matched", true, 2]]);
  store.f.other = { mark: "fire" };
  const changes = await changesDuring(async () => {
    core.emit("filters", "other");
    await drawn();
  });
  assertEquals([changes, asks.length, rendered.length], [0, 2, 2]);
});

test("a sort event asks a sorted view again and relabels its Sort; a view in its own order shows no Sort and doesn't hear it", async () => {
  const sorted = mounted({ sort: true });
  const own = mounted({ key: "other" });
  sorted.view.refresh({ bar: true });
  own.view.refresh({ bar: true });
  await drawn();
  assertEquals([viewRoot.querySelectorAll(".sort-btn").length, sortLabel()], [1, "Recently added"]);
  narrow.setSort("title", "asc");
  await drawn();
  assertEquals([sorted.asks.length, own.asks.length, sortLabel()], [2, 1, "Title A–Z"]);
});

test("Sort opens the sorts at its button, the one in use checked, and a choice sorts and asks again", async () => {
  const { view, asks } = mounted({ sort: true });
  view.refresh({ bar: true });
  await drawn();
  viewRoot.querySelector(".sort-btn")!.click();
  await drawn();
  const items = () => doc.querySelectorAll('#overlays [role="menuitem"]');
  assertEquals(
    [items().map((b) => b.textContent), items().map((b) => b.querySelector("use")!.getAttribute("href"))[0]],
    [narrow.SORTS.map((s) => s[1]), "#i-check"],
  );
  items().find((b) => b.textContent === "Artist A–Z")!.click();
  await drawn();
  assertEquals([store.sort, asks.length, sortLabel()], [{ by: "artist", dir: "asc" }, 2, "Artist A–Z"]);
});

test("typing keeps the words at once, and asks once the typing pauses, with the last words", async () => {
  const { view, asks, time } = mounted();
  view.refresh({ bar: true });
  await drawn();
  field().type("a");
  field().type("ab");
  assertEquals([store.nb.t, JSON.parse(sessionStorage.getItem("mdma-nb")!).t, asks.length], ["ab", "ab", 1]);
  await time.pass(119);
  assertEquals(asks.length, 1);
  await time.pass(1);
  assertEquals([asks.length, asks[1]!.text], [2, "ab"]);
});

test("the field keeps the focus, its words and its node across a bar drawn anew, and nothing writes its value", async () => {
  const { view, asks } = mounted();
  view.refresh({ bar: true });
  await drawn();
  const input = field();
  input.type("abc");
  await drawn();
  const writes = input.valueWrites;
  store.f.t = { unanalysed: true };
  core.emit("filters", "t");
  await drawn();
  assertEquals(
    [field() === input, doc.activeElement === input, input.value, input.valueWrites - writes, chipTexts(), asks.at(-1)!.text],
    [true, true, "abc", 0, ["Unanalysed"], "abc"],
  );
});

test("a chip keeps the focus and its node across a bar drawn anew for another filter", async () => {
  const { view } = mounted();
  store.f.t = { mark: "liked", unanalysed: true };
  view.refresh({ bar: true });
  await drawn();
  const unanalysed = chip("Unanalysed");
  unanalysed.focus();
  store.f.t = { mark: "fire", unanalysed: true };
  core.emit("filters", "t");
  await drawn();
  assertEquals([chipTexts(), chip("Unanalysed") === unanalysed, doc.activeElement === unanalysed], [["Fire", "Unanalysed"], true, true]);
});

test("removing a chip clears its filter only, and hands the focus to the chip after it, the one before when it was last, then the field", async () => {
  const { view, asks } = mounted();
  store.f.t = { added: "7", mark: "liked", unanalysed: true };
  view.refresh({ bar: true });
  await drawn();
  const press = async (text: string) => {
    chip(text).focus();
    chip(text).click();
    await drawn();
  };
  await press("Liked");
  const f = narrow.filtersOf("t");
  assertEquals(
    [[f.added, f.mark, f.unanalysed], chipTexts(), doc.activeElement === chip("Unanalysed"), asks.length, JSON.parse(sessionStorage.getItem("mdma-f.v3")!).t.mark],
    [["7", "", true], ["Last 7 days", "Unanalysed"], true, 2, ""],
  );
  await press("Unanalysed");
  assertEquals([chipTexts(), doc.activeElement === chip("Last 7 days")], [["Last 7 days"], true]);
  await press("Last 7 days");
  assertEquals([chipTexts(), badge(), doc.activeElement === field()], [[], null, true]);
});

test("a slower earlier answer is dropped: only the newest is drawn, and both refreshes resolve once it is", async () => {
  const { view, asks, rendered } = mounted();
  const done: string[] = [];
  view.refresh({ bar: true }).then(() => done.push("first"));
  store.nb.t = "newer";
  view.refresh().then(() => done.push("second"));
  asks[1]!.answer(new Set(["sha256:b"]));
  await drawn();
  asks[0]!.answer(new Set(["sha256:a"]));
  await drawn();
  assertEquals(
    [rendered.map((r) => [r.ctx.text, [...(r.state.data as Set<string>)]]), done.sort()],
    [[["newer", ["sha256:b"]]], ["first", "second"]],
  );
});

test("the workbench's filters from the cursor: their chips say what was asked for, then what the server resolved, or that it dropped one and why", async () => {
  const sides = { before: "sha256:a", after: null };
  const { view, asks, rendered } = mounted({ relative: { sides: () => sides } });
  store.f.t = { bmode: FROM_CURSOR, bt: "5", kmode: FROM_CURSOR, steps: 1 };
  view.refresh({ bar: true });
  await drawn();
  const f = narrow.filtersOf("t");
  const dropped = (c: El) => c.getAttribute("data-dropped");
  assertEquals([chipTexts(), chips().map(dropped)], [relativeChips(f, null, sides).map((c) => c.text), ["false", "false"]]);
  const resolved: ApiResolved = { bpm: "126.505+-5", key: null, dropped: [{ dimension: "key", reason: "no_key", track: "sha256:a" } as ApiResolved["dropped"][number]] };
  asks[0]!.answer({ tracks: new Set(["sha256:b"]), resolved });
  await drawn();
  const expected = relativeChips(f, resolved, sides);
  assertEquals(
    [chipTexts(), chips().map(dropped), rendered[0]!.state.kind, expected.map((c) => c.dropped)],
    [expected.map((c) => c.text), ["false", "true"], "matched", [false, true]],
  );
  // An answer that says `everything` narrows nothing, and still carries what the chips show.
  view.refresh({ keep: true });
  asks[1]!.answer({ everything: true, resolved: { bpm: "127+-5", key: null, dropped: [] } });
  await drawn();
  assertEquals([rendered[1]!.state.kind, chipTexts()[0]], ["all", relativeChips(f, { bpm: "127+-5", key: null, dropped: [] }, sides)[0]!.text]);
  // Removing a chip from the cursor removes the filter, and the value kept behind it.
  chip(chipTexts()[1]!).click();
  await drawn();
  assertEquals([narrow.filtersOf("t").kmode, narrow.filtersOf("t").steps, chipTexts().length], ["fixed", 0, 1]);
});

test("a fixed key's chip names the key as the notation shows it, with its reach", async () => {
  const { view } = mounted();
  store.f.t = { key: "A min", steps: 1 };
  view.refresh({ bar: true });
  await drawn();
  assertEquals(chipTexts(), [core.keyText(KEYS[0]) + " ±1"]);
});

test("a failed search is drawn as failed and toasted once for its query; another query's failure is toasted again", async () => {
  const { view, asks, rendered } = mounted();
  const said = () => doc.querySelector("#toast-msg")!.textContent;
  store.nb.t = "broken";
  view.refresh({ bar: true });
  asks[0]!.fail(new TypeError("offline"));
  await drawn();
  const first = said();
  doc.querySelector("#toast-msg")!.textContent = "";
  view.refresh();
  asks[1]!.fail(new TypeError("offline"));
  await drawn();
  const again = said();
  store.nb.t = "other words";
  view.refresh();
  asks[2]!.fail(new TypeError("offline"));
  await drawn();
  assertEquals([first !== "", again, said() !== "", rendered.map((r) => r.state.kind)], [true, "", true, ["failed", "failed", "failed"]]);
});

test("a query that fails, then answers, then fails again is toasted both times", async () => {
  const { view, asks } = mounted();
  const said = () => doc.querySelector("#toast-msg")!.textContent;
  store.nb.t = "flaky";
  const toasts: string[] = [];
  for (const fails of [true, false, true]) {
    doc.querySelector("#toast-msg")!.textContent = "";
    view.refresh({ bar: true });
    const ask = asks.at(-1)!;
    if (fails) ask.fail(new TypeError("offline"));
    else ask.answer(new Set(["sha256:a"]));
    await drawn();
    toasts.push(said());
  }
  assertEquals(toasts.map((t) => t !== ""), [true, false, true]);
});

test("a render that throws is reported, not left unhandled, and the refresh waits for the next draw that succeeds", async () => {
  let throws = true;
  const errors: unknown[] = [];
  const realError = console.error;
  console.error = (e: unknown) => void errors.push(e);
  try {
    const { view, asks, rendered } = mounted({
      render: (state: Render["state"], ctx: Render["ctx"]) => {
        if (throws) throw new Error("render broke");
        rendered.push({ state, ctx });
      },
    });
    let first = false;
    view.refresh({ bar: true }).then(() => (first = true));
    asks[0]!.answer(null);
    await drawn();
    const reported = [errors.map(String), doc.querySelector("#toast-msg")!.textContent, first];
    throws = false;
    let second = false;
    view.refresh().then(() => (second = true));
    asks[1]!.answer(null);
    await drawn();
    assertEquals(
      [reported, [first, second, rendered.length]],
      [[["Error: render broke"], "Something went wrong; the page may be out of date.", false], [true, true, 1]],
    );
  } finally {
    console.error = realError;
  }
});

test("focus() asked before the bar is drawn puts the focus in the field after its first draw", async () => {
  const { view } = mounted();
  view.refresh({ bar: true });
  view.focus();
  assertEquals(doc.activeElement, null);
  await drawn();
  assertEquals(doc.activeElement === field(), true);
});

test("Esc in the field lets go of it, keeps its words and stops the browser clearing them; another key is left alone", async () => {
  const { view } = mounted();
  view.refresh({ bar: true });
  await drawn();
  field().type("keep");
  const j = doc.dispatch(field(), "keydown", { key: "j" });
  const esc = doc.dispatch(field(), "keydown", { key: "Escape" });
  assertEquals([j.defaultPrevented, esc.defaultPrevented, doc.activeElement === field(), field().value], [false, true, false, "keep"]);
});

test("after its stop the bar draws nothing, drops an answer still out, asks nothing on an event, and a refresh resolves", async () => {
  const { view, asks, rendered, time } = mounted();
  view.refresh({ bar: true });
  await drawn();
  field().type("late");
  view.dispose();
  asks[0]!.answer(null);
  core.emit("filters", "t");
  await time.pass(500);
  await drawn();
  let resolved = false;
  await view.refresh().then(() => (resolved = true));
  assertEquals([view.el.children.length, rendered.length, asks.length, resolved], [0, 0, 1, true]);
});

/* ------------------------------------------------------------ as data */

const TOLD = { placeholder: "p", hint: null, sort: null, keyName: "", sides: bar.NO_SIDES };
/** The bar of "t" after its first ask, told `TOLD`, with `text` in its field. */
const told = (text: string) => bar.update(bar.initial("t"), { type: "refresh", keep: false, text, f: {}, qs: "", bar: TOLD }).state;

Deno.test("update: a bar not yet asked draws nothing; its first ask tells it what to show", () => {
  const s = bar.initial("t");
  const asked = told("a");
  assertEquals([bar.view(s), asked.shown, asked.asked], [[], { ...TOLD, key: "t", text: "a", f: {}, resolved: null }, 1]);
});

Deno.test("update: an answer to an older ask changes nothing and draws nothing; the newest's is drawn", () => {
  let s = bar.initial("t");
  for (const [text, t] of [["a", TOLD], ["ab", null]] as const) s = bar.update(s, { type: "refresh", keep: false, text, f: {}, qs: "q=" + text, bar: t }).state;
  const ctx = { keep: false, text: "a", f: {}, narrowed: true, nFilters: 0 };
  const stale = bar.update(s, { type: "answered", n: 1, answer: { kind: "matched", data: new Set() }, ctx, qs: "q=a", sides: bar.NO_SIDES });
  const fresh = bar.update(s, { type: "answered", n: 2, answer: { kind: "matched", data: new Set() }, ctx, qs: "q=ab", sides: bar.NO_SIDES });
  assertEquals([stale.state === s, stale.effects, fresh.effects.map((e) => e.type), fresh.state.shown === s.shown], [true, [], ["answer"], true]);
});

Deno.test("update: words typed are kept and asked for once they pause; the same words again do nothing", () => {
  const s = told("a");
  const typed = bar.update(s, { type: "typed", text: "ab" });
  assertEquals([typed.state.shown?.text, typed.effects, bar.update(s, { type: "typed", text: "a" }).effects], ["ab", [{ type: "keep-text", text: "ab" }, { type: "soon" }], []]);
});

Deno.test("update: the buttons and keys give their effects: Sort's menu, the sheet, a chip's removal, Esc's blur", () => {
  const s = told("");
  const effects = (["sort-menu", "filters", "escape"] as const).map((type) => bar.update(s, { type }).effects);
  assertEquals([...effects, bar.update(s, { type: "unchip", id: "mark" }).effects], [[{ type: "sort-menu" }], [{ type: "filters" }], [{ type: "blur" }], [{ type: "clear", id: "mark" }]]);
});

Deno.test("chipsOf: the chips in the bar's order, each with its words; clearChip takes each one's filter off and leaves the rest", () => {
  const f = { bc: "122", bt: "4", bu: "bpm", emin: "3", emax: "", key: "A min", steps: 2, shape: "any", jump: true, added: "30", mark: "liked", unanalysed: true };
  const all = bar.chipsOf(f, null, bar.NO_SIDES, "8A");
  assertEquals(all.map((c) => [c.id, c.text, c.dropped]), [
    ["tempo", "122 ±4 BPM", null],
    ["range-energy", "Energy 3–…", null],
    ["key", "8A ±2 · any path · +jump", null],
    ["added", "Last 30 days", null],
    ["mark", "Liked", null],
    ["unanalysed", "Unanalysed", null],
  ]);
  const left = all.map((c) => bar.chipsOf(bar.clearChip(f, c.id), null, bar.NO_SIDES, "8A").map((d) => d.id));
  assertEquals(left, all.map((c) => all.map((d) => d.id).filter((id) => id !== c.id)));
  let threw = "";
  try {
    bar.clearChip(f, "nonsense");
  } catch (e) {
    threw = String(e);
  }
  assertEquals(threw, "Error: no filter has the chip nonsense");
});

Deno.test("answerOf: nothing narrowed is all; `everything` is all with what it resolved; anything else is matched", () => {
  const set = new Set(["sha256:a"]);
  const resolved = { bpm: null, key: null, dropped: [] };
  assertEquals(
    [bar.answerOf(null), bar.answerOf(undefined), bar.answerOf({ everything: true, resolved }), bar.answerOf(set).kind],
    [{ kind: "all" }, { kind: "all" }, { kind: "all", resolved }, "matched"],
  );
});
