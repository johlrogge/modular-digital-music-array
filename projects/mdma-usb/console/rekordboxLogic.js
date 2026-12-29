// @ts-check
// The pure part of the rekordbox stick import on the Drives page (ADR-057, the node path): the plan's
// summary as the card says it, the paging of the plan, the selection the person builds in the review
// and the `Selection` it becomes, what a refusal means, and whether all audio is sent. Input is the
// node's answers (`UsbImportStatus.rekordbox`, `ImportResponse::Page`, the status `lines`); nothing
// here touches the page or the node. The progress and outcome lines are the node's
// (`rekordbox_import::words`); the words here are the summary's, the labels and the buttons.

import { count, isObject } from "./wire.js";

/** @typedef {string[]} PlaylistId a playlist's folder path, its own name last: what a selection names it by */
/** @typedef {"playlists" | "cues" | "energy" | "metadata" | "audio"} Kind */
/** @typedef {Record<Kind, boolean>} Kinds */
/** @typedef {"playlists" | "orphaned" | "unlisted_audio" | { playlist_tracks: PlaylistId } | { changes: string } | { bucket: string | { skipped: string } }} Section a `PlanSection` as the wire has it */
/**
 * The selection the review builds, before it is a `Selection`.
 * @typedef {object} Draft
 * @property {number} planId the plan it is of
 * @property {"all" | "only"} mode every playlist (with some first), or only the chosen ones
 * @property {PlaylistId[]} first the fast lane: these playlists come first, in this order
 * @property {PlaylistId[]} chosen the playlists of "only", in the order they were chosen
 * @property {"all" | "none"} orphaned the tracks in no playlist
 * @property {Kinds} kinds
 * @property {number[]} exclude tracks left out, by rekordbox id, in the order they were unticked (kept
 *   across pages; a new plan starts a new draft, so nothing is remembered from one plan to the next)
 * @property {boolean} verifyProbable read the tracks that are probably in the library too, instead of
 *   skipping them unread (off unless the person asks)
 */

/** @param {number} n @param {string} one @param {string} [many] */
export const plural = (n, one, many = one + "s") => `${n} ${n === 1 ? one : many}`;

/** What a track row says where the node cannot leave tracks out. */
export const UPDATE_TO_EXCLUDE = "Update the node to leave tracks out.";

/** What the "check these too" choice is called, and what it does. */
export const CHECK_PROBABLE = "Check these too";
export const CHECK_PROBABLE_WHAT =
  "A track whose name matches one library track and whose file is the size that track's audio would be is skipped without reading it. Tick to copy and compare those too: slower, and sure.";

/** The rows a page asks for. */
export const PAGE_SIZE = 50;

/** The optional kinds, in the order the review shows them, and what each is called. */
export const KINDS = /** @type {const} */ ([
  ["playlists", "Playlists", "write the stick's playlists (a same-named MDMA playlist is replaced)"],
  ["cues", "Cues", "add hot and memory cues the library lacks; none is moved or removed"],
  ["energy", "Energy", "fill empty energy from the stick's stars; MDMA's own value is kept"],
  ["metadata", "Metadata", "tags and rekordbox fields that differ from the library's"],
  ["audio", "Audio", "bring in the audio the library lacks"],
]);

/**
 * The buckets, in the order the card says them: the count's field in the summary, the words, and
 * the section a page of it is (skipped is two sections, deleted and purged).
 * @type {ReadonlyArray<{ key: string, label: string, fields: string[], sections: { label: string, section: Section, field: string }[] }>}
 */
export const BUCKETS = [
  { key: "same_file", label: "same file", fields: ["same_file"], sections: [{ label: "Same file", section: { bucket: "same_file" }, field: "same_file" }] },
  { key: "same_audio", label: "same audio", fields: ["same_audio"], sections: [{ label: "Same audio", section: { bucket: "same_audio" }, field: "same_audio" }] },
  { key: "same_track", label: "same track", fields: ["different_file"], sections: [{ label: "Same track, other file", section: { bucket: "same_track" }, field: "different_file" }] },
  { key: "new", label: "new", fields: ["not_in_library"], sections: [{ label: "New", section: { bucket: "new" }, field: "not_in_library" }] },
  { key: "restore", label: "to restore", fields: ["restore"], sections: [{ label: "Restore (purged, file on the stick)", section: { bucket: "restore" }, field: "restore" }] },
  {
    key: "skipped",
    label: "skipped",
    fields: ["deleted", "purged"],
    sections: [
      { label: "Skipped: deleted on the node", section: { bucket: { skipped: "deleted" } }, field: "deleted" },
      { label: "Skipped: purged on the node", section: { bucket: { skipped: "purged" } }, field: "purged" },
    ],
  },
  { key: "ambiguous", label: "ambiguous", fields: ["ambiguous"], sections: [{ label: "Ambiguous", section: { bucket: "ambiguous" }, field: "ambiguous" }] },
  { key: "broken", label: "broken", fields: ["broken"], sections: [{ label: "Broken", section: { bucket: "broken" }, field: "broken" }] },
];

/** The sections of changes and what they are called; BPM, key and grid are always imported. */
const CHANGE_LABELS = /** @type {Record<string, string>} */ ({ bpm: "BPM", key: "key", beat_grid: "beat grid", cue: "cues", energy: "energy", metadata: "metadata" });
/** Which kind turns a section of changes on; none: always (rekordbox is the master). */
const CHANGE_KIND = /** @type {Record<string, Kind | undefined>} */ ({ cue: "cues", energy: "energy", metadata: "metadata" });

/** @param {string} kind */
export const changeLabel = (kind) => CHANGE_LABELS[kind] ?? kind.replace(/_/g, " ");

/**
 * The plan's summary, read defensively (counts a node did not send are 0).
 * @typedef {object} Summary
 * @property {string | null} exported the day rekordbox exported the stick, "2026-12-01"
 * @property {number} playlists
 * @property {number} orphaned tracks in no playlist
 * @property {number} tracks every track of the stick
 * @property {{ key: string, label: string, count: number }[]} buckets the ones with tracks
 * @property {{ label: string, section: Section, count: number }[]} bucketSections every pageable bucket with tracks
 * @property {number} unknownBuckets tracks in buckets of a newer node (not pageable)
 * @property {{ kind: string, label: string, count: number, optional: Kind | null }[]} changes
 * @property {Kinds} defaultKinds
 * @property {number} bringIn tracks whose audio the library lacks
 * @property {number} bytes their bytes
 * @property {number} unlistedAudio audio files the pdb does not list
 * @property {boolean} takesExclude the node leaves single tracks out (an older node does not say so)
 * @property {boolean} takesVerify the node skips probable tracks unread and checks them when asked (an older node does not say so)
 */

/** @param {unknown} raw a `RekordboxPlanSummary` @returns {Summary | null} */
export function readSummary(raw) {
  if (!isObject(raw)) return null;
  const b = isObject(raw.buckets) ? raw.buckets : {};
  const d = isObject(raw.default_kinds) ? raw.default_kinds : {};
  /** @type {Kinds} */
  const defaultKinds = { playlists: d.playlists !== false, cues: d.cues !== false, energy: d.energy !== false, metadata: d.metadata !== false, audio: d.audio === true };
  const changes = (Array.isArray(raw.changes) ? raw.changes : [])
    .filter((c) => isObject(c) && typeof c.kind === "string" && count(c.count) > 0)
    .map((c) => ({ kind: c.kind, label: changeLabel(c.kind), count: count(c.count), optional: CHANGE_KIND[c.kind] ?? null }));
  return {
    exported: typeof raw.exported === "string" && raw.exported ? raw.exported : null,
    playlists: count(raw.playlists),
    orphaned: count(raw.orphaned),
    tracks: count(b.total),
    buckets: BUCKETS.map((k) => ({ key: k.key, label: k.label, count: k.fields.reduce((n, f) => n + count(b[f]), 0) })).filter((k) => k.count > 0),
    bucketSections: BUCKETS.flatMap((k) => k.sections.map((s) => ({ label: s.label, section: s.section, count: count(b[s.field]) }))).filter((s) => s.count > 0),
    unknownBuckets: count(b.unknown),
    changes,
    defaultKinds,
    bringIn: count(b.not_in_library) + count(b.restore),
    bytes: count(raw.bytes_not_in_library),
    unlistedAudio: count(raw.unlisted_audio),
    takesExclude: raw.takes_exclude === true,
    takesVerify: raw.takes_verify === true,
  };
}

/**
 * The card's words for a plan that waits: what is on the stick, how it relates to the library, the
 * audio to bring in and the changes per section.
 * @param {Summary} s
 * @param {(n: number) => string} [formatBytes]
 * @returns {string[]}
 */
export function summaryLines(s, formatBytes = String) {
  const lines = [s.exported ? `Exported by rekordbox on ${s.exported}` : "Export date not on the stick"];
  lines.push(`${plural(s.playlists, "playlist")}, ${plural(s.tracks, "track")}` + (s.orphaned ? ` (${s.orphaned} in no playlist)` : ""));
  const buckets = s.buckets.map((b) => `${b.count} ${b.label}`);
  if (s.unknownBuckets) buckets.push(`${s.unknownBuckets} of a kind this console does not know`);
  if (buckets.length) lines.push("Tracks: " + buckets.join(", "));
  lines.push(s.bringIn ? `Audio to bring in: ${plural(s.bringIn, "track")}, ${formatBytes(s.bytes)}` : "No audio to bring in: the library has every track");
  lines.push(s.changes.length ? "Changes: " + s.changes.map((c) => `${c.count} ${c.label}`).join(", ") : "No changes to BPM, key, grid, cues, energy or metadata");
  if (s.unlistedAudio) lines.push(`${plural(s.unlistedAudio, "audio file")} on the stick not in rekordbox's list: not imported`);
  return lines;
}

// ---- paging ------------------------------------------------------------------------------------------

/** What identifies a section, for caching and for matching an answer to its question. @param {Section} section */
export const sectionKey = (section) => JSON.stringify(section);

/**
 * Where a page is in its section, and where the pages before and after it start.
 * @param {number} total
 * @param {number} offset
 * @param {number} shown rows on this page
 * @param {number} [limit]
 */
export function pager(total, offset, shown, limit = PAGE_SIZE) {
  const from = total === 0 ? 0 : Math.min(offset + 1, total);
  const to = Math.min(offset + shown, total);
  return {
    text: total === 0 ? "None" : `${from}–${to} of ${total}`,
    prev: offset > 0 ? Math.max(0, offset - limit) : null,
    next: offset + limit < total ? offset + limit : null,
  };
}

/**
 * The rows of an answer to `PlanPage`, if it is the answer to the question: same plan, same section,
 * same offset (an older answer arriving late is not shown as the new page).
 * @param {unknown} data the answer's `data` (`op: "Page"`)
 * @param {number} planId @param {Section} section @param {number} offset
 * @returns {{ total: number, items: any[] } | null}
 */
export function pageRows(data, planId, section, offset) {
  if (!isObject(data) || data.op !== "Page" || data.plan_id !== planId || data.offset !== offset) return null;
  if (sectionKey(data.section) !== sectionKey(section) || !isObject(data.rows) || !Array.isArray(data.rows.items)) return null;
  return { total: count(data.rows.total), items: data.rows.items };
}

// ---- rows ----------------------------------------------------------------------------------------------

/** A playlist's name as the person reads it. @param {PlaylistId} id */
export const playlistName = (id) => (Array.isArray(id) ? id.join(" / ") : "");

/**
 * A playlist row as the review shows it.
 * @param {any} row a `PlaylistRow`
 */
export function playlistView(row) {
  const id = Array.isArray(row?.id) ? row.id.map(String) : [];
  const parts = [`${count(row?.in_library)} in library`];
  if (count(row?.not_in_library)) parts.push(`${count(row.not_in_library)} new`);
  if (count(row?.missing)) parts.push(`${count(row.missing)} missing`);
  const name = playlistName(id);
  const mdma = typeof row?.mdma_name === "string" ? row.mdma_name : "";
  return {
    id,
    name,
    sub: (mdma && mdma !== id[id.length - 1] ? `becomes ${mdma}; ` : "") + parts.join(", "),
    replaces: row?.replaces === true,
    tracks: count(row?.in_library) + count(row?.not_in_library) + count(row?.missing),
  };
}

/**
 * The node's words for why a track does not resolve (`rekordbox_import::words::missing_reason`,
 * a stick's absent file). A copy: `usb_protocol/tests/fixtures/words_missing_reason.json` is built
 * from the node's wording, and the tests hold this to it.
 */
export const MISSING_REASONS = Object.freeze(
  /** @type {Record<string, string>} */ ({
    not_in_library: "not in library",
    ambiguous: "ambiguous",
    absent: "file not on stick",
    deleted: "deleted on the node",
    purged: "purged on the node",
    empty: "empty",
    unreadable: "unreadable",
    conversion_failed: "conversion failed",
    hash_mismatch: "hash mismatch",
    excluded: "excluded",
  }),
);

/** @param {unknown} reason a `MissingReason` as the wire has it */
export function missingReason(reason) {
  if (isObject(reason) && typeof reason.refused === "string") return "refused: " + reason.refused;
  return typeof reason === "string" && MISSING_REASONS[reason] ? MISSING_REASONS[reason] : "unknown";
}

/**
 * A track row (`TrackRow`): who, how it stands to the library, its rekordbox id (what an exclusion
 * names; null when the row has none) and its file on the stick (so a download or a sample file is
 * recognised).
 * @param {any} row
 */
export function trackView(row) {
  const who = typeof row?.track?.who === "string" ? row.track.who : "?";
  const id = Number.isInteger(row?.track?.rekordbox_id) && row.track.rekordbox_id >= 0 ? row.track.rekordbox_id : null;
  const location = typeof row?.track?.location === "string" ? row.track.location : "";
  let state = "unknown";
  if (row?.state === "in_library") state = row.how === "different_file" ? "in library (same track, other file)" : "in library (same file)";
  else if (row?.state === "not_in_library") state = "new: audio to bring in";
  else if (row?.state === "missing") state = "missing: " + missingReason(row.reason);
  return { who, state, missing: row?.state === "missing", id, location };
}

/**
 * What a change's action is called (`rekordbox_import::words::change_action`). A copy, held to
 * `usb_protocol/tests/fixtures/words_change_action.json` by the tests.
 */
export const CHANGE_ACTIONS = Object.freeze(
  /** @type {Record<string, string>} */ ({ write: "write", retract: "retract", retract_if_imported: "retract if rekordbox wrote it", kept_mdma: "MDMA's kept", conflict: "conflict: nothing written" }),
);

/** A change (`Change`): who, which field, old → new. @param {any} c */
export function changeView(c) {
  const who = typeof c?.track?.who === "string" ? c.track.who : "?";
  // a track whose cues the user adopted: the import left them alone (#250 C4,
  // `Change::keeps_adopted_cues`); it has no old or new value to show
  if (c?.change === "value" && c?.kind === "cue" && c?.action === "kept_mdma") return { who, detail: "kept MDMA's cues (adopted)" };
  const field = c?.change === "grid" ? "grid" : typeof c?.kind === "string" ? c.kind.replace(/_/g, " ") : "";
  const old = typeof c?.old === "string" ? c.old : "none";
  const now = typeof c?.new === "string" ? c.new : "none";
  // a write is what a change is: only the others are said
  const action = c?.action === "write" ? "" : CHANGE_ACTIONS[c?.action] ?? String(c?.action ?? "");
  const copies = c?.why?.kind === "copies_disagree" && count(c.why.copies) ? ` (${c.why.copies} copies disagree)` : "";
  return { who, detail: `${field}: ${old} → ${now}` + (action ? ` (${action})` : "") + copies };
}

// ---- the selection ---------------------------------------------------------------------------------

/** @param {PlaylistId} a @param {PlaylistId} b */
const sameId = (a, b) => a.length === b.length && a.every((p, i) => p === b[i]);
/** @param {PlaylistId[]} list @param {PlaylistId} id */
export const holds = (list, id) => list.some((x) => sameId(x, id));
/** @param {PlaylistId[]} list @param {PlaylistId} id */
const without = (list, id) => list.filter((x) => !sameId(x, id));

/**
 * Where the review starts: every playlist, none first, the orphaned tracks, and the plan's kinds
 * (audio on only when the stick has tracks the library lacks).
 * @param {number} planId @param {Summary} s @returns {Draft}
 */
export const initialDraft = (planId, s) => ({ planId, mode: "all", first: [], chosen: [], orphaned: "all", kinds: { ...s.defaultKinds }, exclude: [], verifyProbable: false });

/** Check the probable tracks too, or skip them unread. @param {Draft} d @param {boolean} on @returns {Draft} */
export const setVerifyProbable = (d, on) => ({ ...d, verifyProbable: on });

/** Whether the track is left out under the draft. @param {Draft} d @param {number} id a rekordbox id */
export const isExcluded = (d, id) => d.exclude.includes(id);

/** Leave a track out of the import, or take it back in. @param {Draft} d @param {number} id a rekordbox id @returns {Draft} */
export const toggleExcluded = (d, id) => ({ ...d, exclude: isExcluded(d, id) ? d.exclude.filter((x) => x !== id) : [...d.exclude, id] });

/** @param {Draft} d @param {"all" | "only"} mode @returns {Draft} */
export const setMode = (d, mode) => ({ ...d, mode });
/** @param {Draft} d @param {"all" | "none"} orphaned @returns {Draft} */
export const setOrphaned = (d, orphaned) => ({ ...d, orphaned });
/** @param {Draft} d @param {Kind} kind @param {boolean} on @returns {Draft} */
export const setKind = (d, kind, on) => ({ ...d, kinds: { ...d.kinds, [kind]: on } });

/** Choose a playlist, or take it out (it then leaves the fast lane too). @param {Draft} d @param {PlaylistId} id @returns {Draft} */
export function toggleChosen(d, id) {
  if (holds(d.chosen, id)) return { ...d, chosen: without(d.chosen, id), first: without(d.first, id) };
  return { ...d, chosen: [...d.chosen, id] };
}

/**
 * Put a playlist in the fast lane (at its end), or take it out. In "only" a playlist first is a
 * playlist chosen; in "all" every playlist is, so the choice is not touched.
 * @param {Draft} d @param {PlaylistId} id @returns {Draft}
 */
export function toggleFirst(d, id) {
  if (holds(d.first, id)) return { ...d, first: without(d.first, id) };
  const chosen = d.mode === "only" && !holds(d.chosen, id) ? [...d.chosen, id] : d.chosen;
  return { ...d, first: [...d.first, id], chosen };
}

/** Whether the playlist is imported under the draft. @param {Draft} d @param {PlaylistId} id */
export const isChosen = (d, id) => d.mode === "all" || holds(d.chosen, id);

/**
 * The `Selection` of `StartRekordbox`: `{ all: { first } }` or `{ only: ids }` (first ones first,
 * then the rest in the order they were chosen), the orphaned tracks, the kinds, the tracks left
 * out (`exclude`, sent only when there are some, as the node writes it), and whether the probable
 * tracks are checked too (`verify_probable`, sent only when they are).
 * @param {Draft} d
 * @returns {{ playlists: any, orphaned: "all" | "none", kinds: Kinds, exclude?: number[], verify_probable?: true }}
 */
export function buildSelection(d) {
  const only = [...d.first.filter((id) => holds(d.chosen, id)), ...d.chosen.filter((id) => !holds(d.first, id))];
  return {
    playlists: d.mode === "all" ? { all: { first: d.first } } : { only },
    orphaned: d.orphaned,
    kinds: { ...d.kinds },
    ...(d.exclude.length ? { exclude: [...d.exclude] } : {}),
    ...(d.verifyProbable ? { verify_probable: /** @type {true} */ (true) } : {}),
  };
}

/** Why Start cannot be pressed, or null when it can. @param {Draft} d @param {Summary} s */
export function cannotStart(d, s) {
  if (d.mode === "only" && d.chosen.length === 0 && (d.orphaned === "none" || s.orphaned === 0)) return "Choose a playlist, or the tracks in no playlist.";
  return null;
}

/** What the import of the draft takes, in a line. @param {Draft} d @param {Summary} s */
export function draftLine(d, s) {
  const lists = d.mode === "all" ? `All ${plural(s.playlists, "playlist")}` : plural(d.chosen.length, "chosen playlist");
  const first = d.first.length ? `, ${d.first.map(playlistName).join(", ")} first` : "";
  const orphans = s.orphaned ? (d.orphaned === "all" ? `; ${plural(s.orphaned, "track")} in no playlist` : "; not the tracks in no playlist") : "";
  const kinds = KINDS.filter(([k]) => d.kinds[k]).map(([, label]) => label.toLowerCase());
  const excluded = d.exclude.length ? `; ${d.exclude.length} excluded` : "";
  const checked = d.verifyProbable ? "; tracks probably in the library checked too" : "";
  return `${lists}${first}${orphans}${excluded}${checked}. BPM, key and grid` + (kinds.length ? `, ${kinds.join(", ")}` : "") + ".";
}

// ---- refusals ---------------------------------------------------------------------------------------

/**
 * What a refusal of a rekordbox request means for the page, from the typed refusal the node sent
 * (`e.detail.error`): `replan` (the plan is gone or not this one: offer "Plan again"), `message`
 * (said as it is, nothing to retry), or `other` (the drives page's usual handling: busy, gone,
 * unreachable). Never a success.
 * @param {any} e a HostRequestError
 * @returns {{ kind: "replan", text: string } | { kind: "message", text: string } | { kind: "other" }}
 */
export function rekordboxRefusal(e) {
  const d = e && isObject(e.detail) ? e.detail : {};
  switch (d.error) {
    case "no_plan":
      return { kind: "replan", text: "The plan is gone (the stick was ejected, or the plan was cancelled). Plan again." };
    case "stale":
      return { kind: "replan", text: "This plan is out of date" + (typeof d.message === "string" && d.message ? ` (${d.message})` : "") + ". Plan again." };
    case "not_rekordbox":
      return { kind: "replan", text: "The plan that waits is a music import, not a rekordbox plan. Plan the stick again." };
    case "unknown_playlist":
      return { kind: "message", text: `The plan has no playlist ${playlistName(Array.isArray(d.id) ? d.id : [])}. Take it out of the selection.` };
    case "unsupported":
      return { kind: "message", text: `This node cannot ${typeof d.what === "string" ? d.what : "do that"} yet. Update the node.` };
    case "not_ready":
      return { kind: "message", text: "The plan is not ready yet. Wait for it, then try again." };
    default:
      return { kind: "other" };
  }
}

// ---- the running job --------------------------------------------------------------------------------

/** What the card says once every file is sent. */
export const REMOVE_NOW = "You can remove the stick now. Conversions and facts go on without it.";

/**
 * How far a running rekordbox job is (`progress` as the node fills it from the job's counts: files
 * are tracks). The words of its counts are the node's first line.
 * @param {Record<string, any>} job a `UsbImportStatus`
 */
export function runningView(job) {
  const p = isObject(job.progress) ? job.progress : {};
  const done = count(p.files_done);
  const total = count(p.files_total);
  return { detail: total ? `Importing ${done} of ${total}` : "Importing", progress: total ? Math.min(1, done / total) : undefined };
}

/** The tracks a rekordbox job broke, with the node's reason. @param {Record<string, any>} job a `UsbImportStatus` */
export const failuresOf = (job) => (Array.isArray(job.failures) ? job.failures : []).filter(isObject).map((f) => `${f.name}: ${f.reason}`);
