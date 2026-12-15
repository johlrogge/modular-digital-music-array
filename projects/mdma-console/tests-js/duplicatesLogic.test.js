// Find duplicates (Library > Manage): the order and the words of the library's duplicate groups.
// The fixture is the console's answer to GET /api/library/duplicates for the library's scan in
// components/library_ipc_protocol/tests/fixtures/dedup_scan.json; a Rust test in
// src/api/duplicates.rs checks that the one is the view of the other.
import answer from "./fixtures/duplicates.json" with { type: "json" };
import {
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
    role: "Keep",
    label: "Tunnel Vision – Ida Ek",
    origin: "Tunnels · added 2026-08-10 · purchase b3003",
    quality: "AIFF · 1411 kbps · 44.1 kHz · 70.1 MB",
    usage: "12 plays · Warmup · in 4 playlists",
  });
  same(memberRow(g, g.members[2]).role, "Merge");
  same(memberRow(g, g.members[2]).label, "Untitled track");
});
