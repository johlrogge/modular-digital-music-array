/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// The filters sheet as a modal of the overlay layer (#262 S5.3b): filtersSheet.ts, opened from the
// narrowing bar's Filters button (narrow.js narrowedView) on an in-memory page (fakeBrowser.ts) behind a
// faked node, the bar's lookup a stub the test answers. Everything through the page's own wiring:
// clicks, typing, Esc, events. Every filter kind, the workbench's from the cursor, Show results kept per
// view key and asked again, Reset, Esc, the scrim and Close leaving the filters as they were, the focus
// back on the Filters button, a confirm and a menu over the sheet, and a filters event while it is open.
// The pure parts (update, init) as data.
import { Browser, type El, install } from "./fakeBrowser.ts";
import { assertEquals, fakeNode, settle } from "./fakeNode.ts";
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
sessionStorage.clear();

const KEYS = [
  { musical: "A minor", camelot: "8A", open_key: "1m", note: "A", mode: "min" },
  { musical: "E minor", camelot: "9A", open_key: "2m", note: "E", mode: "min" },
  { musical: "C major", camelot: "8B", open_key: "1d", note: "C", mode: "maj" },
];
const reachOf = (query: string) => "GET /api/keys?v=wheel&reach=" + encodeURIComponent(query);
const reachAnswer = (included: string[]) => ({ status: 200, body: KEYS.map((k) => ({ ...k, included: included.includes(k.camelot) })) });
const node = fakeNode({
  "GET /api/keys?v=wheel": { status: 200, body: KEYS },
  [reachOf("Am+-1")]: reachAnswer(["8A", "9A", "8B"]),
  [reachOf("8A+-1")]: reachAnswer(["8A", "9A"]),
});
const core = await import("../static/js/core.js");
const narrow = await import("../static/js/narrow.js");
const sheetModule = await import("../static/js/filtersSheet.ts");
const { emptyFilters } = await import("../static/js/logic.js");
core.init();
narrow.init();
await settle();

const store = core.store as unknown as {
  nb: Record<string, string>;
  f: Record<string, Record<string, unknown>>;
  macros: string[];
};

interface Asked {
  f: Record<string, unknown>;
  answer: (data: unknown) => void;
}

/** A narrowed view of `key` in the page: its asks wait until the test answers them. */
function mounted(key = "t", o: Record<string, unknown> = {}) {
  const asks: Asked[] = [];
  const view = narrow.narrowedView({
    key,
    placeholder: "Filter these",
    fetch: (_text: string, f: Record<string, unknown>) => new Promise((answer) => asks.push({ f, answer })),
    render: () => {},
    ...o,
  });
  viewRoot.append(view.el);
  views.push(view);
  view.refresh({ bar: true });
  return { view, asks };
}
const views: { dispose: () => void }[] = [];

/** What the page has to do settled, and its frames drawn. */
async function drawn(): Promise<void> {
  for (let i = 0; i < 3; i++) {
    await settle();
    doc.animate();
  }
}

const badgeOf = (root: El = viewRoot) => root.querySelector(".filters-btn")!;
const sheet = () => doc.querySelector("#overlays #fsheet");
const inSheet = (selector: string) => sheet()!.querySelectorAll(selector);
const button = (text: string, within = "button") => inSheet(within).find((b) => b.textContent === text)!;
const pressed = (within: string) => inSheet(within + " button").filter((b) => b.getAttribute("aria-pressed") === "true").map((b) => b.textContent);
const field = (name: string) => sheet()!.querySelector("#f-" + name) as El & { value: string };
const focused = () => doc.activeElement as El | null;

/** The user presses the bar's Filters button (a click focuses it first) and the sheet is drawn. */
async function openFrom(root: El = viewRoot): Promise<El> {
  const badge = badgeOf(root);
  badge.focus();
  badge.click();
  await drawn();
  return badge;
}

/** Each test starts on an empty page: the keys "t", "other" and the workbench's with no text and no filters. */
function test(name: string, fn: () => void | Promise<void>): void {
  Deno.test(name, async () => {
    for (const v of views.splice(0)) v.dispose();
    doc.press("Escape");
    doc.press("Escape");
    viewRoot.replaceChildren();
    for (const key of ["t", "other", narrow.WORKBENCH_LIB_KEY]) {
      store.nb[key] = "";
      store.f[key] = {};
    }
    store.macros = [];
    doc.activeElement = null;
    await drawn();
    await fn();
  });
}

/* ------------------------------------------------------------ opening and closing */

test("the Filters button opens the sheet over the page, a modal with its draft of the view's filters, the Around field focused", async () => {
  store.f.t = { mark: "liked", emin: "3", added: "30" };
  mounted();
  await drawn();
  assertEquals(sheet(), null);
  await openFrom();
  const layer = sheet()!.parentElement!;
  assertEquals(
    [
      layer.hasAttribute("data-layer-sheet"),
      layer.querySelectorAll(".sheet-scrim").length,
      sheet()!.getAttribute("role"),
      sheet()!.getAttribute("aria-modal"),
      sheet()!.querySelector("#f-h")!.textContent,
      focused() === field("bc"),
      field("emin").value,
      pressed("#f-mark"),
      pressed("#f-added"),
      pressed("#f-unanalysed"),
      pressed("#f-bu"),
      pressed("#f-steps"),
    ],
    [true, 1, "dialog", "true", "Filters", true, "3", ["Liked"], ["Last 30 days"], ["Any"], ["BPM"], ["Off"]],
  );
  // Fixed and From cursor belong to the workbench library only.
  assertEquals([inSheet("#f-bmode").length, inSheet("#f-kmode").length, inSheet("#f-side-group").length], [0, 0, 0]);
});

test("Esc closes the sheet without applying, and the focus goes back to the Filters button", async () => {
  const { asks } = mounted();
  await drawn();
  const badge = await openFrom();
  button("Liked").click();
  doc.press("Escape");
  await drawn();
  assertEquals([sheet(), store.f.t, asks.length, focused() === badge], [null, {}, 1, true]);
});

test("a click on the scrim, or Close, closes the sheet without applying, and the focus goes back to the Filters button", async () => {
  const { asks } = mounted();
  await drawn();
  for (const close of [() => doc.querySelector("#overlays .sheet-scrim")!.click(), () => sheet()!.querySelector("[data-close-filters]")!.click()]) {
    const badge = await openFrom();
    button("Liked").click();
    await drawn();
    close();
    await drawn();
    assertEquals([sheet(), store.f.t, asks.length, focused() === badge], [null, {}, 1, true]);
  }
});

test("Tab stays inside the sheet", async () => {
  mounted();
  await drawn();
  await openFrom();
  const last = sheet()!.querySelector("#f-apply")!;
  last.focus();
  doc.press("Tab");
  assertEquals(sheet()!.contains(focused()), true);
});

/* ------------------------------------------------------------ every filter kind */

test("every filter kind is edited in the draft, and Show results keeps it for the view's key, persisted, and asks the bar again", async () => {
  store.macros = ["fire"];
  const { asks } = mounted();
  await drawn();
  await openFrom();
  field("bc").type("12a2");
  await drawn();
  assertEquals(field("bc").value, "122"); // only a number is kept
  field("bt").type("3");
  button("%", "#f-bu button").click();
  field("emin").type("4");
  field("emax").type("15"); // the energy scale ends at 10
  button("A minor", "#f-keys button").click();
  button("2", "#f-steps button").click();
  await drawn();
  assertEquals(button("Any path", "#f-shape button").hasAttribute("disabled"), false); // from 2 steps a shape means something
  button("Any path", "#f-shape button").click();
  button("+ Power jump").click();
  button("Last 7 days").click();
  button("Fire").click();
  button("Unanalysed (no beat grid)").click();
  await drawn();
  assertEquals(
    [field("emax").value, pressed("#f-bu"), pressed("#f-keys"), pressed("#f-steps"), pressed("#f-shape"), button("+ Power jump").getAttribute("aria-pressed"), pressed("#f-added"), pressed("#f-mark"), pressed("#f-unanalysed")],
    ["10", ["%"], ["A minor"], ["2"], ["Any path"], "true", ["Last 7 days"], ["Fire"], ["Unanalysed (no beat grid)"]],
  );
  assertEquals(store.f.t, {}); // nothing applied yet
  button("Show results").click();
  await drawn();
  const applied = { ...emptyFilters(), bc: "122", bt: "3", bu: "%", emin: "4", emax: "10", key: "A min", steps: 2, stepsChosen: true, shape: "any", jump: true, added: "7", mark: "fire", unanalysed: true };
  assertEquals(
    [sheet(), store.f.t, JSON.parse(sessionStorage.getItem("mdma-f.v3")!).t, asks.length, asks[1]!.f, badgeOf().querySelector(".badge")!.textContent],
    [null, applied, applied, 2, applied, "6"],
  );
  // The sheet opens again on what was applied.
  await openFrom();
  assertEquals([field("bc").value, pressed("#f-keys"), pressed("#f-mark")], ["122", ["A minor"], ["Fire"]]);
});

test("a preset sets the tempo and takes it off again; Show results for one key leaves another's filters alone", async () => {
  store.f.other = { mark: "liked" };
  mounted();
  mounted("other");
  await drawn();
  await openFrom();
  const house = () => inSheet("#f-bpm-presets button").find((b) => b.textContent!.startsWith("House"))!;
  house().click();
  await drawn();
  assertEquals([field("bc").value, field("bt").value, house().getAttribute("aria-pressed")], ["122", "4", "true"]);
  house().click();
  await drawn();
  assertEquals([field("bc").value, field("bt").value, house().getAttribute("aria-pressed")], ["", "5", "false"]);
  house().click();
  button("Show results").click();
  await drawn();
  assertEquals([store.f.t.bc, store.f.t.bt, store.f.other], ["122", "4", { mark: "liked" }]);
});

test("a saved tempo range says so until Replace, which takes it off and focuses Around", async () => {
  store.f.t = { braw: "118..", bc: "" };
  mounted();
  await drawn();
  await openFrom();
  assertEquals(sheet()!.querySelector("#f-braw")!.textContent, "Saved range 118.. BPM is still applied. Replace");
  button("Replace").focus();
  button("Replace").click();
  await drawn();
  assertEquals([inSheet("#f-braw").length, focused() === field("bc")], [0, true]);
  button("Show results").click();
  await drawn();
  assertEquals(store.f.t.braw, "");
});

test("a key with a reach marks the keys the server says it includes", async () => {
  mounted();
  await drawn();
  const before = node.sent.length;
  const reachAsks = () => node.sent.slice(before).filter((s) => s.path.includes("reach")).map((s) => s.path);
  await openFrom();
  button("A minor", "#f-keys button").click();
  await drawn();
  assertEquals(reachAsks(), []); // the key alone asks nothing
  button("1", "#f-steps button").click();
  await drawn();
  const included = () => inSheet("#f-keys button").filter((b) => b.getAttribute("data-included") === "true").map((b) => b.textContent);
  assertEquals([reachAsks(), included()], [[reachOf("Am+-1").slice(4)], ["A minor", "E minor", "C major"]]);
  // Known once asked: opened again, the sheet asks nothing more.
  doc.press("Escape");
  store.f.t = { key: "A min", steps: 1 };
  await drawn();
  await openFrom();
  assertEquals([reachAsks(), included()], [[reachOf("Am+-1").slice(4)], ["A minor", "E minor", "C major"]]);
});

test("Reset empties the draft only: Esc after it keeps the filters, Show results after it clears them", async () => {
  store.f.t = { mark: "liked", emin: "2" };
  mounted();
  await drawn();
  await openFrom();
  button("Reset").click();
  await drawn();
  assertEquals([pressed("#f-mark"), field("emin").value], [["Any"], ""]);
  doc.press("Escape");
  await drawn();
  assertEquals(store.f.t, { mark: "liked", emin: "2" });
  await openFrom();
  button("Reset").click();
  button("Show results").click();
  await drawn();
  assertEquals([store.f.t, badgeOf().querySelector(".badge")], [emptyFilters(), null]);
});

Deno.test("view: with the keys unavailable the wheel says so", () => {
  const failed = sheetModule.init({ key: "t", relative: false, draft: emptyFilters(), keys: [], keysFailed: true, marks: [""], resolved: null, sides: { before: null, after: null }, opened: 1 });
  const views = sheetModule.view(failed.state, (msg) => ({ type: "sheetTold", id: 0, msg }));
  const text = JSON.stringify(views);
  assertEquals(text.includes("Keys unavailable"), true);
});

/* ------------------------------------------------------------ overlays over the sheet */

test("a confirm over the sheet: Esc answers the confirm only, the next Esc closes the sheet", async () => {
  mounted();
  await drawn();
  const badge = await openFrom();
  const said: string[] = [];
  core.confirmDlg("Sure", "Really?", "OK", () => said.push("yes"), { onCancel: () => said.push("no") });
  await drawn();
  assertEquals([doc.querySelectorAll("#overlays #confirm").length, sheet() !== null], [1, true]);
  doc.press("Escape");
  await drawn();
  assertEquals([said, doc.querySelectorAll("#overlays #confirm").length, sheet() !== null], [["no"], 0, true]);
  doc.press("Escape");
  await drawn();
  assertEquals([sheet(), focused() === badge], [null, true]);
});

test("a menu over the sheet: Esc closes the menu only, the next Esc closes the sheet", async () => {
  mounted();
  await drawn();
  await openFrom();
  core.openMenu(sheet()!.querySelector("#f-apply"), [["play", "Something", () => {}]]);
  await drawn();
  assertEquals([doc.querySelectorAll("#overlays #menu").length, sheet() !== null], [1, true]);
  doc.press("Escape");
  await drawn();
  assertEquals([doc.querySelectorAll("#overlays #menu").length, sheet() !== null], [0, true]);
  doc.press("Escape");
  await drawn();
  assertEquals(sheet(), null);
});

/* ------------------------------------------------------------ the page's filters while it is open */

test("a filters event for the sheet's view while it is open keeps the draft: Show results applies what the sheet shows", async () => {
  mounted();
  await drawn();
  await openFrom();
  button("Last 30 days").click();
  await drawn();
  store.f.t = { mark: "fire" };
  core.emit("filters", "t");
  await drawn();
  assertEquals([pressed("#f-added"), pressed("#f-mark")], [["Last 30 days"], ["Any"]]);
  button("Show results").click();
  await drawn();
  assertEquals([store.f.t.added, store.f.t.mark], ["30", ""]);
});

/* ------------------------------------------------------------ the workbench's filters from the cursor */

test("in the workbench library the key takes its centre from the cursor: the wheel only shows, the neighbours' resolved keys marked", async () => {
  const sides = { before: "sha256:a", after: "sha256:b" };
  const { asks } = mounted(narrow.WORKBENCH_LIB_KEY, { relative: { sides: () => sides } });
  await drawn();
  asks[0]!.answer(null);
  await openFrom();
  assertEquals([pressed("#f-bmode"), pressed("#f-kmode"), inSheet("#f-side-group").length], [["Fixed"], ["Fixed"], 0]);
  button("From cursor", "#f-kmode button").click();
  await drawn();
  const keys = () => inSheet("#f-keys button");
  assertEquals(
    [pressed("#f-kmode"), pressed("#f-steps"), pressed("#f-side"), keys().every((b) => b.hasAttribute("disabled"))],
    [["From cursor"], ["1"], ["Both"], true], // one step is the default reach from the cursor
  );
  button("Track before", "#f-side button").click();
  button("Show results").click();
  await drawn();
  const f = store.f[narrow.WORKBENCH_LIB_KEY];
  assertEquals([f.kmode, f.steps, f.stepsBumped, f.side, asks.length], ["cursor", 1, true, "before", 2]);
  // The view's answer says what the neighbours resolved to; the sheet opened after it marks those centres
  // and the keys their reach includes.
  const resolved: ApiResolved = { bpm: null, key: "8A+-1", dropped: [] };
  asks[1]!.answer({ tracks: new Set(), resolved });
  await drawn();
  await openFrom();
  const marked = (attr: string) => keys().filter((b) => b.getAttribute(attr) === "true").map((b) => b.textContent);
  assertEquals([marked("data-centre"), marked("data-included")], [["A minor"], ["A minor", "E minor"]]);
  // Live: the cursor moves and the next answer resolves to another key while the sheet is open.
  narrowAgain(asks, { bpm: null, key: "9A+-1", dropped: [] });
  await drawn();
  assertEquals(marked("data-centre"), ["E minor"]);
  // Fixed takes back the step the cursor added.
  button("Fixed", "#f-kmode button").click();
  await drawn();
  assertEquals([pressed("#f-kmode"), pressed("#f-steps"), keys().some((b) => b.hasAttribute("disabled"))], [["Fixed"], ["Off"], false]);
});

/** The view asks again (its cursor moved) and the node answers with `resolved`. */
function narrowAgain(asks: Asked[], resolved: ApiResolved): void {
  (views.at(-1) as unknown as { refresh: () => void }).refresh();
  asks.at(-1)!.answer({ tracks: new Set(), resolved });
}

test("the tempo from the cursor has no centre to type, and a sheet for another view isn't told the workbench's answers", async () => {
  const { asks } = mounted(narrow.WORKBENCH_LIB_KEY, { relative: { sides: () => ({ before: "sha256:a", after: null }) } });
  await drawn();
  await openFrom();
  button("From cursor", "#f-bmode button").click();
  await drawn();
  assertEquals([inSheet("#f-bc").length, inSheet("#f-bpm-presets").length, inSheet("#f-bt").length, inSheet("#f-side-group").length], [0, 0, 1, 1]);
  doc.press("Escape");
  await drawn();
  const other = doc.el("div");
  viewRoot.append(other);
  const t = narrow.narrowedView({ key: "t", placeholder: "x", fetch: () => new Promise(() => {}), render: () => {} });
  other.append(t.el);
  views.push(t);
  t.refresh({ bar: true });
  await drawn();
  await openFrom(other);
  asks[0]!.answer({ tracks: new Set(), resolved: { bpm: null, key: "8A+-1", dropped: [] } });
  await drawn();
  assertEquals(inSheet("#f-keys button").filter((b) => b.getAttribute("data-centre") === "true").length, 0);
});

test("what the workbench's answer resolved is kept for its view: another view's later answer, resolving nothing, leaves the workbench sheet's centres as they were", async () => {
  store.f[narrow.WORKBENCH_LIB_KEY] = { kmode: "cursor", steps: 1 };
  const wb = mounted(narrow.WORKBENCH_LIB_KEY, { relative: { sides: () => ({ before: "sha256:a", after: null }) } });
  const other = mounted("t");
  await drawn();
  wb.asks[0]!.answer({ tracks: new Set(), resolved: { bpm: null, key: "8A+-1", dropped: [] } });
  await drawn();
  other.asks[0]!.answer(null); // the other view's answer: no `resolved`
  await drawn();
  await openFrom(wb.view.el as unknown as El);
  const centres = inSheet("#f-keys button").filter((b) => b.getAttribute("data-centre") === "true").map((b) => b.textContent);
  assertEquals(centres, ["A minor"]);
});

/* ------------------------------------------------------------ as data */

const OPENING = { key: "t", relative: false, draft: emptyFilters(), keys: [], keysFailed: false, marks: [""], resolved: null, sides: { before: null, after: null }, opened: 7 };

Deno.test("update: Show results closes with the draft for its key; Close and Esc's close close with nothing", () => {
  const s = sheetModule.init({ ...OPENING, draft: { ...emptyFilters(), mark: "liked" } }).state;
  assertEquals(sheetModule.update(s, { type: "apply" }), { state: null, effects: [{ type: "apply", key: "t", f: { ...emptyFilters(), mark: "liked" } }] });
  assertEquals(sheetModule.update(s, { type: "close" }), { state: null, effects: [] });
});

Deno.test("update: a number field keeps digits (and a tempo's point), a range within its cap; a typed centre replaces a saved range", () => {
  let s = sheetModule.init({ ...OPENING, draft: { ...emptyFilters(), braw: "118.." } }).state;
  s = sheetModule.update(s, { type: "field", field: "bc", value: "12x2.5" }).state!;
  assertEquals([s.draft.bc, s.draft.braw], ["122.5", ""]);
  s = sheetModule.update(s, { type: "field", field: "emax", value: "42" }).state!;
  s = sheetModule.update(s, { type: "field", field: "emin", value: "0" }).state!;
  assertEquals([s.draft.emax, s.draft.emin], ["10", ""]);
});

Deno.test("update: a key with a reach asks for what it includes, once known asks nothing; Replace gives Around a new focus token", () => {
  let step = sheetModule.update(sheetModule.init(OPENING).state, { type: "key", value: "A min" });
  assertEquals(step.effects, []);
  step = sheetModule.update(step.state!, { type: "jump" });
  assertEquals(step.effects, [{ type: "reach", query: "Am,+7" }]);
  step = sheetModule.update(step.state!, { type: "reach", query: "Am,+7", included: ["8A"] });
  assertEquals(step.effects, []);
  const s = sheetModule.init(OPENING).state;
  assertEquals([s.focus, sheetModule.update(s, { type: "replace" }).state!.focus], ["t:7:0", "t:7:1"]);
});
