// Find duplicates (Library > Manage): the order and the words of the library's duplicate groups.
// The fixture is the console's answer to GET /api/library/duplicates for the library's scan in
// components/library_ipc_protocol/tests/fixtures/dedup_scan.json; a Rust test in
// src/api/duplicates.rs checks that the one is the view of the other.
import answer from "./fixtures/duplicates.json" with { type: "json" };
// The page's merge request and the console's answers to it (success, failure, each typed
// refusal), checked in Rust against the library's (components/library_ipc_protocol/tests/
// fixtures/dedup_merge.json) by src/api/duplicates.rs.
import merge from "./fixtures/duplicates_merge.json" with { type: "json" };
import {
  shortHash,
  initialKept,
  keptCopies,
  toggled,
  mergePlan,
  mergeRequest,
  groupLine,
  pagesOf,
  pagePlan,
  pageConfirm,
  pageNote,
  stopsRun,
  answerKind,
  overridden,
  overriddenNote,
  CONFIRM_NOTE,
  finishConfirm,
  progressText,
  mergedOutcome,
  failedOutcome,
  foldRun,
  runText,
  leftText,
  leftTone,
  LEFT_BEFORE_OK,
  runTone,
  PAGE_SIZE,
  mergedText,
  mergedTone,
  mergeFailText,
  sections,
  summaryText,
  unfinishedText,
  groupTitle,
  groupWhy,
  memberLabel,
  memberRow,
  originText,
  qualityText,
  usageText,
  role,
  NONE,
} from "../static/js/duplicatesLogic.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const H = (c) => "sha256:" + c.repeat(64);

Deno.test("groups that need a decision come first, safe ones after, each in the library's order", () => {
  const { confirm, safe } = sections(answer);
  same(confirm.map((g) => g.winner), [H("3"), H("5"), H("7")]);
  same(safe.map((g) => g.winner), [H("1")]);
});

Deno.test("a copy is kept or merged by the kept set", () => {
  const [first] = sections(answer).safe;
  same(first.members.map((m) => role(keptCopies(first), m)), ["Keep", "Merge"]);
});

Deno.test("why a group needs a decision, in the library's words", () => {
  const why = answer.groups.map(groupWhy);
  same(why, [
    "Same purchase: safe to merge",
    "Needs your decision: different purchases",
    "Needs your decision: no copy has a purchase id",
    "Needs your decision: different purchases, a copy is deleted",
  ]);
});

Deno.test("the summary counts each kind, and an empty answer says none were found", () => {
  same(summaryText(answer), "3 groups need your decision · 1 group safe to merge");
  same(summaryText({ groups: [answer.groups[1]], unfinished: 0 }), "1 group needs your decision");
  same(summaryText({ groups: [], unfinished: 0 }), NONE[0]);
  same(NONE[0], "No duplicates found");
});

Deno.test("unfinished merges are mentioned only when there are some", () => {
  same(unfinishedText(answer.unfinished), "1 earlier merge did not finish. “Finish earlier merges” finishes it.");
  same(unfinishedText(2), "2 earlier merges did not finish. “Finish earlier merges” finishes them.");
  same(unfinishedText(0), "");
});

Deno.test("a group is headed by the kept copy and its number of copies", () => {
  same(groupTitle(answer.groups[0]), { title: "Espansione – Tagliabue", copies: "2 copies" });
  same(groupTitle(answer.groups[3]), { title: "Tunnel Vision – Ida Ek", copies: "3 copies" });
});

Deno.test("a copy is named by title and artist, whichever it has", () => {
  same(memberLabel({ title: "T", artist: "A" }), "T – A");
  same(memberLabel({ title: "T", artist: null }), "T");
  same(memberLabel({ title: null, artist: null }), "Untitled track");
});

Deno.test("where a copy comes from: album, added date, purchase, deleted", () => {
  const [kept, older] = answer.groups[0].members;
  same(originText(kept), "Espansione - Part 3 & 4 · added 2026-09-14 · purchase p387309426");
  same(originText(older), "Espansione - Part III & IV · added 2026-06-02 · purchase p387309426");
  same(originText(answer.groups[3].members[1]), "Tunnels (Deluxe) · added 2026-08-11 · purchase b4004 · deleted");
  same(originText(answer.groups[2].members[1]), "Promo · no purchase id");
});

Deno.test("the file: format, bitrate, sample rate and size when known", () => {
  same(qualityText(answer.groups[0].members[0]), "FLAC · 912 kbps · 44.1 kHz · 48.2 MB");
  same(qualityText(answer.groups[1].members[0]), "FLAC · 1011 kbps · 48 kHz · 61.0 MB");
  same(qualityText(answer.groups[2].members[1]), "");
});

Deno.test("what a copy is used for: plays, marks, playlists; an older node says it does not know", () => {
  same(usageText(answer.groups[0].members[1].usage), "7 plays · Liked, Banger · in 2 playlists");
  same(usageText(answer.groups[0].members[0].usage), "never played · in no playlist");
  same(usageText({ plays: 1, marks: ["warmup"], playlists: 1 }), "1 play · Warmup · in 1 playlist");
  same(usageText(null), "Use not known");
});

Deno.test("a row carries everything the page shows about a copy", () => {
  const g = sections(answer).confirm[2];
  same(memberRow(g.members[0]), {
    hash: H("7"),
    short: "77777777",
    label: "Tunnel Vision – Ida Ek",
    origin: "Tunnels · added 2026-08-10 · purchase b3003",
    quality: "AIFF · 1411 kbps · 44.1 kHz · 70.1 MB",
    usage: "12 plays · Warmup · in 4 playlists",
  });
  same(role(keptCopies(g), g.members[2]), "Merge");
  same(memberRow(g.members[2]).label, "Untitled track");
});

// --- Merging ---

/** A failure as core.js's api throws it, from a fixture's {status, body}. */
const failed = ({ status, body }) => ({ status, body, message: body.error });

Deno.test("copies are told apart by the first 8 hex digits of their hash", () => {
  same(shortHash(H("a")), "aaaaaaaa");
  same(shortHash("abc"), "abc");
});

/** The groups of the fixture by their winner digit. */
const G = (c) => answer.groups.find((g) => g.winner === H(c));

Deno.test("the kept copies start as the library's preselection, and the winner when it says nothing", () => {
  same(initialKept(G("1")), [H("1")]);
  same(initialKept(G("3")), [H("3"), H("4")]);
  same(initialKept(G("7")), [H("7"), H("8")]);
  // an older node preselects nothing: the winner starts as kept
  const old = { ...G("3"), members: G("3").members.map(({ preselected, ...m }) => m) };
  same(initialKept(old), [H("3")]);
  // a winner the library did not flag is kept as well
  same(initialKept({ ...G("1"), members: G("1").members.map((m) => ({ ...m, preselected: false })) }), [H("1")]);
});

Deno.test("toggles apply to the copies of the group only, else the group starts over", () => {
  const g = G("3");
  same(keptCopies(g, [H("4")]), [H("4")]);
  same(keptCopies(g, [H("9"), H("3")]), [H("3")]);
  same(keptCopies(g, [H("9")]), [H("3"), H("4")]);
  same(keptCopies(g, []), [H("3"), H("4")]);
});

Deno.test("the last kept copy cannot be switched off; others can, and a copy can be switched on", () => {
  const g = G("3");
  same(toggled(g, undefined, H("4")), [H("3")]);
  same(toggled(g, [H("3")], H("3")), null);
  same(toggled(g, [H("3")], H("4")), [H("3"), H("4")]);
  same(toggled(G("1"), undefined, H("1")), null);
});

Deno.test("the others merge into the first kept copy in the library's order, never a ranked one", () => {
  const g = G("7");
  same(mergePlan(g, undefined).target.hash, H("7"));
  same(mergePlan(g, undefined).losers, [H("9")]);
  // the winner switched off: the next kept copy in the library's order is the target
  const plan = mergePlan(g, [H("9"), H("8")]);
  same([plan.target.hash, plan.losers, plan.keeps], [H("8"), [H("7")], 2]);
  same(mergeRequest(g, [H("9"), H("8")]), { winner: H("8"), losers: [H("7")] });
});

Deno.test("the default merge of a group is the request the console passes to the library", () => {
  same(mergeRequest(answer.groups[0]), merge.request);
});

Deno.test("a group says what its toggles do; with everything kept it is left as it is", () => {
  same(groupLine(G("1")), "merges 1 copy into Espansione – Tagliabue (11111111); keeps 1");
  same(groupLine(G("7")), "merges 1 copy into Tunnel Vision – Ida Ek (77777777); keeps 2");
  same(groupLine(G("3")), "left as it is");
  same(groupLine(G("7"), [H("7"), H("8"), H("9")]), "left as it is");
});

const many = (n) => ({
  groups: Array.from({ length: n }, (_, i) => {
    const w = "w" + String(i).padStart(3, "0");
    return { winner: w, automatic: true, reasons_text: [], members: [{ hash: w, preselected: true }, { hash: w + "x", preselected: false }] };
  }),
  unfinished: 0,
});

Deno.test("groups are paged by 50 in the page's order: those needing a decision first", () => {
  same(PAGE_SIZE, 50);
  same(pagesOf({ groups: [], unfinished: 0 }), []);
  same(pagesOf(many(50)).map((p) => p.length), [50]);
  same(pagesOf(many(51)).map((p) => p.length), [50, 1]);
  same(pagesOf(answer)[0].map((g) => g.winner), [H("3"), H("5"), H("7"), H("1")]);
});

Deno.test("a page merges one request per group with a copy switched off; the others are left as they are", () => {
  const [page] = pagesOf(answer);
  const plan = pagePlan(page, {});
  same(plan.steps.map((s) => s.request), [{ winner: H("7"), losers: [H("9")] }, merge.request]);
  same([plan.copies, plan.groups, plan.different, plan.left], [2, 2, 1, 2]);
  // switching copies off in a decision group adds a request there
  const more = pagePlan(page, { [H("3")]: [H("4")] });
  same(more.steps.map((s) => s.request.winner), [H("4"), H("7"), H("1")]);
  // another page is untouched by this page's toggles
  const [first, second] = pagesOf(many(51));
  same(pagePlan(first, {}).steps.length, 50);
  same(pagePlan(second, {}).steps.map((s) => s.request), [{ winner: "w050", losers: ["w050x"] }]);
  same(pagePlan(second, { w000: ["w000x"] }).steps.length, 1);
  // everything kept: nothing to request
  same(pagePlan(page, { [H("1")]: [H("1"), H("2")], [H("7")]: [H("7"), H("8"), H("9")] }).steps.length, 0);
});

Deno.test("the toggles of a group survive a rescan, keyed by its winner", () => {
  const saved = { [H("3")]: [H("4")] };
  const rescanned = JSON.parse(JSON.stringify(answer));
  same(mergePlan(rescanned.groups[1], saved[rescanned.groups[1].winner]).target.hash, H("4"));
  // a copy merged away meanwhile drops out; with none left the group starts over
  rescanned.groups[1].members = [rescanned.groups[1].members[0], { ...rescanned.groups[1].members[1], hash: H("c") }];
  same(keptCopies(rescanned.groups[1], saved[H("3")]), [H("3"), H("c")]);
});

Deno.test("the confirm of a page counts copies, groups, possible different purchases and groups left alone", () => {
  const [page] = pagesOf(answer);
  const confirm = pageConfirm(pagePlan(page, {}));
  same(confirm.title, "Merge 2 copies in 2 groups?");
  same(confirm.ok, "Merge this page");
  same(confirm.text.includes("1 group may be different purchases; 2 groups left as they are."), true);
  same(confirm.text.includes("the cue points of every copy are kept"), true);
  same(pageConfirm({ copies: 1, groups: 1, different: 0, left: 1 }).text.endsWith(" 1 group left as it is."), true);
});

Deno.test("under the button: what the page merges, or that nothing is switched off", () => {
  same(pageNote(pagePlan(pagesOf(answer)[0], {})), "Merges 2 copies in 2 groups.");
  same(pageNote(pagePlan([G("3")], {})), "Nothing on this page is switched off.");
});

Deno.test("finishing earlier merges says it also merges every safe group, keeping the preselected copy", () => {
  const c = finishConfirm();
  same(c.title, "Finish earlier merges?");
  same(c.text.includes("also merges every safe group"), true);
  same(c.text.includes("keeping the preselected copy"), true);
});

Deno.test("progress says which group of how many is being merged", () => {
  same(progressText(2, 5), "Merging 2 of 5…");
});

const step = { title: "Night Drive – Kessler" };

Deno.test("how a failed merge was answered: by the library, not sent, silent, or otherwise", () => {
  same(answerKind(failed(merge.refused[0])), "library");
  same(answerKind(failed(merge.failed)), "library");
  same(answerKind({ status: 503, body: { error: "Gateway not available" } }), "unsent");
  same(answerKind({ status: 504, body: { error: "nng error: Timed out" } }), "silent");
  same(answerKind({ status: 503, body: { error: "library service unreachable: recv failed: Timed out" } }), "silent");
  same(answerKind({ status: 0 }), "silent");
  same(answerKind({ status: 409, body: { error: "track a: its audio was purged" } }), "other");
  // a lasting fault in the library is its answer, not silence
  same(answerKind({ status: 502, body: { error: "Protocol error: disk full" } }), "other");
});

Deno.test("each group's result: merged, changed meanwhile, refused with the statement, or no answer", () => {
  same(mergedOutcome(step, merge.merged), { kind: "merged", copies: 1, text: "Night Drive – Kessler: Merged 1 copy. 1 file moved to the archive." });
  // the library's typed 409s (no longer a group, a newer kind) read as changed meanwhile
  same(failedOutcome(step, failed({ status: 409, body: { error: "x is not a duplicate of y", reason: "not_a_duplicate" } })), { kind: "changed", copies: 0, text: "Night Drive – Kessler: Changed meanwhile: x is not a duplicate of y" });
  // any other 409 (a purged copy, a fact from a newer mdma) is a refusal in the node's words
  same(failedOutcome(step, { status: 409, body: { error: "track a: its audio was purged" } }), { kind: "refused", copies: 0, text: "Night Drive – Kessler: Couldn't merge: track a: its audio was purged" });
  same(failedOutcome(step, failed(merge.refused[0])), { kind: "refused", copies: 0, text: "Night Drive – Kessler: " + merge.refused[0].body.error + "." });
  same(failedOutcome(step, failed(merge.failed)).kind, "refused");
  same(failedOutcome(step, { status: 503, body: { error: "library service unreachable: recv failed: Timed out" } }), { kind: "silent", copies: 0, text: "Night Drive – Kessler: The node did not answer in time; it may still be merging." });
  same(failedOutcome(step, { status: 504, body: { error: "nng error: Timed out" } }).kind, "silent");
  same(failedOutcome(step, { status: 0 }).kind, "silent");
  same(failedOutcome(step, { status: 503, body: { error: "Gateway not available" } }), { kind: "unsent", copies: 0, text: "Night Drive – Kessler: Couldn't merge: Gateway not available. Try again in a moment." });
});

Deno.test("a run goes on after 409 and 422 and stops when the node does not answer, counting what was not tried", () => {
  const done = { kind: "merged", copies: 2 };
  const changed = failedOutcome(step, { status: 409, body: { reason: "no_duplicates", error: "gone" } });
  const refused = failedOutcome(step, { status: 422, body: { reason: "no_losers", error: "nothing to merge" } });
  const silent = failedOutcome(step, { status: 503, body: { error: "library service unreachable: recv failed: Timed out" } });
  const unsent = failedOutcome(step, { status: 503, body: { error: "Gateway not available" } });
  same([changed.kind, refused.kind], ["changed", "refused"]);
  same([changed, refused, done, silent, unsent].map(stopsRun), [false, false, false, true, true]);
  const all = foldRun([done, changed, refused, done], 4);
  same(all, { groups: 2, copies: 4, changed: 1, refused: 1, stopped: null, notTried: 0 });
  // the silent group was tried (it may still be merging); the unsent one never reached the node
  same(foldRun([done, silent], 5), { groups: 1, copies: 2, changed: 0, refused: 0, stopped: "silent", notTried: 3 });
  const cut = foldRun([done, unsent], 5);
  same(cut, { groups: 1, copies: 2, changed: 0, refused: 0, stopped: "unsent", notTried: 4 });
  same([runTone(all), runTone(cut), runTone(foldRun([done], 1))], ["warn", "warn", "ok"]);
});

Deno.test("the summary of a run says what was merged and what was not", () => {
  const base = { groups: 0, copies: 0, changed: 0, refused: 0, stopped: null, notTried: 0 };
  same(runText({ ...base, groups: 3, copies: 5 }), "Merged 5 copies in 3 groups.");
  same(
    runText({ groups: 1, copies: 1, changed: 1, refused: 2, stopped: "silent", notTried: 4 }),
    "Merged 1 copy in 1 group. 1 group changed meanwhile. 2 groups refused. The node did not answer (that group may still be merging), so the run stopped; 4 groups not tried.",
  );
  same(runText({ ...base, stopped: "unsent", notTried: 2 }), "Nothing was merged. Nothing was sent to the node, so the run stopped; 2 groups not tried.");
  same(runText({ ...base, changed: 1 }), "Nothing was merged. 1 group changed meanwhile.");
});

Deno.test("a run left during a merge says what was merged and how many groups were not tried", () => {
  const base = { groups: 0, copies: 0, changed: 0, refused: 0, stopped: null, notTried: 0 };
  same(leftText({ ...base, groups: 1, copies: 1, notTried: 2 }), "Merged 1 copy in 1 group. You left the page, so the run stopped; 2 groups not tried.");
  // left during the last group: nothing was left out
  same(leftText({ ...base, groups: 2, copies: 3 }), "Merged 3 copies in 2 groups.");
  // a run that stopped by itself says why, once
  same(leftText({ ...base, stopped: "silent", notTried: 1 }), "Nothing was merged. The node did not answer (that group may still be merging), so the run stopped; 1 group not tried.");
  // a warning when anything was left undone, groups not tried included
  same([leftTone({ ...base, groups: 2, copies: 3 }), leftTone({ ...base, groups: 1, copies: 1, notTried: 2 }), leftTone({ ...base, refused: 1 })], ["ok", "warn", "warn"]);
  same(LEFT_BEFORE_OK, "Nothing was merged: you left the page.");
});

Deno.test("finishing waits while the toggles of a safe group differ from the preselection", () => {
  same(overridden(answer, {}).length, 0);
  // another copy kept in the safe group; the order of the hashes does not matter
  same(overridden(answer, { [H("1")]: [H("2")] }).map((g) => g.winner), [H("1")]);
  same(overridden(answer, { [H("1")]: [H("2"), H("1")] }).map((g) => g.winner), [H("1")]);
  same(overridden(answer, { [H("1")]: [H("1")] }).length, 0);
  // groups that need a decision are not merged by the library's apply
  same(overridden(answer, { [H("3")]: [H("4")] }).length, 0);
  same(overriddenNote(0), "");
  same(overriddenNote(1), "You changed the copies kept in 1 safe group; merge it from its page or switch it back first.");
  same(overriddenNote(2), "You changed the copies kept in 2 safe groups; merge them from their pages or switch them back first.");
});

Deno.test("the note on decision groups matches what starts switched off", () => {
  same(CONFIRM_NOTE.includes("starts switched off"), true);
  // in a group where some copy has a purchase id, a copy without one starts switched off
  for (const g of sections(answer).confirm.filter((g) => g.members.some((m) => m.item_id))) {
    same(g.members.filter((m) => initialKept(g).includes(m.hash)).every((m) => m.item_id), true);
  }
  same(initialKept(G("7")).includes(H("9")), false);
});

Deno.test("a group is headed by the copy the others merge into", () => {
  same(groupTitle(G("7"), [H("8")]).title, "Tunnel Vision – Ida Ek");
  same(groupTitle(G("3"), [H("4")]).title, "Night Drive – Kessler");
  same(groupTitle(G("7"), [H("9")]).title, "Untitled track");
});

Deno.test("what a merge did, in words, and a warning when something was left undone", () => {
  same(mergedText(merge.merged), "Merged 1 copy. 1 file moved to the archive.");
  same(mergedText(merge.applied), "Merged 2 copies and finished 1 earlier merge. 2 files moved to the archive.");
  same(mergedText({ merged: 0, finished: 0, blobs_archived: 0, errors: [] }), "Nothing needed merging.");
  const left = { merged: 1, finished: 0, blobs_archived: 0, errors: ["failed to archive blobs/x"] };
  same(mergedText(left), "Merged 1 copy. 1 problem: failed to archive blobs/x");
  same([mergedTone(merge.merged), mergedTone(left)], ["ok", "warn"]);
});

Deno.test("a typed refusal is the library's statement, and the list is refreshed", () => {
  same(
    merge.refused.map((r) => mergeFailText(failed(r))),
    merge.refused.map((r) => r.body.error + ". The list is refreshed."),
  );
  same(mergeFailText(failed(merge.refused[3])), H("3") + " is not a duplicate of " + H("1") + ". The list is refreshed.");
});

Deno.test("a merge that did nothing says the library's errors", () => {
  same(mergeFailText(failed(merge.failed)), "Couldn't merge: " + merge.failed.body.error);
});

Deno.test("a purged copy or a fact from a newer mdma says the node's sentence", () => {
  const body = { error: "track a: its audio was purged; upload or import the same file again to bring it back" };
  same(mergeFailText({ status: 409, body }), "Couldn't merge: " + body.error);
});

Deno.test("no answer in time may still be merging, for one group and for all; no gateway at all sent nothing", () => {
  const maybe = "The node did not answer in time; it may still be merging. The list is refreshed.";
  same(mergeFailText({ status: 503, body: { error: "library service unreachable: recv failed: Timed out" } }), maybe);
  same(mergeFailText({ status: 504, body: { error: "nng error: Timed out" } }), maybe);
  same(mergeFailText({ status: 0 }), maybe);
  same(mergeFailText({ status: 503, body: { error: "Gateway not available" } }), "Couldn't merge: Gateway not available. Try again in a moment.");
});
