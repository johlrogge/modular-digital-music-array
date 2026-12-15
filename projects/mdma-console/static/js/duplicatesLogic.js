// @ts-check
// Find duplicates (Library > Manage, ADR-013): what the page says about the library's duplicate
// groups. Which copies are duplicates, which one is kept (listed first) and why a group needs a
// person's decision, in words, are the library's answers (GET /api/library/duplicates); this only
// sorts the groups into the page's two parts and words the rest. Pure:
// no page, no network. manage.js draws it. Tested in tests-js/duplicatesLogic.test.js.
import { plural, formatBytes } from "./format.js";
import { markLabel } from "./logic.js";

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

/** What the page says under the safe groups until merging is in the console. */
export const SAFE_NOTE = "These copies are the same purchase, so they can be merged without asking. Merging from here comes next.";

/** What the page says under the groups that need a decision. */
export const CONFIRM_NOTE = "These copies may be different releases. Merging from here comes next; nothing is changed until you choose.";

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
 * What a copy is in a merge: kept (the library's proposal) or merged into the kept one.
 * @param {DuplicateGroup} g
 * @param {DuplicateMember} m
 */
export const role = (g, m) => (m.hash === g.winner ? "Keep" : "Merge");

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
 * A copy as the page lists it.
 * @param {DuplicateGroup} g
 * @param {DuplicateMember} m
 */
export const memberRow = (g, m) => ({ hash: m.hash, role: role(g, m), label: memberLabel(m), origin: originText(m), quality: qualityText(m), usage: usageText(m.usage) });
