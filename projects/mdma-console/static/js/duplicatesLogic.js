// @ts-check
// Find duplicates (Library > Manage, ADR-013): what the page says about the library's duplicate
// groups, and merging them. Which copies are duplicates, which one the library would keep (listed
// first) and why a group needs a person's decision, in words, are the library's answers (GET
// /api/library/duplicates); this sorts the groups into the page's two parts, builds the merge a
// person chose (POST /api/library/duplicates/merge) and words what a merge did or why it was
// refused. Pure: no page, no network. manage.js draws it. Tested in tests-js/duplicatesLogic.test.js
// over fixtures the console's Rust tests check against the library's answers.
import { plural, formatBytes } from "./format.js";
import { markLabel } from "./logic.js";
import { classify, nodeWords, nodeSaid, isDown, isConflict } from "./errors.js";

/**
 * @typedef {{ plays: number, marks: string[], playlists: number }} DuplicateUsage
 * @typedef {{ hash: string, title: string | null, artist: string | null, album: string | null, added: string | null, item_id: string | null, deleted: boolean, format: string | null, bitrate_kbps: number | null, sample_rate_hz: number | null, file_size_bytes: number | null, usage: DuplicateUsage | null, preselected?: boolean }} DuplicateMember preselected: starts as kept (the library's say; absent from an older node)
 * @typedef {{ winner: string, automatic: boolean, reasons_text: string[], members: DuplicateMember[] }} DuplicateGroup members: the kept copy first
 * @typedef {{ groups: DuplicateGroup[], unfinished: number }} Duplicates the answer of GET /api/library/duplicates
 */

/**
 * The line under a group's head: what kind of group it is.
 * @param {DuplicateGroup} g
 */
export const groupWhy = (g) => (g.automatic ? "Same purchase: safe to merge" : "Needs your decision: " + g.reasons_text.join(", "));

/** What the page says under the safe groups. */
export const SAFE_NOTE = "These copies are the same purchase, so only the copy listed first starts as kept. Switch Keep on for another copy to keep it too.";

/** What the page says under the groups that need a decision. */
export const CONFIRM_NOTE = "These copies may be different releases. Every copy that could be the best starts as kept; a copy without a purchase id (when another has one) or whose audio was purged starts switched off.";

/** The empty answer. */
export const NONE = ["No duplicates found", "Every track in the library is the only copy of its audio."];

/**
 * A copy's name: "Title – Artist", whichever it has.
 * @param {{ title: string | null, artist: string | null }} m
 */
export const memberLabel = (m) => [m.title, m.artist].filter(Boolean).join(" – ") || "Untitled track";

/**
 * The groups in the order the page shows them: those that need a decision first, then the safe ones,
 * each kind in the library's order (members as the library lists them).
 * @param {Duplicates} answer
 * @returns {{ confirm: DuplicateGroup[], safe: DuplicateGroup[] }}
 */
export const sections = (answer) => ({ confirm: answer.groups.filter((g) => !g.automatic), safe: answer.groups.filter((g) => g.automatic) });

/**
 * The summary over the list: how many groups of each kind.
 * @param {Duplicates} answer
 */
export function summaryText(answer) {
  const { confirm, safe } = sections(answer);
  if (!confirm.length && !safe.length) return NONE[0];
  const parts = [];
  if (confirm.length) parts.push(plural(confirm.length, "group") + " " + (confirm.length === 1 ? "needs" : "need") + " your decision");
  if (safe.length) parts.push(plural(safe.length, "group") + " safe to merge");
  return parts.join(" · ");
}

/**
 * A word about merges a crash left half done, or "" when there are none.
 * @param {number} n
 */
export const unfinishedText = (n) => (n ? plural(n, "earlier merge") + " did not finish. “" + FINISH_LABEL + "” finishes " + (n === 1 ? "it" : "them") + "." : "");

/** The button that finishes them. */
export const FINISH_LABEL = "Finish earlier merges";

/**
 * The head of a group: the name of the copy the others merge into (the first kept one) and how many
 * copies there are.
 * @param {DuplicateGroup} g
 * @param {string[] | undefined} [saved] the group's toggles
 */
export function groupTitle(g, saved) {
  const kept = mergePlan(g, saved).target || g.members[0];
  return { title: kept ? memberLabel(kept) : "Untitled track", copies: g.members.length === 1 ? "1 copy" : g.members.length + " copies" };
}

/**
 * What a copy is in a merge: kept (one of `kept`) or merged into the first kept copy.
 * @param {string[]} kept
 * @param {DuplicateMember} m
 */
export const role = (kept, m) => (kept.includes(m.hash) ? "Keep" : "Merge");

/**
 * Where a copy comes from: album, when it was added, its purchase, and whether it is deleted.
 * @param {DuplicateMember} m
 */
export function originText(m) {
  const added = m.added && /^\d{4}-\d{2}-\d{2}/.test(m.added) ? "added " + m.added.slice(0, 10) : "";
  return [m.album, added, m.item_id ? "purchase " + m.item_id : "no purchase id", m.deleted ? "deleted" : ""].filter(Boolean).join(" · ");
}

/**
 * The file: format, bitrate, sample rate and size, whichever are known ("" when none is).
 * @param {DuplicateMember} m
 */
export function qualityText(m) {
  const rate = m.sample_rate_hz ? +(m.sample_rate_hz / 1000).toFixed(1) + " kHz" : "";
  return [m.format, m.bitrate_kbps ? m.bitrate_kbps + " kbps" : "", rate, m.file_size_bytes != null ? formatBytes(m.file_size_bytes) : ""].filter(Boolean).join(" · ");
}

/**
 * What a copy is used for: plays, marks and playlists. A node that does not say is "Use not known".
 * @param {DuplicateUsage | null} u
 */
export function usageText(u) {
  if (!u) return "Use not known";
  const plays = u.plays ? plural(u.plays, "play") : "never played";
  const marks = u.marks.length ? u.marks.map(markLabel).join(", ") : "";
  const lists = u.playlists ? "in " + plural(u.playlists, "playlist") : "in no playlist";
  return [plays, marks, lists].filter(Boolean).join(" · ");
}

/**
 * The first 8 hex digits of a hash: enough to tell the copies of a group apart.
 * @param {string} hash
 */
export const shortHash = (hash) => hash.replace(/^sha256:/, "").slice(0, 8);

/**
 * A copy as the page lists it.
 * @param {DuplicateMember} m
 */
export const memberRow = (m) => ({ hash: m.hash, short: shortHash(m.hash), label: memberLabel(m), origin: originText(m), quality: qualityText(m), usage: usageText(m.usage) });

// --- Keeping and merging ---

/** Groups per page. */
export const PAGE_SIZE = 50;

/**
 * The copies a group starts with as kept: those the library preselected, and its winner (the same
 * rule for a node that does not preselect: only the winner starts as kept).
 * @param {DuplicateGroup} g
 */
export const initialKept = (g) => g.members.filter((m) => m.preselected || m.hash === g.winner).map((m) => m.hash);

/**
 * The copies of a group that are kept: those of `saved` (the person's toggles, kept by the group's
 * winner) that are still copies of the group, else the initial ones.
 * @param {DuplicateGroup} g
 * @param {string[] | undefined} [saved]
 */
export function keptCopies(g, saved) {
  const mine = g.members.filter((m) => (saved || []).includes(m.hash)).map((m) => m.hash);
  return mine.length ? mine : initialKept(g);
}

/**
 * The kept copies after switching `hash` on or off, or null when that would leave none kept.
 * @param {DuplicateGroup} g
 * @param {string[] | undefined} saved
 * @param {string} hash
 * @returns {string[] | null}
 */
export function toggled(g, saved, hash) {
  const kept = keptCopies(g, saved);
  const flipped = kept.includes(hash) ? kept.filter((k) => k !== hash) : [...kept, hash];
  return flipped.length ? flipped : null;
}

/**
 * What a group's toggles amount to: the copy the others merge into (the first kept copy in the
 * library's order: the page never ranks), the copies switched off, and how many are kept.
 * @param {DuplicateGroup} g
 * @param {string[] | undefined} [saved]
 */
export function mergePlan(g, saved) {
  const kept = keptCopies(g, saved);
  const target = g.members.find((m) => kept.includes(m.hash));
  return { target, losers: g.members.filter((m) => !kept.includes(m.hash)).map((m) => m.hash), keeps: kept.length };
}

/**
 * The merge of a group: the copy kept, the copies switched off merged into it.
 * @param {DuplicateGroup} g
 * @param {string[] | undefined} [saved]
 * @returns {{ winner: string, losers: string[] }} the body of POST /api/library/duplicates/merge
 */
export function mergeRequest(g, saved) {
  const { target, losers } = mergePlan(g, saved);
  return { winner: target ? target.hash : g.winner, losers };
}

/** n copies, in words. @param {number} n */
const copies = (n) => (n === 1 ? "1 copy" : n + " copies");

/**
 * The line under a group: what its toggles will do.
 * @param {DuplicateGroup} g
 * @param {string[] | undefined} [saved]
 */
export function groupLine(g, saved) {
  const { target, losers, keeps } = mergePlan(g, saved);
  return losers.length && target ? "merges " + copies(losers.length) + " into " + memberLabel(target) + " (" + shortHash(target.hash) + "); keeps " + keeps : "left as it is";
}

/**
 * The groups in pages, in the page's order (groups that need a decision, then the safe ones).
 * @param {Duplicates} answer
 * @param {number} [size]
 * @returns {DuplicateGroup[][]}
 */
export function pagesOf(answer, size = PAGE_SIZE) {
  const { confirm, safe } = sections(answer);
  const all = [...confirm, ...safe];
  return Array.from({ length: Math.ceil(all.length / size) }, (_, i) => all.slice(i * size, (i + 1) * size));
}

/**
 * What merging a page does: one step (a request) per group with a copy switched off, and the counts
 * the confirm tells.
 * @param {DuplicateGroup[]} page
 * @param {Record<string, string[]>} saved the toggles, by the group's winner
 */
export function pagePlan(page, saved) {
  const plans = page.map((g) => ({ g, ...mergePlan(g, saved[g.winner]) })).filter((p) => p.target);
  const merging = plans.filter((p) => p.losers.length);
  return {
    steps: merging.map((p) => ({ title: groupTitle(p.g, saved[p.g.winner]).title, request: mergeRequest(p.g, saved[p.g.winner]) })),
    copies: merging.reduce((n, p) => n + p.losers.length, 0),
    groups: merging.length,
    different: merging.filter((p) => !p.g.automatic).length,
    left: plans.length - merging.length,
  };
}

/** What a merge does with the details, said the same everywhere (ADR-013: scalars latest-wins per
 * attribute, cue points united). */
const CARRY = " Where their details differ (tags, BPM, key, grid), the most recently set value is kept; the cue points of every copy are kept.";

/**
 * The confirm of merging a page: what happens to the copies switched off, and the counts.
 * @param {ReturnType<typeof pagePlan>} plan
 */
export function pageConfirm(plan) {
  const counts = [
    plan.different ? plural(plan.different, "group") + " may be different purchases" : "",
    plan.left ? plural(plan.left, "group") + " left as " + (plan.left === 1 ? "it is" : "they are") : "",
  ].filter(Boolean);
  const text =
    "The files of the copies switched off go to the archive; their plays, marks and playlist entries follow the copy they merge into." + CARRY + (counts.length ? " " + counts.join("; ") + "." : "");
  return { title: "Merge " + copies(plan.copies) + " in " + plural(plan.groups, "group") + "?", text, ok: "Merge this page" };
}

/**
 * What merging the page would do, under its button.
 * @param {ReturnType<typeof pagePlan>} plan
 */
export const pageNote = (plan) => (plan.groups ? "Merges " + copies(plan.copies) + " in " + plural(plan.groups, "group") + "." : "Nothing on this page is switched off.");

/**
 * The safe groups (on any page) whose kept copies a person changed: the library's apply, which
 * "Finish earlier merges" runs, would merge them by the preselection and ignore the toggles.
 * @param {Duplicates} answer
 * @param {Record<string, string[]>} saved the toggles, by the group's winner
 */
export function overridden(answer, saved) {
  const key = (/** @type {string[]} */ hashes) => [...hashes].sort().join();
  return sections(answer).safe.filter((g) => key(keptCopies(g, saved[g.winner])) !== key(initialKept(g)));
}

/**
 * What waits "Finish earlier merges".
 * @param {number} n the number of overridden groups
 */
export const overriddenNote = (n) => (n ? "You changed the copies kept in " + plural(n, "safe group") + "; merge " + (n === 1 ? "it" : "them") + " from " + (n === 1 ? "its page" : "their pages") + " or switch " + (n === 1 ? "it" : "them") + " back first." : "");

/** The confirm of finishing the earlier merges, which the library does together with every safe group. */
export const finishConfirm = () => ({
  title: "Finish earlier merges?",
  text:
    "Each copy an earlier merge left behind is merged into the copy that was kept; its file goes to the archive. This also merges every safe group on every page, keeping the preselected copy." +
    CARRY,
  ok: "Finish",
});

/**
 * The progress of a page's merge.
 * @param {number} k the step being merged, from 1
 * @param {number} n
 */
export const progressText = (k, n) => "Merging " + k + " of " + n + "…";

/**
 * One group's merge when it went through.
 * @param {{ title: string }} step
 * @param {{ merged: number, finished: number, blobs_archived: number, errors: string[] }} r
 * @returns {{ kind: "merged", copies: number, text: string }}
 */
export const mergedOutcome = (step, r) => ({ kind: "merged", copies: r.merged, text: step.title + ": " + mergedText(r) });

/**
 * One group's merge when it did not: "unsent" (nothing reached the node) or "silent" (the node did
 * not answer, the merge may still be going on): both stop the run; "changed" (a 409 the library
 * types: the copies are no longer a group, or a newer kind of conflict) or "refused" (anything else
 * the library or console said, in its own words): the run goes on.
 * @param {{ title: string }} step
 * @param {import("./errors.js").Failure} e
 * @returns {{ kind: "unsent" | "silent" | "changed" | "refused", copies: number, text: string }}
 */
export function failedOutcome(step, e) {
  const answered = answerKind(e);
  const typed = typeof ((e && e.body) || {}).reason === "string";
  const kind = answered === "unsent" || answered === "silent" ? answered : isConflict(e) && typed ? "changed" : "refused";
  const said = nodeSaid(e);
  const text = kind === "changed" ? "Changed meanwhile" + (said ? ": " + said : ".") : mergeFailText(e, "");
  return { kind, copies: 0, text: step.title + ": " + text };
}

/**
 * Whether a run ends with this outcome: the node did not get or answer the request.
 * @param {{ kind: string }} outcome
 */
export const stopsRun = (outcome) => outcome.kind === "unsent" || outcome.kind === "silent";

/**
 * What a run of group merges came to, from the outcomes so far of `total` steps (a run that stopped
 * has tried fewer).
 * @param {{ kind: string, copies: number }[]} outcomes
 * @param {number} total
 */
export function foldRun(outcomes, total) {
  const count = (/** @type {string} */ kind) => outcomes.filter((o) => o.kind === kind).length;
  const stop = outcomes.find(stopsRun);
  return {
    groups: count("merged"),
    copies: outcomes.reduce((n, o) => n + o.copies, 0),
    changed: count("changed"),
    refused: count("refused"),
    stopped: stop ? stop.kind : null,
    // a request that never reached the node was not tried either
    notTried: total - outcomes.length + count("unsent"),
  };
}

/**
 * The summary after a run.
 * @param {ReturnType<typeof foldRun>} f
 */
export function runText(f) {
  const parts = [f.groups ? "Merged " + copies(f.copies) + " in " + plural(f.groups, "group") : "Nothing was merged"];
  if (f.changed) parts.push(plural(f.changed, "group") + " changed meanwhile");
  if (f.refused) parts.push(plural(f.refused, "group") + " refused");
  if (f.stopped) parts.push((f.stopped === "unsent" ? "Nothing was sent to the node" : "The node did not answer (that group may still be merging)") + ", so the run stopped; " + plural(f.notTried, "group") + " not tried");
  return parts.join(". ") + ".";
}

/**
 * The summary of a run the person left the page during: the group whose answer came after it was
 * the last one sent, and the rest are not tried (a run that stopped by itself says why, as `runText`).
 * @param {ReturnType<typeof foldRun>} f
 */
export function leftText(f) {
  if (f.stopped || !f.notTried) return runText(f);
  return runText(f) + " You left the page, so the run stopped; " + plural(f.notTried, "group") + " not tried.";
}

/**
 * How the summary of a run left during a merge is shown: a warning when anything was left undone,
 * groups not tried included.
 * @param {ReturnType<typeof foldRun>} f
 * @returns {"warn" | "ok"}
 */
export const leftTone = (f) => (runTone(f) === "warn" || f.notTried ? "warn" : "ok");

/** What a merge or Finish confirmed after the person left the page says: it was not sent. */
export const LEFT_BEFORE_OK = "Nothing was merged: you left the page.";

/**
 * How the summary is shown: a warning when anything was left undone.
 * @param {ReturnType<typeof foldRun>} f
 * @returns {"warn" | "ok"}
 */
export const runTone = (f) => (f.changed || f.refused || f.stopped ? "warn" : "ok");

/**
 * What a merge did, from its answer ({merged, finished, blobs_archived, errors}).
 * @param {{ merged: number, finished: number, blobs_archived: number, errors: string[] }} r
 */
export function mergedText(r) {
  const did = [];
  if (r.merged) did.push("merged " + copies(r.merged));
  if (r.finished) did.push("finished " + plural(r.finished, "earlier merge"));
  let text = did.length ? did.join(" and ") + "." : "Nothing needed merging.";
  text = text[0].toUpperCase() + text.slice(1);
  if (r.blobs_archived) text += " " + plural(r.blobs_archived, "file") + " moved to the archive.";
  if (r.errors.length) text += " " + (r.errors.length === 1 ? "1 problem" : r.errors.length + " problems") + ": " + r.errors.join("; ");
  return text;
}

/**
 * How a merge's outcome is shown: a warning when something was left undone.
 * @param {{ errors: string[] }} r
 * @returns {"warn" | "ok"}
 */
export const mergedTone = (r) => (r.errors.length ? "warn" : "ok");

/** After any merge the page scans again; a refusal says so. */
const REFRESHED = " The list is refreshed.";

/** What the console answers when it cannot reach the gateway at all (the dial failed: nothing was sent). */
const NO_GATEWAY = "Gateway not available";

/**
 * How a failed merge was answered, said once for the text and for the run:
 * - "library": with its own words (a typed refusal, or the errors of a merge that did nothing);
 * - "unsent": nothing was sent (the dial-time 503, told by its sentence from the gateway's "library
 *   service unreachable", which is a 503 too but may have reached the library);
 * - "silent": not in time, or not at all (a gateway that gave up answers 503, a console that gave
 *   up 504, a lost connection): the merge may still be going on;
 * - "other": anything else (a purged copy, a fact from a newer mdma, an unknown hash).
 * @param {import("./errors.js").Failure} e
 * @returns {"library" | "unsent" | "silent" | "other"}
 */
export function answerKind(e) {
  const body = (e && e.body) || {};
  if ((typeof body.reason === "string" && typeof body.error === "string") || Array.isArray(body.errors)) return "library";
  if (classify(e) === "unavailable" && body.error === NO_GATEWAY) return "unsent";
  return isDown(e) ? "silent" : "other";
}

/**
 * Why a merge failed, in words, by how it was answered (`answerKind`): a typed refusal is the
 * library's statement (the console sends it as `error`); the library's errors, a failure before
 * anything was sent and any other failure say what the node said; no answer says the merge may
 * still be going on.
 * @param {import("./errors.js").Failure} e
 * @param {string} [refreshed] what a refusal adds about the list (a run of merges says it once, after)
 */
export function mergeFailText(e, refreshed = REFRESHED) {
  const body = (e && e.body) || {};
  const kind = answerKind(e);
  if (kind === "silent") return "The node did not answer in time; it may still be merging." + refreshed;
  if (kind === "library" && typeof body.reason === "string") return body.error + "." + refreshed;
  return "Couldn't merge: " + nodeWords(e);
}
