// The relative filters' pure rules (ADR-062 section 3): the centreless strings the sheet writes, the
// query it sends with the cursor's neighbours, and the chips and hint read from the server's `resolved`.
// Two golden fixtures: the centreless strings, shared with library_search's Rust test (ADR-040 section 3),
// and the resolved answers.
import { relativeBpm, relativeKey, nearHashes, nearKey, shouldRequery, sidesOf, relativeParams, relativeChips, emptyHint, cursorSettings, fixedSettings, clearRelative, toleranceOf, chooseSteps, keyPreview } from "../static/js/relativeLogic.js";
import { bpmParam, bpmChip, filterGroups, isNarrowedBy, keyReach, reachSuffix, reachLabel, anyFromCursor } from "../static/js/logic.js";
import centreless from "../../../components/library_search/tests/fixtures/centreless.json" with { type: "json" };
import resolvedCases from "./fixtures/resolved_responses.json" with { type: "json" };

function eq(actual, expected) {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const filters = (f = {}) => ({ bc: "", bt: "5", bu: "bpm", braw: "", emin: "", emax: "", key: "", steps: 0, shape: "straight", jump: false, added: "any", mark: "", unanalysed: false, bmode: "fixed", kmode: "fixed", ...f });

Deno.test("relativeBpm: every both-ways string of the golden fixture is what the sheet writes", () => {
  let n = 0;
  for (const c of centreless.bpm) {
    if (c.direction !== "both") continue; // the sheet writes plus-or-minus only
    n++;
    const f = filters({ bt: String(c.amount_micros / 1e6), bu: c.unit === "percent" ? "%" : "bpm" });
    eq(relativeBpm(f), c.input);
  }
  if (n < 5) throw new Error("the fixture should drive the writer");
});

Deno.test("relativeBpm: a blank tolerance is the default plus-or-minus 5", () => {
  eq(relativeBpm(filters({ bt: "" })), "+-5");
});

Deno.test("relativeKey: every both-ways reach of the golden fixture is what the sheet writes, steps 0 as +-0", () => {
  let n = 0;
  for (const c of centreless.key) {
    if (c.direction !== "both") continue;
    n++;
    const f = filters({ steps: c.steps, shape: c.shape === "any_path" ? "any" : "straight", jump: c.jumps.length > 0 });
    eq(relativeKey(f), c.input);
  }
  if (n < 20) throw new Error("the fixture should drive the writer");
});

Deno.test("relativeKey: the shape of one step or none is written only where the grammar has it", () => {
  eq(relativeKey(filters({ steps: 0, shape: "any" })), "+-0");
  eq(relativeKey(filters({ steps: 1, shape: "any" })), "+-1d");
});

Deno.test("nearHashes and sidesOf: the entries either side of the gap in the full playlist; a line that did not resolve is told so", () => {
  const entries = [{ status: "Track", hash: "sha256:a" }, { status: "Unresolved", token: "0bad" }, { status: "Track", hash: "sha256:c" }];
  eq(nearHashes(entries, 0), ["sha256:a"]);
  eq(nearHashes(entries, 1), ["sha256:a", "unresolved:0bad"]);
  eq(nearHashes(entries, 2), ["unresolved:0bad", "sha256:c"]);
  eq(nearHashes(entries, 3), ["sha256:c"]);
  eq(nearHashes([], 0), []);
  eq(sidesOf(entries, 0), { before: null, after: "sha256:a" });
  eq(sidesOf(entries, 3), { before: "sha256:c", after: null });
  eq(sidesOf(entries, 2), { before: "unresolved:0bad", after: "sha256:c" });
});

Deno.test("nearKey and shouldRequery: ask again only for a relative filter whose neighbours changed", () => {
  const entries = [{ status: "Track", hash: "sha256:a" }, { status: "Track", hash: "sha256:b" }];
  eq(nearKey(entries, 1), "sha256:a,sha256:b");
  eq(nearKey([], 0), "");
  const rel = filters({ kmode: "cursor" });
  eq(shouldRequery(rel, entries, 1, null), true); // never asked
  eq(shouldRequery(rel, entries, 1, "sha256:a,sha256:b"), false); // the same neighbours
  eq(shouldRequery(rel, entries, 2, "sha256:a,sha256:b"), true); // the cursor moved
  eq(shouldRequery(rel, [entries[1]], 0, "sha256:a,sha256:b"), true); // the playlist changed
  eq(shouldRequery(filters(), entries, 2, null), false); // nothing relative: nothing to ask
  eq(shouldRequery(rel, [], 0, ""), false); // an empty playlist asked with no neighbours stays asked
});

Deno.test("side choice: both, before or after, in the middle, at the start and end, and in an empty playlist", () => {
  const entries = [{ status: "Track", hash: "sha256:a" }, { status: "Track", hash: "sha256:b" }, { status: "Track", hash: "sha256:c" }];
  eq(nearHashes(entries, 1, "both"), ["sha256:a", "sha256:b"]);
  eq(nearHashes(entries, 1, "before"), ["sha256:a"]);
  eq(nearHashes(entries, 1, "after"), ["sha256:b"]);
  eq(nearHashes(entries, 0, "both"), ["sha256:a"]);
  eq(nearHashes(entries, 0, "before"), []); // no track before the start
  eq(nearHashes(entries, 0, "after"), ["sha256:a"]);
  eq(nearHashes(entries, 3, "both"), ["sha256:c"]);
  eq(nearHashes(entries, 3, "before"), ["sha256:c"]);
  eq(nearHashes(entries, 3, "after"), []); // no track after the end
  for (const side of ["both", "before", "after"]) eq(nearHashes([], 0, side), []);
  eq(nearHashes(entries, 1), ["sha256:a", "sha256:b"]); // both is the default
  eq(sidesOf(entries, 1, "before"), { before: "sha256:a", after: null });
  eq(sidesOf(entries, 1, "after"), { before: null, after: "sha256:b" });
  eq(nearKey(entries, 1, "after"), "sha256:b");
  const lines = [{ status: "Unresolved", token: "0bad" }, { status: "Track", hash: "sha256:c" }];
  eq(nearHashes(lines, 1, "before"), ["unresolved:0bad"]);
});

Deno.test("shouldRequery reacts to the side choice", () => {
  const entries = [{ status: "Track", hash: "sha256:a" }, { status: "Track", hash: "sha256:b" }];
  const asked = nearKey(entries, 1, "both");
  eq(shouldRequery(filters({ kmode: "cursor" }), entries, 1, asked), false);
  eq(shouldRequery(filters({ kmode: "cursor", side: "before" }), entries, 1, asked), true);
  eq(shouldRequery(filters({ kmode: "cursor", side: "before" }), entries, 1, nearKey(entries, 1, "before")), false);
  eq(shouldRequery(filters({ side: "before" }), entries, 1, null), false); // nothing relative
  eq(shouldRequery(filters({ kmode: "cursor", side: "after" }), entries, 2, asked), true); // after the end: no neighbour counts, but it was asked with some
  eq(shouldRequery(filters({ kmode: "cursor", side: "after" }), entries, 2, ""), false); // already asked with none
});

Deno.test("relativeChips name the chosen side", () => {
  const f = filters({ bmode: "cursor", kmode: "cursor", side: "before" });
  const sides = { before: "sha256:a", after: null };
  eq(relativeChips(f, null, sides)[0].text, "Tempo from cursor ±5 BPM around the track before");
  eq(relativeChips(f, null, sides)[1].text.endsWith(" around the track before"), true);
  const resolved = { bpm: "126.505+-5", key: "8A+-1", dropped: [] };
  eq(relativeChips(f, resolved, sides)[0].text, "126.505 ±5 BPM around the track before");
  eq(relativeChips(filters({ bmode: "cursor", side: "after" }), resolved, sides)[0].text, "126.505 ±5 BPM around the track after");
  eq(relativeChips(filters({ bmode: "cursor" }), resolved, sides)[0].text, "126.505 ±5 BPM"); // both: as before
  const none = { dropped: [{ dimension: "bpm", reason: "no_reference_tracks", track: null }] };
  eq(relativeChips(filters({ bmode: "cursor", side: "before" }), none, { before: null, after: null })[0].text, "BPM dropped: no track before the cursor");
  eq(relativeChips(filters({ bmode: "cursor" }), none, { before: null, after: null })[0].text, "BPM dropped: no tracks next to the cursor");
});

Deno.test("anyFromCursor and toleranceOf", () => {
  eq(anyFromCursor(filters()), false);
  eq(anyFromCursor(filters({ bmode: "cursor" })), true);
  eq(anyFromCursor(filters({ kmode: "cursor" })), true);
  eq(toleranceOf(filters({ bt: " 3 " })), "3");
  eq(toleranceOf(filters({ bt: "" })), "5");
});

Deno.test("keyReach, reachSuffix and relativeKey write one grammar", () => {
  eq(keyReach("8A", "maj", 2, "any", true), "8A+-2d,+7");
  eq(keyReach("A", "min", 0, "straight", false), "Am");
  eq(reachSuffix(0, "straight", true), ",+7");
  eq(relativeKey(filters({ steps: 0, jump: true })), "+-0,+7");
  for (const [steps, shape, jump] of [[0, "straight", false], [1, "any", true], [3, "straight", true]]) {
    const suffix = reachSuffix(steps, shape, jump);
    eq(keyReach("8A", "maj", steps, shape, jump), "8A" + suffix);
    eq(relativeKey(filters({ steps, shape, jump })), suffix || "+-0");
  }
});

Deno.test("reachLabel: one wording for a fixed key and a relative one", () => {
  eq(reachLabel(0, "straight", false), "");
  eq(reachLabel(1, "any", false), "±1");
  eq(reachLabel(2, "any", true), "±2 · any path · +jump");
  eq(reachLabel(3, "straight", false), "±3 · straight");
  eq(reachLabel(0, "straight", true), "+jump");
});

Deno.test("removing a relative chip removes the filter, with the fixed value kept behind it", () => {
  const f = filters({ bmode: "cursor", kmode: "cursor", bc: "128", braw: "", key: "A min", steps: 2, jump: true });
  eq(filterGroups(f), 2);
  eq(relativeParams(f, ["sha256:a"]).map(([k]) => k), ["bpm", "key", "near"]);
  clearRelative(f, "bpm");
  eq(filterGroups(f), 1);
  eq(f.bc, "");
  eq(bpmParam(f), null);
  eq(relativeParams(f, ["sha256:a"]).map(([k]) => k), ["key", "near"]);
  clearRelative(f, "key");
  eq(filterGroups(f), 0);
  eq(f.key, "");
  eq(relativeParams(f, ["sha256:a"]), []);
  eq(f.steps, 0);
  eq(f.jump, false);
});

Deno.test("the sheet's Fixed is a toggle: it keeps the fixed centre, and takes back a step it added", () => {
  const f = filters({ bc: "128", key: "A min", steps: 0 });
  cursorSettings(f, "bpm");
  cursorSettings(f, "key");
  eq([f.bmode, f.kmode, f.steps], ["cursor", "cursor", 1]);
  fixedSettings(f, "bpm");
  fixedSettings(f, "key");
  eq([f.bmode, f.kmode, f.bc, f.key, f.steps], ["fixed", "fixed", "128", "A min", 0]);
  // Steps the DJ chose stay.
  const g = filters({ key: "A min", steps: 2 });
  cursorSettings(g, "key");
  fixedSettings(g, "key");
  eq(g.steps, 2);
});

Deno.test("relativeParams: centreless values, and near only when something is relative", () => {
  eq(relativeParams(filters(), ["sha256:a"]), []);
  eq(relativeParams(filters({ bmode: "cursor" }), ["sha256:a", "sha256:b"]), [["bpm", "+-5"], ["near", "sha256:a,sha256:b"]]);
  eq(relativeParams(filters({ kmode: "cursor", steps: 2, shape: "any", jump: true }), []), [["key", "+-2d,+7"], ["near", ""]]);
  eq(relativeParams(filters({ bmode: "cursor", kmode: "cursor", bt: "2", bu: "%", steps: 1 }), ["sha256:a"]), [["bpm", "+-2%"], ["key", "+-1"], ["near", "sha256:a"]]);
});

Deno.test("relativeParams: plus and ampersand survive URLSearchParams", () => {
  const p = new URLSearchParams(relativeParams(filters({ bmode: "cursor", kmode: "cursor", steps: 1, jump: true }), ["sha256:a"]));
  const qs = p.toString();
  if (qs.includes("+-") || qs.includes("&bpm=+")) throw new Error("a raw plus would read as a space: " + qs);
  eq(new URLSearchParams(qs).get("bpm"), "+-5");
  eq(new URLSearchParams(qs).get("key"), "+-1,+7");
});

Deno.test("a relative filter counts as a filter, and has no fixed value", () => {
  const f = filters({ bmode: "cursor", kmode: "cursor" });
  eq(filterGroups(f), 2);
  eq(isNarrowedBy("", f), true);
  eq(bpmParam(f), null);
  eq(bpmChip(f), null);
  eq(filterGroups(filters()), 0);
});

Deno.test("cursorSettings: switching to From cursor keeps a usable reach", () => {
  eq(cursorSettings(filters({ steps: 0 }), "key").steps, 1);
  eq(cursorSettings(filters({ steps: 0 }), "key").stepsBumped, true);
  eq(cursorSettings(filters({ steps: 2 }), "key").steps, 2);
  eq(cursorSettings(filters({ bt: "" }), "bpm").bt, "5");
  eq(cursorSettings(filters({ bt: "3" }), "bpm").bt, "3");
  eq(cursorSettings(filters(), "bpm").bmode, "cursor");
  eq(cursorSettings(filters(), "key").kmode, "cursor");
});

Deno.test("cursor mode takes steps Off with the power jump, as fixed does", () => {
  const f = cursorSettings(filters(), "key");
  eq(f.steps, 1); // the default, until the user chooses
  chooseSteps(f, 0);
  f.jump = true;
  eq(relativeKey(f), "+-0,+7");
  eq(relativeParams(f, ["sha256:a"]), [["key", "+-0,+7"], ["near", "sha256:a"]]);
  // Going back and forth never forces steps over the choice.
  fixedSettings(f, "key");
  cursorSettings(f, "key");
  eq([f.steps, f.jump], [0, true]);
});

Deno.test("cursorSettings leaves a chosen Off and a jump-only reach alone", () => {
  eq(cursorSettings(chooseSteps(filters(), 0), "key").steps, 0);
  eq(cursorSettings(filters({ jump: true }), "key").steps, 0);
  eq(cursorSettings(filters({ steps: 0 }), "key").steps, 1);
});

Deno.test("keyPreview: the wheel asks for the resolved centres with the sheet's reach", () => {
  const sides = { before: "sha256:a", after: "sha256:b" };
  const f = filters({ kmode: "cursor", steps: 1 });
  eq(keyPreview(filters(), { key: "8A+-1", dropped: [] }, sides), null);
  eq(keyPreview(f, { key: "8A+-1&9A+-1", dropped: [] }, sides), { query: "8A+-1&9A+-1", centres: ["8A", "9A"], note: null });
  eq(keyPreview({ ...f, steps: 2, shape: "any" }, { key: "8A+-1", dropped: [] }, sides).query, "8A+-2d");
  // Draft reach changes show before the answer follows: steps Off with the jump.
  eq(keyPreview({ ...f, steps: 0, jump: true }, { key: "8A+-1", dropped: [] }, sides).query, "8A+-0,+7");
  eq(keyPreview(f, { key: "8A,+7", dropped: [] }, sides).centres, ["8A"]);
});

Deno.test("keyPreview: a dropped key shows an empty wheel and why", () => {
  const sides = { before: "sha256:a", after: "sha256:b" };
  const f = filters({ kmode: "cursor", steps: 1 });
  const dropped = { key: null, dropped: [{ dimension: "key", reason: "no_key", track: "sha256:a" }] };
  eq(keyPreview(f, dropped, sides), { query: null, centres: [], note: "Key dropped: no key on the track before" });
  eq(keyPreview(f, null, sides), { query: null, centres: [], note: null });
});

Deno.test("emptyHint: search text or another filter means the key reach is not the only thing to widen", () => {
  const f = filters({ kmode: "cursor", steps: 1 });
  const resolved = { bpm: null, key: "8A+-1", dropped: [] };
  eq(emptyHint(f, resolved, ""), "No tracks mix with 8A at ±1; widen the key reach.");
  eq(emptyHint(f, resolved, "  "), "No tracks mix with 8A at ±1; widen the key reach.");
  eq(emptyHint(f, resolved, "bloom"), "No tracks mix with 8A at ±1 and match your other filters; widen the key reach or loosen a filter.");
  eq(emptyHint({ ...f, mark: "liked" }, resolved, ""), "No tracks mix with 8A at ±1 and match your other filters; widen the key reach or loosen a filter.");
});

for (const c of resolvedCases) {
  Deno.test("chips and hint from the server's resolved: " + c.name, () => {
    const f = filters(c.filters);
    eq(relativeChips(f, c.resolved, c.sides), c.chips);
    eq(emptyHint(f, c.resolved), c.hint);
  });
}
