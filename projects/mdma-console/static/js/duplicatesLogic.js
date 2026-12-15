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
import { classify, nodeWords } from "./errors.js";

/**
 * @typedef {{ plays: number, marks: string[], playlists: number }} DuplicateUsage
 * @typedef {{ hash: string, title: string | null, artist: string | null, album: string | null, added: string | null, item_id: string | null, deleted: boolean, format: string | null, bitrate_kbps: number | null, sample_rate_hz: number | null, file_size_bytes: number | null, usage: DuplicateUsage | null }} DuplicateMember
 * @typedef {{ winner: string, automatic: boolean, reasons_text: string[], members: DuplicateMember[] }} DuplicateGroup members: the kept copy first
 * @typedef {{ groups: DuplicateGroup[], unfinished: number }} Duplicates the answer of GET /api/library/duplicates
 */

/**
 * The line under a group's head: what kind of group it is.
 * @param {DuplicateGroup} g
 */
export const groupWhy = (g) => (g.automatic ? "Same purchase: safe to merge" : "Needs your decision: " + g.reasons_text.join(", "));

/** What the page says under the safe groups. */
export const SAFE_NOTE = "These copies are the same purchase, so they can be merged without asking. “Merge all” keeps the copy listed first in each group; to keep another copy, choose it and merge that group on its own.";

/** What the page says under the groups that need a decision. */
export const CONFIRM_NOTE = "These copies may be different releases. Choose the copy to keep and merge only if they are the same track; nothing changes until you do.";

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
export const unfinishedText = (n) => (n ? plural(n, "earlier merge") + " did not finish. Merging finishes " + (n === 1 ? "it" : "them") + "." : "");

/**
 * The head of a group: the kept copy's name and how many copies there are.
 * @param {DuplicateGroup} g
 */
export function groupTitle(g) {
  const kept = g.members.find((m) => m.hash === g.winner) || g.members[0];
  return { title: kept ? memberLabel(kept) : "Untitled track", copies: g.members.length === 1 ? "1 copy" : g.members.length + " copies" };
}

/**
 * What a copy is in a merge: kept (`keep`, by default the library's proposal) or merged into the
 * kept one.
 * @param {DuplicateGroup} g
 * @param {DuplicateMember} m
 * @param {string} [keep]
 */
export const role = (g, m, keep = g.winner) => (m.hash === keep ? "Keep" : "Merge");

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
 * @param {DuplicateGroup} g
 * @param {DuplicateMember} m
 */
export const memberRow = (g, m) => ({ hash: m.hash, short: shortHash(m.hash), role: role(g, m), label: memberLabel(m), origin: originText(m), quality: qualityText(m), usage: usageText(m.usage) });

/**
 * The copy to keep: `chosen` when it is one of the group's copies, else the library's winner.
 * @param {DuplicateGroup} g
 * @param {string | null | undefined} [chosen]
 */
export const keptCopy = (g, chosen) => (chosen && g.members.some((m) => m.hash === chosen) ? chosen : g.winner);

/**
 * The merge a person chose: the copy to keep, every other copy of the group merged into it.
 * @param {DuplicateGroup} g
 * @param {string | null | undefined} [chosen]
 * @returns {{ winner: string, losers: string[] }} the body of POST /api/library/duplicates/merge
 */
export function mergeRequest(g, chosen) {
  const winner = keptCopy(g, chosen);
  return { winner, losers: g.members.filter((m) => m.hash !== winner).map((m) => m.hash) };
}

/** n copies, in words. @param {number} n */
const copies = (n) => (n === 1 ? "1 copy" : n + " copies");

/** What a merge does with the details, said the same for one group and for all of them (ADR-013:
 * scalars latest-wins per attribute, cue points united). */
const CARRY = " Where their details differ (tags, BPM, key, grid), the most recently set value is kept; the cue points of every copy are kept.";

/**
 * The confirm of a group's merge: what happens to the copies not kept.
 * @param {DuplicateGroup} g
 * @param {string | null | undefined} [chosen]
 */
export function mergeConfirm(g, chosen) {
  const winner = keptCopy(g, chosen);
  const kept = g.members.find((m) => m.hash === winner);
  const others = g.members.length - 1;
  const text =
    (others === 1
      ? "The other copy's file goes to the archive; its plays, marks and playlist entries follow the copy you keep."
      : "The other " + others + " copies' files go to the archive; their plays, marks and playlist entries follow the copy you keep.") + CARRY;
  return { title: "Keep “" + (kept ? memberLabel(kept) : "this copy") + "” (" + shortHash(winner) + ") and merge " + copies(others) + " into it?", text, ok: "Merge" };
}

/**
 * The confirm of merging every safe group (which also finishes the earlier merges); with none, of
 * finishing the earlier merges alone.
 * @param {number} n the number of safe groups
 */
export const mergeAllConfirm = (n) =>
  n
    ? {
        title: "Merge all " + plural(n, "group") + "?",
        text: "In each group the copy listed first is kept. The other copies' files go to the archive; their plays, marks and playlist entries follow the copy kept." + CARRY,
        ok: "Merge all",
      }
    : {
        title: "Finish the earlier merges?",
        text: "Each copy an earlier merge left behind is merged into the copy that was kept; its file goes to the archive.",
        ok: "Finish",
      };

/**
 * Whether "Merge all" may run. It keeps the library's choice in every safe group, so it waits while
 * a person chose another copy in any of them: those are merged one by one.
 * @param {DuplicateGroup[]} safe
 * @param {Record<string, string>} chosen the copy chosen per group, by the group's winner
 * @returns {{ enabled: boolean, note: string }}
 */
export function mergeAllState(safe, chosen) {
  const k = safe.filter((g) => keptCopy(g, chosen[g.winner]) !== g.winner).length;
  return k ? { enabled: false, note: "You chose another copy in " + plural(k, "group") + "; merge " + (k === 1 ? "that one" : "those") + " on " + (k === 1 ? "its" : "their") + " own." } : { enabled: true, note: "" };
}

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
 * Why a merge failed, in words.
 * - A refusal the library types (`reason`): its statement (the console sends it as `error`).
 * - The library's errors (nothing merged): what they say.
 * - No answer in time, or no answer at all: the merge may still be going on in the library (a
 *   gateway that gave up waiting answers 502, a console that gave up 503). Only the dial-time 503
 *   says nothing was sent; until #100 types the gateway's "library service unreachable" it is
 *   told apart by its sentence.
 * - Anything else (a purged copy, a fact from a newer mdma, an unknown hash): what the node said.
 * @param {import("./errors.js").Failure} e
 */
export function mergeFailText(e) {
  const body = (e && e.body) || {};
  if (typeof body.reason === "string" && typeof body.error === "string") return body.error + "." + REFRESHED;
  if (Array.isArray(body.errors)) return "Couldn't merge: " + nodeWords(e);
  const kind = classify(e);
  const noAnswer = kind === "network" || kind === "server" || (kind === "unavailable" && body.error !== NO_GATEWAY);
  if (noAnswer) return "The node did not answer in time; it may still be merging." + REFRESHED;
  return "Couldn't merge: " + nodeWords(e);
}
