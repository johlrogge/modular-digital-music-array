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
  keptCopy,
  mergeRequest,
  mergeConfirm,
  mergeAllConfirm,
  mergedText,
  mergedTone,
  mergeAllState,
  mergeFailText,
  SAFE_NOTE,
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

Deno.test("the kept copy is the library's winner", () => {
  const [first] = sections(answer).safe;
  same(first.members.map((m) => role(first, m)), ["Keep", "Merge"]);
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
  same(unfinishedText(answer.unfinished), "1 earlier merge did not finish. Merging finishes it.");
  same(unfinishedText(2), "2 earlier merges did not finish. Merging finishes them.");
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
  same(memberRow(g, g.members[0]), {
    hash: H("7"),
    short: "77777777",
    role: "Keep",
    label: "Tunnel Vision – Ida Ek",
    origin: "Tunnels · added 2026-08-10 · purchase b3003",
    quality: "AIFF · 1411 kbps · 44.1 kHz · 70.1 MB",
    usage: "12 plays · Warmup · in 4 playlists",
  });
  same(memberRow(g, g.members[2]).role, "Merge");
  same(memberRow(g, g.members[2]).label, "Untitled track");
});

// --- Merging ---

/** A failure as core.js's api throws it, from a fixture's {status, body}. */
const failed = ({ status, body }) => ({ status, body, message: body.error });

Deno.test("copies are told apart by the first 8 hex digits of their hash", () => {
  same(shortHash(H("a")), "aaaaaaaa");
  same(shortHash("abc"), "abc");
});

Deno.test("the copy kept is the library's winner unless a person chose another copy of the group", () => {
  const g = answer.groups[0];
  same(keptCopy(g), H("1"));
  same(keptCopy(g, H("2")), H("2"));
  same(keptCopy(g, H("9")), H("1"));
});

Deno.test("the default merge of a group is the request the console passes to the library", () => {
  same(mergeRequest(answer.groups[0]), merge.request);
});

Deno.test("choosing another copy keeps it and merges every other copy into it", () => {
  const g = answer.groups[3];
  const chosen = g.members[2].hash;
  const req = mergeRequest(g, chosen);
  same(req.winner, chosen);
  same(req.losers, [g.members[0].hash, g.members[1].hash]);
});

Deno.test("the confirm names the copy kept and says what happens to the others and their details", () => {
  same(mergeConfirm(answer.groups[0]), {
    title: "Keep “Espansione – Tagliabue” (11111111) and merge 1 copy into it?",
    text: "The other copy's file goes to the archive; its plays, marks and playlist entries follow the copy you keep. Where their details differ (tags, BPM, key, grid), the most recently set value is kept; the cue points of every copy are kept.",
    ok: "Merge",
  });
  const three = mergeConfirm(answer.groups[3]);
  same(three.title.endsWith("merge 2 copies into it?"), true);
  same(three.text.startsWith("The other 2 copies' files go to the archive; their plays"), true);
});

Deno.test("a copy's role follows the copy chosen to keep", () => {
  const g = answer.groups[0];
  same(g.members.map((m) => role(g, m, H("2"))), ["Merge", "Keep"]);
});

Deno.test("merging all safe groups asks once; with none it finishes earlier merges", () => {
  same(mergeAllConfirm(1).title, "Merge all 1 group?");
  same(mergeAllConfirm(3).ok, "Merge all");
  same(mergeAllConfirm(3).text.includes("the copy listed first is kept"), true);
  same(mergeAllConfirm(0).title, "Finish the earlier merges?");
});

Deno.test("“Merge all” waits while another copy is chosen in a safe group, and says why", () => {
  const { safe } = sections(answer);
  const two = [safe[0], { ...safe[0], winner: H("8"), members: [{ ...safe[0].members[0], hash: H("8") }, { ...safe[0].members[1], hash: H("9") }] }];
  same(mergeAllState(two, {}), { enabled: true, note: "" });
  same(mergeAllState(two, { [H("1")]: H("1") }), { enabled: true, note: "" });
  same(mergeAllState(two, { [H("1")]: H("2") }), { enabled: false, note: "You chose another copy in 1 group; merge that one on its own." });
  same(mergeAllState(two, { [H("1")]: H("2"), [H("8")]: H("9") }), { enabled: false, note: "You chose another copy in 2 groups; merge those on their own." });
  same(SAFE_NOTE.includes("“Merge all” keeps the copy listed first in each group"), true);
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
  same(mergeFailText({ status: 502, body: { error: "library service unreachable: Timed out" } }), maybe);
  same(mergeFailText({ status: 503, body: { error: "Timed out" } }), maybe);
  same(mergeFailText({ status: 0 }), maybe);
  same(mergeFailText({ status: 503, body: { error: "Gateway not available" } }), "Couldn't merge: Gateway not available");
});
