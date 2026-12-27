/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Library > Manage > Find duplicates on utsikt (ADR-013, #262 S5.5): the page's loop, run against an
// in-memory DOM, a stubbed fetch and a schedule that draws when the test says so. The answers are the
// fixtures the console's Rust tests check against the library's (duplicatesLogic.test.js says which).
import answer from "./fixtures/duplicates.json" with { type: "json" };
import merge from "./fixtures/duplicates_merge.json" with { type: "json" };
import { FakeDocument, type FakeElement } from "./ui/dom.ts";
import { type Answer, assertEquals, fakeNode, settle } from "./fakeNode.ts";
import { handFrames } from "./handFrames.ts";
import { type Action, initial, managePage, type State, update } from "../static/js/manage.ts";
import type { Duplicates } from "../static/js/duplicatesLogic.js";

const ok = (body: unknown): Answer => ({ status: 200, body });

const SCAN = "GET /api/library/duplicates";
const MERGE = "POST /api/library/duplicates/merge";
const FINISH = "POST /api/library/duplicates/merge-automatic";
const H = (d: string) => "sha256:" + d.repeat(64);

/** The node with the fixture's groups, merges that go through and earlier merges that finish. */
const NODE: Record<string, Answer> = { [SCAN]: ok(answer), [MERGE]: ok(merge.merged), [FINISH]: ok(merge.applied) };

/** One confirm the page asked for. */
interface Asked {
  title: string;
  text: string;
  ok: string;
  yes: () => unknown;
  no: () => unknown;
}

function page() {
  const doc = new FakeDocument();
  const body = doc.createElement("div");
  const draws: (() => void)[] = [];
  const said: [string, boolean][] = [];
  const reported: unknown[] = [];
  const asked: Asked[] = [];
  const leave = managePage(body, {
    doc,
    frames: handFrames(doc, (draw) => draws.push(draw)),
    say: (text, warn) => said.push([text, warn]),
    report: (error) => reported.push(error),
    confirm: (title, text, ok, yes, no) => asked.push({ title, text, ok, yes, no }),
  });
  const draw = () => draws.splice(0).forEach((d) => d());
  const buttons = () => body.all("button");
  const button = (label: string): FakeElement | undefined => buttons().find((b) => b.text === label);
  const byClass = (tag: string, cls: string) => body.all(tag).filter((e) => (e.getAttribute("class") ?? "").split(" ").includes(cls));
  const rows = () => byClass("button", "dup-row");
  const row = (d: string) => rows().find((r) => r.getAttribute("data-hash") === H(d))!;
  const after = async () => {
    await settle();
    draw();
  };
  return {
    doc,
    body,
    draw,
    after,
    said,
    asked,
    leave,
    button,
    press: (label: string) => button(label)!.click(),
    held: (label: string) => button(label)!.getAttribute("disabled") !== null,
    rows,
    row,
    /** Whether each copy is kept, by its hash's digit, in the page's order. */
    kept: () => rows().map((r) => r.getAttribute("data-hash")!.slice(-1) + (r.getAttribute("aria-pressed") === "true" ? "+" : "-")),
    /** The live line of the run's progress. */
    progress: () => body.all("p").filter((p) => p.getAttribute("role") === "status" && p.getAttribute("data-progress") !== null).map((p) => p.text),
    /** The summaries shown: the last merge's, then the scan's. */
    summaries: () => byClass("p", "dup-summary").map((p) => p.text).filter(Boolean),
    lines: () => byClass("ul", "dup-lines").flatMap((u) => u.all("li").map((li) => li.text)),
    notes: () => ["p", "small", "span"].flatMap((tag) => byClass(tag, "dup-note").map((e) => e.text)).filter(Boolean),
    empty: () => byClass("div", "empty").map((e) => e.text),
    reports: () => reported.map(String),
  };
}

type Page = ReturnType<typeof page>;

/** A page with the fixture's groups found. */
async function found(): Promise<Page> {
  const p = page();
  p.draw();
  p.press("Find duplicates");
  await p.after();
  return p;
}

const posts = (node: ReturnType<typeof fakeNode>) => node.posts().map((s) => [s.method + " " + s.path, s.body]);
const scans = (node: ReturnType<typeof fakeNode>) => node.sent.filter((s) => s.method === "GET").length;

/* ------------------------------------------------------------ the scan */

Deno.test("manage: Find duplicates asks the library, then shows the groups with the preselected copies kept", async () => {
  const node = fakeNode(NODE, [SCAN]);
  try {
    const p = page();
    p.draw();
    assertEquals(scans(node), 0); // nothing is asked before the press
    p.press("Find duplicates");
    p.draw();
    assertEquals(p.empty(), ["Looking for duplicates…"]);
    assertEquals(p.held("Find duplicates"), true);
    node.release(SCAN);
    await p.after();
    assertEquals(p.summaries(), ["3 groups need your decision · 1 group safe to merge"]);
    assertEquals(p.body.all("h3").map((h) => h.text), ["Needs your decision", "Safe to merge"]);
    // the groups that need a decision first, every copy that could be the best kept; then the safe one
    assertEquals(p.kept(), ["3+", "4+", "5+", "6+", "7+", "8+", "9-", "1+", "2-"]);
    assertEquals(p.row("9").getAttribute("aria-disabled"), "false");
    assertEquals(p.notes().includes("Merges 2 copies in 2 groups."), true);
    assertEquals(p.notes().includes("1 earlier merge did not finish. “Finish earlier merges” finishes it."), true);
    assertEquals(p.held("Look again"), false);
    assertEquals(p.held("Merge this page"), false);
    assertEquals(p.held("Finish earlier merges"), false);
    // what each button does is said beside it
    assertEquals(p.button("Merge this page")!.getAttribute("aria-describedby"), "dup-page-note");
    assertEquals(p.button("Finish earlier merges")!.getAttribute("aria-describedby"), "dup-finish-note");
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("manage: a copy's row names it, tells its details and says Keep or Merge", async () => {
  const node = fakeNode(NODE);
  try {
    const p = await found();
    const r = p.row("2");
    assertEquals(r.all("span").find((s) => s.getAttribute("class") === "pill")!.text, "Merge");
    assertEquals(p.body.all("span").find((s) => s.getAttribute("id") === r.getAttribute("aria-labelledby"))!.text, "Espansione – Tagliabue");
    const details = r.getAttribute("aria-describedby")!.split(" ").map((id) => p.body.all("small").find((s) => s.getAttribute("id") === id)!.text);
    assertEquals(details, [
      "22222222",
      "Espansione - Part III & IV · added 2026-06-02 · purchase p387309426",
      "FLAC · 905 kbps · 44.1 kHz · 48.0 MB",
      "7 plays · Liked, Banger · in 2 playlists",
    ]);
    assertEquals(r.all("span").find((s) => s.getAttribute("class") === "pill")!.getAttribute("aria-hidden"), "true");
    const group = p.body.all("div").find((d) => d.getAttribute("role") === "group" && d.all("button").includes(r))!;
    assertEquals(group.getAttribute("aria-label"), "Copies to keep: Espansione – Tagliabue");
  } finally {
    node.restore();
  }
});

Deno.test("manage: a scan that fails says why, with advice only when the node can't answer for now, and tries again", async () => {
  const node = fakeNode({ [SCAN]: { status: 502, body: { error: "the library's disk is full" } } });
  try {
    const p = page();
    p.draw();
    p.press("Find duplicates");
    await p.after();
    // a fault that lasts: what the node said, no advice to wait
    assertEquals(p.empty(), ["Couldn't look for duplicatesthe library's disk is full"]);
    node.answers[SCAN] = { status: 503, body: { error: "library service unreachable" } };
    p.press("Try again");
    await p.after();
    assertEquals(p.empty(), ["Couldn't look for duplicatesThe node can't do that right now. Try again in a moment."]);
    node.answers[SCAN] = ok(answer);
    p.press("Try again");
    await p.after();
    assertEquals(p.summaries(), ["3 groups need your decision · 1 group safe to merge"]);
    assertEquals(scans(node), 3);
  } finally {
    node.restore();
  }
});

Deno.test("manage: no duplicates says so, and an unfinished merge can still be finished", async () => {
  const node = fakeNode({ ...NODE, [SCAN]: ok({ groups: [], unfinished: 2 }) });
  try {
    const p = await found();
    assertEquals(p.empty(), ["No duplicates foundEvery track in the library is the only copy of its audio."]);
    assertEquals(p.notes().includes("2 earlier merges did not finish. “Finish earlier merges” finishes them."), true);
    assertEquals(p.button("Merge this page"), undefined);
    assertEquals(p.held("Finish earlier merges"), false);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ the toggles */

Deno.test("manage: a toggle keeps a copy, changes its group's line and the page's note, and holds Finish", async () => {
  const node = fakeNode(NODE);
  try {
    const p = await found();
    const pressed = p.row("2");
    pressed.focus();
    pressed.click();
    p.draw();
    assertEquals(p.kept().slice(-2), ["1+", "2+"]);
    // the same row, so the focus stays on it
    assertEquals([p.row("2") === pressed, p.doc.activeElement === pressed], [true, true]);
    assertEquals(p.row("2").all("span").find((s) => s.getAttribute("class") === "pill keep")!.text, "Keep");
    assertEquals(p.body.all("small").filter((s) => s.getAttribute("class") === "dup-line").map((s) => s.text).at(-1), "left as it is");
    assertEquals(p.notes().includes("Merges 1 copy in 1 group."), true);
    // the library's apply would ignore the toggle: Finish waits until it is merged or switched back
    assertEquals(p.held("Finish earlier merges"), true);
    assertEquals(p.notes().includes("You changed the copies kept in 1 safe group; merge it from its page or switch it back first."), true);
    p.row("2").click();
    p.draw();
    assertEquals(p.held("Finish earlier merges"), false);
  } finally {
    node.restore();
  }
});

Deno.test("manage: the last kept copy of a group cannot be switched off", async () => {
  const node = fakeNode(NODE);
  try {
    const p = await found();
    assertEquals(p.row("1").getAttribute("aria-disabled"), "true");
    p.row("1").click();
    p.draw();
    assertEquals(p.kept().slice(-2), ["1+", "2-"]);
    assertEquals(p.said, [["At least one copy stays kept.", false]]);
  } finally {
    node.restore();
  }
});

Deno.test("manage: the toggles are kept across a rescan, and a toggle of a copy no longer in the group is dropped", async () => {
  const node = fakeNode(NODE);
  try {
    const p = await found();
    p.row("2").click(); // keep both in the safe group
    p.row("9").click(); // keep the untitled copy too
    p.draw();
    const turned = ["3+", "4+", "5+", "6+", "7+", "8+", "9+", "1+", "2+"];
    assertEquals(p.kept(), turned);
    p.press("Look again");
    await p.after();
    assertEquals(p.kept(), turned);
    // the untitled copy went (merged elsewhere): its group is back to the library's preselection
    const groups = answer.groups.map((g) => g.winner === H("7") ? { ...g, members: g.members.filter((m) => m.hash !== H("9")) } : g);
    node.answers[SCAN] = ok({ ...answer, groups });
    p.press("Look again");
    await p.after();
    assertEquals(p.kept(), ["3+", "4+", "5+", "6+", "7+", "8+", "1+", "2+"]);
    assertEquals(scans(node), 3);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ merging a page */

Deno.test("manage: Merge this page asks first; OK merges each group in turn with its progress, then says what happened and scans again", async () => {
  const node = fakeNode(NODE, [MERGE]);
  try {
    const p = await found();
    p.press("Merge this page");
    assertEquals(p.asked.map((a) => [a.title, a.ok]), [["Merge 2 copies in 2 groups?", "Merge this page"]]);
    assertEquals(p.asked[0].text.endsWith(" 2 groups left as they are."), true);
    assertEquals(posts(node), []); // nothing before OK
    p.asked[0].yes();
    p.draw();
    assertEquals(p.progress(), ["Merging 1 of 2…"]);
    const live = p.body.all("p").find((e) => e.getAttribute("data-progress") !== null);
    assertEquals(posts(node), [[MERGE, { winner: H("7"), losers: [H("9")] }]]);
    node.release(MERGE);
    await p.after();
    assertEquals(p.progress(), ["Merging 2 of 2…"]);
    // one live region, told in place, which a screen reader hears
    assertEquals(p.body.all("p").find((e) => e.getAttribute("data-progress") !== null) === live, true);
    assertEquals(posts(node).at(-1), [MERGE, { winner: H("1"), losers: [H("2")] }]);
    node.release(MERGE);
    await p.after();
    assertEquals(p.progress(), [""]);
    assertEquals(p.said, [["Merged 2 copies in 2 groups.", false]]);
    assertEquals(scans(node), 2);
    // the summary and a line per group, over the list scanned again
    assertEquals(p.summaries(), ["Merged 2 copies in 2 groups.", "3 groups need your decision · 1 group safe to merge"]);
    assertEquals(p.lines(), ["Tunnel Vision – Ida Ek: Merged 1 copy. 1 file moved to the archive.", "Espansione – Tagliabue: Merged 1 copy. 1 file moved to the archive."]);
    assertEquals(p.held("Merge this page"), false);
    // what the last merge said stays until the person scans again
    p.press("Look again");
    await p.after();
    assertEquals(p.lines(), []);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("manage: Cancel on the page's confirm sends nothing and leaves the page as it was", async () => {
  const node = fakeNode(NODE);
  try {
    const p = await found();
    p.press("Merge this page");
    p.asked[0].no();
    await p.after();
    assertEquals(posts(node), []);
    assertEquals(p.said, []);
    assertEquals(p.held("Merge this page"), false);
    assertEquals(p.progress(), [""]);
    // it can be asked again
    p.press("Merge this page");
    assertEquals(p.asked.length, 2);
  } finally {
    node.restore();
  }
});

Deno.test("manage: nothing changes while a page merges: every control is held and a second merge is refused", async () => {
  const node = fakeNode(NODE, [MERGE]);
  try {
    const p = await found();
    p.press("Merge this page");
    const asked = p.asked[0];
    asked.yes();
    asked.yes(); // a second OK of the same confirm starts nothing
    p.draw();
    assertEquals(posts(node).length, 1);
    for (const label of ["Look again", "Merge this page", "Finish earlier merges"]) assertEquals([label, p.held(label)], [label, true]);
    assertEquals(p.rows().every((r) => r.getAttribute("aria-disabled") === "true"), true);
    const before = p.kept();
    p.row("2").click();
    p.press("Look again");
    p.press("Merge this page");
    p.press("Finish earlier merges");
    p.draw();
    assertEquals(p.kept(), before);
    assertEquals([p.asked.length, scans(node), posts(node).length, p.said], [1, 1, 1, []]);
    node.release(MERGE);
    await p.after();
    node.release(MERGE);
    await p.after();
    assertEquals(posts(node).length, 2);
    assertEquals(p.held("Merge this page"), false);
  } finally {
    node.restore();
  }
});

Deno.test("manage: the page's merge sends only the page shown; the pages can't be turned while it runs", async () => {
  // 60 safe groups: two pages of 50 and 10
  const groups = Array.from({ length: 60 }, (_, i) => {
    const [a, b] = ["a" + String(i).padStart(2, "0"), "b" + String(i).padStart(2, "0")].map((x) => "sha256:" + x.repeat(32).slice(0, 64));
    const member = (hash: string, preselected: boolean) => ({ ...answer.groups[0].members[0], hash, preselected, title: "T" + i });
    return { winner: a, automatic: true, reasons_text: [], members: [member(a, true), member(b, false)] };
  });
  const node = fakeNode({ ...NODE, [SCAN]: ok({ groups, unfinished: 0 }) }, [MERGE]);
  try {
    const p = await found();
    assertEquals(p.notes().includes("Page 1 of 2"), true);
    assertEquals([p.held("Previous"), p.held("Next")], [true, false]);
    p.press("Next");
    p.draw();
    assertEquals(p.notes().includes("Page 2 of 2"), true);
    assertEquals(p.rows().length, 20);
    p.press("Merge this page");
    assertEquals(p.asked[0].title, "Merge 10 copies in 10 groups?");
    p.asked[0].yes();
    p.draw();
    assertEquals([p.held("Previous"), p.held("Next")], [true, true]);
    p.press("Previous");
    p.draw();
    assertEquals(p.notes().includes("Page 2 of 2"), true);
    assertEquals(p.progress(), ["Merging 1 of 10…"]);
    assertEquals((posts(node)[0][1] as { winner: string }).winner, groups[50].winner);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ refusals and failures */

/** A page whose two merges were each answered `answer`: what it said and sent. */
async function mergedWith(failed: Answer) {
  const node = fakeNode({ ...NODE, [MERGE]: failed });
  try {
    const p = await found();
    p.press("Merge this page");
    p.asked[0].yes();
    await p.after();
    return { said: p.said, lines: p.lines(), sent: posts(node).length, scans: scans(node), reports: p.reports() };
  } finally {
    node.restore();
  }
}

Deno.test("manage: each refusal the library types is told in its words, and the run goes on to the next group", async () => {
  for (const refusal of merge.refused) {
    const out = await mergedWith(refusal);
    const error = refusal.body.error;
    const changed = refusal.status === 409;
    assertEquals(out.sent, 2);
    assertEquals(out.said, [[changed ? "Nothing was merged. 2 groups changed meanwhile." : "Nothing was merged. 2 groups refused.", true]]);
    const told = changed ? "Changed meanwhile: " + error : error + ".";
    assertEquals(out.lines, ["Tunnel Vision – Ida Ek: " + told, "Espansione – Tagliabue: " + told]);
    assertEquals(out.scans, 2); // the list is scanned again
    assertEquals(out.reports, []);
  }
});

Deno.test("manage: a merge the library failed to do (502) tells its errors without advice to wait", async () => {
  const out = await mergedWith(merge.failed);
  assertEquals(out.sent, 2);
  assertEquals(out.said, [["Nothing was merged. 2 groups refused.", true]]);
  assertEquals(out.lines[0], "Tunnel Vision – Ida Ek: Couldn't merge: " + merge.failed.body.error);
  assertEquals(out.lines[0].includes("Try again in a moment"), false);
});

Deno.test("manage: a merge that never reached the node (503) stops the run, with advice to try again", async () => {
  const out = await mergedWith({ status: 503, body: { error: "Gateway not available" } });
  assertEquals(out.sent, 1);
  assertEquals(out.said, [["Nothing was merged. Nothing was sent to the node, so the run stopped; 2 groups not tried.", true]]);
  assertEquals(out.lines, ["Tunnel Vision – Ida Ek: Couldn't merge: Gateway not available. Try again in a moment."]);
});

Deno.test("manage: a merge the node did not answer in time stops the run, saying it may still be merging", async () => {
  const out = await mergedWith({ status: 504, body: { error: "timed out" } });
  assertEquals(out.sent, 1);
  assertEquals(out.said, [["Nothing was merged. The node did not answer (that group may still be merging), so the run stopped; 1 group not tried.", true]]);
  assertEquals(out.lines, ["Tunnel Vision – Ida Ek: The node did not answer in time; it may still be merging."]);
});

/* ------------------------------------------------------------ finishing earlier merges */

Deno.test("manage: Finish earlier merges asks first; OK runs the library's apply, says what it did and scans again", async () => {
  const node = fakeNode(NODE);
  try {
    const p = await found();
    p.press("Finish earlier merges");
    assertEquals(p.asked.map((a) => [a.title, a.ok]), [["Finish earlier merges?", "Finish"]]);
    assertEquals(posts(node), []);
    p.asked[0].yes();
    await p.after();
    assertEquals(posts(node), [[FINISH, null]]);
    const text = "Merged 2 copies and finished 1 earlier merge. 2 files moved to the archive.";
    assertEquals(p.said, [[text, false]]);
    assertEquals(scans(node), 2);
    assertEquals(p.summaries()[0], text);
  } finally {
    node.restore();
  }
});

Deno.test("manage: Cancel on Finish earlier merges sends nothing", async () => {
  const node = fakeNode(NODE);
  try {
    const p = await found();
    p.press("Finish earlier merges");
    p.asked[0].no();
    await p.after();
    assertEquals([posts(node), p.said, scans(node), p.held("Finish earlier merges")], [[], [], 1, false]);
  } finally {
    node.restore();
  }
});

Deno.test("manage: a refused Finish earlier merges is told in the library's words, as a warning", async () => {
  const refusal = merge.refused[2];
  const node = fakeNode({ ...NODE, [FINISH]: refusal });
  try {
    const p = await found();
    p.press("Finish earlier merges");
    p.asked[0].yes();
    await p.after();
    const text = refusal.body.error + ". The list is refreshed.";
    assertEquals(p.said, [[text, true]]);
    assertEquals(p.summaries()[0], text);
    assertEquals(scans(node), 2);
  } finally {
    node.restore();
  }
});

/* ------------------------------------------------------------ leaving the page */

Deno.test("manage: leaving during a merge sends no further group, tells what was merged, and scans nothing", async () => {
  const node = fakeNode(NODE, [MERGE]);
  try {
    const p = await found();
    p.press("Merge this page");
    p.asked[0].yes();
    p.draw();
    p.leave();
    assertEquals(p.body.children.length, 0);
    // the group sent before leaving is merged by the node: the page can't take it back
    node.release(MERGE);
    await settle();
    assertEquals(posts(node).length, 1);
    assertEquals(scans(node), 1);
    assertEquals(p.said, [["Merged 1 copy in 1 group. You left the page, so the run stopped; 1 group not tried.", true]]);
    assertEquals(p.reports(), []);
  } finally {
    node.restore();
  }
});

Deno.test("manage: an OK given after leaving the page merges nothing, and says so; a Cancel says nothing", async () => {
  for (const label of ["Merge this page", "Finish earlier merges"]) {
    const node = fakeNode(NODE);
    try {
      const p = await found();
      p.press(label);
      p.leave();
      p.asked[0].yes();
      await settle();
      assertEquals([label, posts(node), p.said], [label, [], [["Nothing was merged: you left the page.", false]]]);
      p.asked[0].no();
      await settle();
      assertEquals(p.said.length, 1);
    } finally {
      node.restore();
    }
  }
});

Deno.test("manage: a Finish answered after leaving is told, and scans nothing", async () => {
  const done = fakeNode(NODE, [FINISH]);
  try {
    const p = await found();
    p.press("Finish earlier merges");
    p.asked[0].yes();
    p.leave();
    done.release(FINISH);
    await settle();
    assertEquals([p.said, scans(done)], [[["Merged 2 copies and finished 1 earlier merge. 2 files moved to the archive.", false]], 1]);
  } finally {
    done.restore();
  }
  // a refusal after leaving does not say the list is refreshed: it is not
  const refusal = merge.refused[2];
  const refused = fakeNode({ ...NODE, [FINISH]: refusal }, [FINISH]);
  try {
    const p = await found();
    p.press("Finish earlier merges");
    p.asked[0].yes();
    p.leave();
    refused.release(FINISH);
    await settle();
    assertEquals([p.said, scans(refused)], [[[refusal.body.error + ".", true]], 1]);
    assertEquals(p.reports(), []);
  } finally {
    refused.restore();
  }
});

/* ------------------------------------------------------------ the update, as data */

const scanned = (): State => {
  const s = update(initial().state, { type: "findPressed" }).state;
  return update(s, { type: "scanned", answer: answer as Duplicates }).state;
};

Deno.test("manage: update refuses a toggle, a page, a scan and a second merge while a merge runs", () => {
  const s0 = scanned();
  const plan = { steps: [{ title: "T", request: { winner: H("1"), losers: [H("2")] } }], copies: 1, groups: 1, different: 0, left: 0 };
  const running = update(s0, { type: "mergeConfirmed", plan }).state;
  assertEquals(running.run !== null, true);
  const refused: Action[] = [
    { type: "toggled", winner: H("1"), hash: H("2") },
    { type: "paged", to: 0 },
    { type: "findPressed" },
    { type: "mergeConfirmed", plan },
    { type: "mergePressed" },
    { type: "finishPressed" },
    { type: "finishConfirmed" },
  ];
  for (const action of refused) {
    const step = update(running, action);
    assertEquals([action.type, step.state === running, step.effects], [action.type, true, []]);
  }
});

Deno.test("manage: update asks a confirm once, and Cancel lets it be asked again", () => {
  const s0 = scanned();
  const asked = update(s0, { type: "mergePressed" });
  assertEquals(asked.effects.map((e) => e.type), ["confirm"]);
  assertEquals(update(asked.state, { type: "mergePressed" }).effects, []);
  const cancelled = update(asked.state, { type: "cancelled" }).state;
  assertEquals(update(cancelled, { type: "mergePressed" }).effects.map((e) => e.type), ["confirm"]);
});
