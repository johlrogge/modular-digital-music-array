// The Bin (ADR-033, ADR-055), on utsikt (ADR-068): one page for the three kinds, tracks, playlists
// and recordings, each its own section with its rows, Restore and Purge, and one Empty bin for all of
// them. A state, a pure update, a pure view; the requests, the confirms, the import follow and the
// toasts are effects, as data, and `binPage` runs them. Everything decided or said is in binLogic.js.
// Restore of a playlist answers 409 when its name is taken: the row then asks "Restore as…" with a
// field of its own (the console never suggests a name); Enter sends it, Esc cancels. Purge and Empty
// bin cannot be undone, so they confirm. The Recordings section needs the recordings source: when the
// node's sources do not include one, it says "Not running" and has nothing to empty; a list that fails
// to read is a failure like any other kind's, and it blocks Empty bin. playlist.js uses
// `restoreRequest` for the Undo of a playlist deleted from its page.
import { start, type Step } from "./ui/app.js";
import { type HostDocument, type HostElement, renderer } from "./ui/reconcile.js";
import { type Frames } from "./ui/frame.js";
import { pageFrames } from "./pageFrames.js";
import { type View, viewsOf } from "./ui/view.js";
import { api, confirmDlg, enc, loadPlaylists, NAME_HINT, NAME_PATTERN, reportFault, route, toast } from "./core.js";
import { type Failure, isGone, reason } from "./errors.js";
import { attempt, confirmText, restoreRefused, runRestore } from "./destructive.js";
import type { Env } from "./poll.js";
import { ago, formatBytes, plural } from "./format.js";
import { pageHead, reloadAfterBin } from "./lists.js";
import { failedNote, iconButton, loadingNote, note, sectionHead, sleeve, titleCell } from "./listViews.js";
import {
  type BinnedTrack,
  emptyConfirm,
  emptyKinds,
  emptyPlan,
  emptySummary,
  KINDS,
  NO_SOURCE_ANSWER,
  recordingsAbsent,
  recordingsSource,
  type SectionState,
  sourceAbsent,
  TRACK_OWN,
  TRACK_REFUSALS,
  trackBinSub,
  trackLabel,
  trackPurgeText,
  trackPurgeTitle,
} from "./binLogic.js";
import {
  BIN_REFUSALS,
  binSub,
  EMPTY_BIN,
  followJobView,
  importView,
  purgeText,
  RECORDING_RESTORE_OWN,
  RESTORE_REFUSED,
  titleOf,
} from "./recordingsLogic.js";
import type { ApiRecording, RestoreAnswer } from "../../types/api.d.ts";

/* ------------------------------------------------------------ the playlist restore, for playlist.js too */

/** The sentences of the restore request's own failures, by status. */
export const PLAYLIST_RESTORE_OWN = { 404: "That playlist is no longer in the bin" };

/** Restore the binned playlist `id`, under `as` when given: the library's answer ({ name }). A failure throws. */
const restoreCall = (id: string, as?: string): Promise<{ name: string }> =>
  api("/api/bin/" + enc(id) + "/restore", { method: "POST", body: { as } });

/** `restoreCall`, then the playlists read again: the Undo of playlist.js. */
export async function restoreRequest(id: string, as?: string): Promise<{ name: string }> {
  const done = await restoreCall(id, as);
  await loadPlaylists();
  return done;
}

/* ------------------------------------------------------------ the state */

/** A row of GET /api/bin. */
export interface BinnedPlaylist {
  readonly id: string;
  readonly name: string;
  readonly binned_at_ms: number;
  readonly entry_count: number;
}

export type Kind = (typeof KINDS)[number];

/** What each kind's list holds. */
interface Lists {
  readonly tracks: BinnedTrack;
  readonly playlists: BinnedPlaylist;
  readonly recordings: ApiRecording;
}

export type Section<T> =
  | { readonly kind: "loading" }
  | { readonly kind: "failed"; readonly why: string }
  | { readonly kind: "absent"; readonly note: readonly [string, string] }
  | { readonly kind: "ready"; readonly list: readonly T[] };

type Sections = { readonly [K in Kind]: Section<Lists[K]> };

/** The "Restore as…" field of a playlist row. */
export interface Asking {
  readonly text: string;
  readonly sending: boolean;
  /** How often Restore sent the focus back to it: a new key draws it anew, with the focus. */
  readonly back: number;
}

export interface State {
  readonly sections: Sections;
  /** Each kind's newest read: an answer of an older one is dropped. */
  readonly reads: { readonly [K in Kind]: number };
  /** When the lists were last read, for "5 min ago". */
  readonly now: number;
  /** The rows with a request out, by `rowKey`. */
  readonly busy: readonly string[];
  /** The playlists asking for another name, by id. */
  readonly asking: Readonly<Record<string, Asking>>;
  /** The Restore that a cancelled field gives the focus back to, and how often it did. */
  readonly back: { readonly id: string; readonly n: number } | null;
  /** What each recording's restore last said, by id. */
  readonly says: Readonly<Record<string, string>>;
  /** The recordings whose cover failed to load. */
  readonly broken: readonly string[];
  /** Whether Empty bin is out. */
  readonly emptying: boolean;
}

/** A row's identity, for `busy`. */
const rowKey = (kind: Kind, id: string) => kind + ":" + id;

/** A row's id: a track's hash, else its id. */
const idOf = (kind: Kind, row: BinnedTrack | BinnedPlaylist | ApiRecording): string =>
  kind === "tracks" ? (row as BinnedTrack).hash : (row as BinnedPlaylist | ApiRecording).id;

export type Action =
  | { type: "read"; kind: Kind; at: number; list: readonly unknown[]; now: number }
  | { type: "readFailed"; kind: Kind; at: number; why: string; absent: readonly [string, string] | null }
  | { type: "retried"; kind: Kind }
  | { type: "restorePressed"; kind: Kind; id: string }
  | { type: "purgePressed"; kind: Kind; id: string }
  | { type: "purgeConfirmed"; kind: Kind; id: string } // the confirm was answered OK
  /** A request of the row is over; `reload` reads its section again. */
  | { type: "acted"; kind: Kind; id: string; reload: boolean }
  | { type: "taken"; id: string } // the playlist's name is taken: ask for another
  | { type: "askTyped"; id: string; text: string }
  | { type: "askSent"; id: string }
  | { type: "askAnswered"; id: string; restored: boolean }
  | { type: "askCancelled"; id: string } // Esc
  | { type: "askLeft"; id: string } // the field lost the focus
  /** How a recording's restore stands; `running` while its import job goes on. */
  | { type: "restoring"; id: string; text: string; running: boolean }
  | { type: "coverFailed"; id: string }
  | { type: "emptyPressed" }
  | { type: "emptyConfirmed"; kinds: readonly Kind[] }
  | { type: "emptied" };

export type Effect =
  | { type: "load"; kind: Kind; at: number }
  | { type: "confirm"; title: string; text: string; ok: string; yes: Action }
  | { type: "restoreTrack"; row: BinnedTrack }
  | { type: "restorePlaylist"; row: BinnedPlaylist }
  | { type: "restoreAs"; id: string; name: string }
  | { type: "restoreRecording"; row: ApiRecording }
  | { type: "purge"; kind: Kind; row: BinnedTrack | BinnedPlaylist | ApiRecording }
  | { type: "empty"; kinds: readonly Kind[] }
  | { type: "say"; text: string }
  /** After the draw, the heading takes the focus if the page lost it (a row that had it went). */
  | { type: "refocus" };

/** The page as it opens: every section loading. */
export function initial(): Step<State, Effect> {
  return {
    state: {
      sections: { tracks: { kind: "loading" }, playlists: { kind: "loading" }, recordings: { kind: "loading" } },
      reads: { tracks: 0, playlists: 0, recordings: 0 },
      now: 0,
      busy: [],
      asking: {},
      back: null,
      says: {},
      broken: [],
      emptying: false,
    },
    effects: KINDS.map((kind) => ({ type: "load", kind, at: 0 })),
  };
}

/** Read `kind` again: the rows that are shown stay until the answer, else Loading shows. */
function reload(state: State, kind: Kind): Step<State, Effect> {
  const at = state.reads[kind] + 1;
  const section = state.sections[kind].kind === "ready" ? state.sections[kind] : { kind: "loading" as const };
  return {
    state: { ...state, reads: { ...state.reads, [kind]: at }, sections: { ...state.sections, [kind]: section } },
    effects: [{ type: "load", kind, at }],
  };
}

/** The rows `kind` shows. */
const listOf = <K extends Kind>(state: State, kind: K): readonly Lists[K][] => {
  const s = state.sections[kind] as Section<Lists[K]>;
  return s.kind === "ready" ? s.list : [];
};

const rowOf = <K extends Kind>(state: State, kind: K, id: string): Lists[K] | undefined =>
  listOf(state, kind).find((r) => idOf(kind, r) === id);

/** What each section last said, as binLogic's emptyPlan reads it. */
function planStates(state: State): Record<Kind, SectionState> {
  const of = (s: Section<unknown>): SectionState =>
    s.kind === "ready" ? { list: [...s.list] } : s.kind === "absent" ? { absent: true } : s.kind === "failed" ? { failed: true } : undefined;
  return { tracks: of(state.sections.tracks), playlists: of(state.sections.playlists), recordings: of(state.sections.recordings) };
}

/** What Empty bin does now: binLogic's plan. */
const planOf = (state: State) => emptyPlan(planStates(state));

/** Whether a row's buttons give nothing: its own request is out, or Empty bin is. */
const heldRow = (state: State, kind: Kind, id: string) => state.emptying || state.busy.includes(rowKey(kind, id));

/** The confirm before a purge. */
function purgeAsk(kind: Kind, row: BinnedTrack | BinnedPlaylist | ApiRecording): { title: string; text: string } {
  if (kind === "tracks") return { title: trackPurgeTitle(row as BinnedTrack), text: trackPurgeText(row as BinnedTrack) };
  if (kind === "playlists") return { title: "Purge “" + (row as BinnedPlaylist).name + "”?", text: confirmText("the playlist") };
  return { title: "Purge “" + titleOf(row as ApiRecording) + "”?", text: confirmText("the recording's audio") };
}

/** The sentence for a restore whose name is taken, said once for every place that asks for another name. */
const taken = (name: string) => "There is already a playlist called “" + name + "”. Type another name.";

const without = <T>(record: Readonly<Record<string, T>>, id: string): Record<string, T> => {
  const { [id]: _, ...rest } = record;
  return rest;
};

export function update(state: State, action: Action): Step<State, Effect> {
  const stay = { state, effects: [] };
  const free = (kind: Kind, id: string) => !heldRow(state, kind, id);
  const hold = (kind: Kind, id: string, effect: Effect): Step<State, Effect> => ({
    state: { ...state, busy: [...state.busy, rowKey(kind, id)] },
    effects: [effect],
  });
  const release = (kind: Kind, id: string) => state.busy.filter((k) => k !== rowKey(kind, id));
  switch (action.type) {
    case "read": {
      if (action.at !== state.reads[action.kind]) return stay;
      const section = { kind: "ready" as const, list: action.list };
      const says = action.kind === "recordings"
        ? Object.fromEntries(Object.entries(state.says).filter(([id]) => action.list.some((r) => (r as ApiRecording).id === id)))
        : state.says;
      // A row that went may have had the focus: utsikt gives it to a neighbour, and when there is none,
      // or the focus was already lost (a browser drops it from a button it disables), the heading takes it.
      const before = listOf(state, action.kind).map((r) => idOf(action.kind, r));
      const after = new Set(action.list.map((r) => idOf(action.kind, r as BinnedTrack | BinnedPlaylist | ApiRecording)));
      const effects: Effect[] = before.some((id) => !after.has(id)) ? [{ type: "refocus" }] : [];
      return { state: { ...state, sections: { ...state.sections, [action.kind]: section }, now: action.now, says }, effects };
    }
    case "readFailed": {
      if (action.at !== state.reads[action.kind]) return stay;
      const section = action.absent ? { kind: "absent" as const, note: action.absent } : { kind: "failed" as const, why: action.why };
      return { state: { ...state, sections: { ...state.sections, [action.kind]: section } }, effects: [] };
    }
    case "retried":
      return state.sections[action.kind].kind === "failed" ? reload(state, action.kind) : stay;
    case "restorePressed": {
      const { kind, id } = action;
      if (!free(kind, id)) return stay;
      if (kind === "tracks") {
        const row = rowOf(state, "tracks", id);
        return row ? hold(kind, id, { type: "restoreTrack", row }) : stay;
      }
      if (kind === "playlists") {
        const row = rowOf(state, "playlists", id);
        if (!row) return stay;
        // Pressed again while it asks: the field is where the name goes, and it gets the focus back.
        const ask = state.asking[id];
        if (ask) return { state: { ...state, asking: { ...state.asking, [id]: { ...ask, back: ask.back + 1 } } }, effects: [] };
        return hold(kind, id, { type: "restorePlaylist", row });
      }
      const row = rowOf(state, "recordings", id);
      return row ? hold(kind, id, { type: "restoreRecording", row }) : stay;
    }
    case "purgePressed": {
      const { kind, id } = action;
      const row = rowOf(state, kind, id);
      if (!row || !free(kind, id)) return stay;
      return { state, effects: [{ type: "confirm", ...purgeAsk(kind, row), ok: "Purge", yes: { type: "purgeConfirmed", kind, id } }] };
    }
    case "purgeConfirmed": {
      // The page behind the confirm can start another action on the row meanwhile.
      const { kind, id } = action;
      const row = rowOf(state, kind, id);
      if (!row) return stay; // a reload took it out of the bin: nothing is left to purge
      if (free(kind, id)) return hold(kind, id, { type: "purge", kind, row });
      const why = state.emptying ? "the bin is being emptied" : "it is already being restored or purged";
      return { state, effects: [{ type: "say", text: "Couldn't purge: " + why }] };
    }
    case "acted": {
      const next = { ...state, busy: release(action.kind, action.id) };
      return action.reload ? reload(next, action.kind) : { state: next, effects: [] };
    }
    case "taken":
      return {
        state: { ...state, busy: release("playlists", action.id), asking: { ...state.asking, [action.id]: { text: "", sending: false, back: 0 } } },
        effects: [],
      };
    case "askTyped": {
      const ask = state.asking[action.id];
      if (!ask) return stay;
      return { state: { ...state, asking: { ...state.asking, [action.id]: { ...ask, text: action.text } } }, effects: [] };
    }
    case "askSent": {
      const ask = state.asking[action.id];
      const name = ask?.text.trim() ?? "";
      if (!ask || ask.sending || !name || !free("playlists", action.id)) return stay;
      return {
        state: {
          ...state,
          busy: [...state.busy, rowKey("playlists", action.id)],
          asking: { ...state.asking, [action.id]: { ...ask, sending: true } },
        },
        effects: [{ type: "restoreAs", id: action.id, name }],
      };
    }
    case "askAnswered": {
      const ask = state.asking[action.id];
      if (!ask) return stay;
      const busy = release("playlists", action.id);
      if (!action.restored) {
        return { state: { ...state, busy, asking: { ...state.asking, [action.id]: { ...ask, sending: false } } }, effects: [] };
      }
      return reload({ ...state, busy, asking: without(state.asking, action.id) }, "playlists");
    }
    case "askCancelled": {
      const ask = state.asking[action.id];
      if (!ask || ask.sending) return stay;
      const n = state.back ? state.back.n + 1 : 1;
      return { state: { ...state, asking: without(state.asking, action.id), back: { id: action.id, n } }, effects: [] };
    }
    case "askLeft": {
      // Leaving the field empty cancels it, without taking the focus back.
      const ask = state.asking[action.id];
      if (!ask || ask.sending || ask.text) return stay;
      return { state: { ...state, asking: without(state.asking, action.id) }, effects: [] };
    }
    case "restoring": {
      const says = { ...state.says, [action.id]: action.text };
      const busy = action.running ? state.busy : release("recordings", action.id);
      return { state: { ...state, says, busy }, effects: [] };
    }
    case "coverFailed":
      return state.broken.includes(action.id) ? stay : { state: { ...state, broken: [...state.broken, action.id] }, effects: [] };
    case "emptyPressed": {
      // The plan as it is when asked: the same one is confirmed and then run, whatever the sections redraw to meanwhile.
      const plan = planOf(state);
      if (state.emptying || state.busy.length || !plan.ready || !plan.kinds.length) return stay;
      const { title, text } = emptyConfirm(plan.counts);
      return { state, effects: [{ type: "confirm", title, text, ok: "Empty bin", yes: { type: "emptyConfirmed", kinds: plan.kinds } }] };
    }
    case "emptyConfirmed":
      if (state.emptying) return stay;
      if (state.busy.length) return { state, effects: [{ type: "say", text: "Couldn't empty the bin: a restore or purge is still running" }] };
      return { state: { ...state, emptying: true }, effects: [{ type: "empty", kinds: action.kinds }] };
    case "emptied":
      if (!state.emptying) return stay;
      return KINDS.reduce<Step<State, Effect>>((step, kind) => {
        const next = reload(step.state, kind);
        return { state: next.state, effects: [...step.effects, ...next.effects] };
      }, { state: { ...state, emptying: false }, effects: [] });
  }
}

/* ------------------------------------------------------------ the view */

const v = viewsOf<Action>();

const TITLES: Record<Kind, string> = { tracks: "Tracks", playlists: "Playlists", recordings: "Recordings" };

const TRACK_NOTE = ["No tracks in the bin", "Tracks you move to the bin wait here until you purge them."] as const;

/** What the playlist bin shows when it is empty ([title, text]). */
const PLAYLIST_BIN_NOTE = ["No playlists in the bin", "Playlists you delete wait here until you purge them."] as const;

const NOTES: Record<Kind, readonly [string, string]> = {
  tracks: TRACK_NOTE,
  playlists: PLAYLIST_BIN_NOTE,
  recordings: EMPTY_BIN as unknown as readonly [string, string],
};

/** Restore and Purge, labelled with the row's name. */
function buttons(state: State, kind: Kind, id: string, name: string, restore: Partial<{ key: string; expanded: boolean; focus: boolean }> = {}): View<Action> {
  const held = heldRow(state, kind, id);
  return v(
    "div",
    { class: "btn-row" },
    iconButton<Action>("undo", "Restore", "", { type: "restorePressed", kind, id }, { held, aria: "Restore “" + name + "”", ...restore }),
    iconButton<Action>("trash", "Purge", "danger", { type: "purgePressed", kind, id }, { held, aria: "Purge “" + name + "”" }),
  );
}

function trackRow(state: State, row: BinnedTrack): View<Action> {
  const label = trackLabel(row);
  return v(
    "div",
    { key: row.hash, class: "bin-row" },
    titleCell(row.title || label, trackBinSub(row, state.now), { keepSmall: true }),
    buttons(state, "tracks", row.hash, label),
  );
}

/** The "Restore as…" field: Enter sends it, Esc cancels it, and leaving it empty does too. */
function askField(id: string, ask: Asking): View<Action> {
  return v(
    "form",
    { key: "ask-" + ask.back, on: { submit: { type: "askSent", id } } },
    v("input", {
      class: "newpl",
      type: "text",
      name: "as",
      value: ask.text,
      placeholder: "Restore as…",
      title: NAME_HINT,
      pattern: NAME_PATTERN,
      "aria-label": "Restore as",
      autocomplete: "off",
      spellcheck: "false",
      focus: "on-create",
      on: {
        input: (e) => ({ type: "askTyped", id, text: e.currentTarget.value }),
        keydown: (e) => (e.key === "Escape" ? { type: "askCancelled", id } : null),
        blur: { type: "askLeft", id },
      },
    }),
  );
}

function playlistRow(state: State, row: BinnedPlaylist): View<Action> {
  const ask = state.asking[row.id];
  // A cancelled field gives the focus back to its Restore: a new key draws it anew, with the focus.
  const back = state.back?.id === row.id ? state.back.n : 0;
  return v(
    "div",
    { key: row.id, class: "bin-row" },
    titleCell(row.name, ago(row.binned_at_ms, state.now) + " · " + plural(row.entry_count, "song"), { keepSmall: true }),
    buttons(state, "playlists", row.id, row.name, { key: "restore-" + back, expanded: !!ask, focus: back > 0 }),
    v("div", { class: "bin-ask" }, ask ? askField(row.id, ask) : null),
  );
}

function recordingRow(state: State, rec: ApiRecording): View<Action> {
  const title = titleOf(rec);
  const cover = rec.cover_url && !state.broken.includes(rec.id) ? { src: rec.cover_url, failed: { type: "coverFailed" as const, id: rec.id } } : null;
  return v(
    "div",
    { key: rec.id, class: "bin-row rec-row" },
    sleeve<Action>(title, cover),
    titleCell(title, binSub(rec), { keepSmall: true }),
    buttons(state, "recordings", rec.id, title),
    v("div", { class: "rec-panel idle-note", role: "status" }, state.says[rec.id] ?? ""),
  );
}

function rowsOf(state: State, kind: Kind): View<Action>[] {
  if (kind === "tracks") return listOf(state, "tracks").map((r) => trackRow(state, r));
  if (kind === "playlists") return listOf(state, "playlists").map((r) => playlistRow(state, r));
  return listOf(state, "recordings").map((r) => recordingRow(state, r));
}

function sectionView(state: State, kind: Kind): View<Action>[] {
  const s = state.sections[kind];
  const title = TITLES[kind];
  switch (s.kind) {
    case "loading":
      return [loadingNote()];
    case "failed":
      return [sectionHead<Action>(title, null, { spaced: true }), ...failedNote<Action>("Couldn't load " + title.toLowerCase(), s.why, { type: "retried", kind })];
    case "absent":
      return [sectionHead<Action>(title, null, { spaced: true }), note<Action>(...s.note)];
    case "ready":
      return [
        sectionHead<Action>(title, s.list.length, { spaced: true }),
        s.list.length ? v("div", { class: "list" }, rowsOf(state, kind)) : note<Action>(...NOTES[kind]),
      ];
  }
}

export function view(state: State): View<Action>[] {
  // Empty bin shows once every section has been read and something is in the bin; a kind that failed to list blocks it.
  const plan = planOf(state);
  return [
    v(
      "div",
      { class: "btn-row bin-bar" },
      plan.ready && plan.kinds.length
        ? iconButton<Action>("trash", "Empty bin", "danger", { type: "emptyPressed" }, { held: state.emptying || state.busy.length > 0 })
        : null,
    ),
    v("div", {}, KINDS.map((kind) => v("div", { key: kind }, sectionView(state, kind)))),
  ];
}

/* ------------------------------------------------------------ the effects */

/** What the page needs from around it, so that tests can supply it. */
export interface World {
  readonly doc: HostDocument;
  /** The page's frame queue (pageFrames.ts): the renderer's frames, and when the app draws. */
  readonly frames: Frames;
  /** A toast. */
  readonly say: (text: string) => void;
  /** Gets what an update, view or draw threw. */
  readonly report: (error: unknown) => void;
  /** Asks `title` with `text`, and calls `yes` on `ok`: core.js's confirmDlg. */
  readonly confirm: (title: string, text: string, ok: string, yes: () => unknown) => unknown;
  /** Reads the catalogue and the playlists again, after a track came out of the bin or went. */
  readonly library: () => Promise<unknown>;
  /** Reads the playlists again. */
  readonly playlists: () => Promise<unknown>;
  /** The clock "5 min ago" is read on; Date.now when not given. */
  readonly now?: () => number;
  /** Timers for following an import; the browser's when not given. */
  readonly env?: Env;
  /** The page's h1, outside the app: the focus goes there when a row that had it went and nothing else took it. */
  readonly heading: { focus(): void };
  /** What has the focus when nothing does (the browser's body), besides null. */
  readonly page: unknown;
}

/** What a section says when the node answered its list with something that is not one. */
const NOT_A_LIST = "The node's answer is not a list.";

/** What a restore says that runs on the node with no address to follow it at. */
const NO_JOB_URL = "Couldn't follow the restore: the node did not say where it runs. Check the bin again in a while.";

/** A binned track's address under the track bin routes. */
const trackAt = (hash: string, sub?: string) => "/api/bin/tracks/" + enc(hash) + (sub ? "/" + sub : "");
const RECORDINGS = "/api/recordings";

/** What emptying each kind asks of the node. */
const EMPTY: Record<Kind, () => Promise<unknown>> = {
  tracks: () => api("/api/bin/tracks", { method: "DELETE" }),
  playlists: () => api("/api/bin", { method: "DELETE" }),
  recordings: () => api(RECORDINGS + "/bin?confirm=true", { method: "DELETE" }),
};

/** The recordings list, once the node's sources say there is a recordings source (the registry, not a guess from an error). */
async function loadRecordings(): Promise<unknown> {
  // fresh: ask the gateway, not the cache, so a source that has just started or stopped is seen as it is
  const source = recordingsSource(await api("/api/sources?fresh=1"));
  if (source === "absent") throw sourceAbsent();
  if (source === "unknown") throw new Error(NO_SOURCE_ANSWER); // a failure: it blocks Empty bin
  return api(RECORDINGS + "/bin");
}

const LOADS: Record<Kind, () => Promise<unknown>> = {
  tracks: () => api("/api/bin/tracks"),
  playlists: () => api("/api/bin"),
  recordings: loadRecordings,
};

/** The purge request of each kind, with how its answer and refusals are said. */
function purging(kind: Kind, row: BinnedTrack | BinnedPlaylist | ApiRecording) {
  if (kind === "tracks") {
    const t = row as BinnedTrack;
    return {
      perform: () => api(trackAt(t.hash), { method: "DELETE" }),
      done: (a: { freed: number }) => "Purged “" + trackLabel(t) + "”: freed " + formatBytes(a.freed),
      reasons: TRACK_REFUSALS,
      own: TRACK_OWN,
    };
  }
  if (kind === "playlists") return { perform: () => api("/api/bin/" + enc((row as BinnedPlaylist).id), { method: "DELETE" }), ignore: isGone };
  const r = row as ApiRecording;
  return {
    perform: () => api(RECORDINGS + "/bin/" + enc(r.id) + "?confirm=true", { method: "DELETE" }),
    done: purgeText,
    reasons: BIN_REFUSALS,
    ignore: isGone,
  };
}

/**
 * Runs the page on `body`, until the returned function is called: then the import follows stop,
 * and an answer or a confirm that comes later does nothing.
 */
export function binPage(body: HostElement, world: World): () => void {
  let gone = false;
  const stops: (() => void)[] = [];
  const now = world.now ?? Date.now;
  start({ init: initial(), update, view }, {
    mount: (dispatch) => renderer(body, world.doc, (action) => gone || dispatch(action), { frames: world.frames }),
    schedule: world.frames.draw,
    report: world.report,
    run(effect, dispatch) {
      const act = (action: Action) => gone || dispatch(action);
      const fail = (error: unknown) => world.report(error);
      switch (effect.type) {
        case "load": {
          const { kind, at } = effect;
          LOADS[kind]().then(
            (list) =>
              act(
                Array.isArray(list)
                  ? { type: "read", kind, at, list, now: now() }
                  // never read as an empty bin: Empty bin would count it as nothing
                  : { type: "readFailed", kind, at, why: NOT_A_LIST, absent: null },
              ),
            (error) => act({ type: "readFailed", kind, at, why: reason(error as Failure), absent: kind === "recordings" ? recordingsAbsent(error) : null }),
          ).catch(fail);
          break;
        }
        case "confirm": {
          const { yes } = effect;
          world.confirm(effect.title, effect.text, effect.ok, () => act(yes));
          break;
        }
        case "restoreTrack": {
          const { row } = effect;
          const id = row.hash;
          (async () => {
            const out = await runRestore(() => api(trackAt(id, "restore"), { method: "POST" }), { reasons: TRACK_REFUSALS, own: TRACK_OWN });
            if (out.kind !== "restored") {
              world.say(out.kind === "taken" ? restoreRefused("track") : out.text);
              return act({ type: "acted", kind: "tracks", id, reload: false });
            }
            world.say("Restored “" + trackLabel(row) + "”");
            try {
              await world.library();
            } finally {
              act({ type: "acted", kind: "tracks", id, reload: true });
            }
          })().catch(fail);
          break;
        }
        case "restorePlaylist": {
          const { row } = effect;
          (async () => {
            const out = await runRestore(() => restoreCall(row.id), { own: PLAYLIST_RESTORE_OWN });
            if (out.kind === "taken") {
              world.say(taken(row.name));
              return act({ type: "taken", id: row.id });
            }
            if (out.kind !== "restored") {
              world.say(out.text);
              return act({ type: "acted", kind: "playlists", id: row.id, reload: false });
            }
            world.say("Restored “" + out.value.name + "”");
            try {
              await world.playlists();
            } finally {
              act({ type: "acted", kind: "playlists", id: row.id, reload: true });
            }
          })().catch(fail);
          break;
        }
        case "restoreAs": {
          const { id, name } = effect;
          (async () => {
            const out = await runRestore(() => restoreCall(id, name), { own: PLAYLIST_RESTORE_OWN });
            if (out.kind !== "restored") {
              world.say(out.kind === "taken" ? taken(name) : out.text);
              return act({ type: "askAnswered", id, restored: false });
            }
            world.say("Restored as “" + out.value.name + "”");
            try {
              await world.playlists();
            } finally {
              act({ type: "askAnswered", id, restored: true });
            }
          })().catch(fail);
          break;
        }
        case "restoreRecording": {
          const { row } = effect;
          const { id } = row;
          (async () => {
            const out = await runRestore(() => api(RECORDINGS + "/" + enc(id) + "/restore", { method: "POST" }), {
              reasons: BIN_REFUSALS,
              own: RECORDING_RESTORE_OWN,
            });
            if (out.kind !== "restored") {
              world.say(out.kind === "taken" ? RESTORE_REFUSED : out.text);
              return act({ type: "acted", kind: "recordings", id, reload: false });
            }
            const answer = out.value as RestoreAnswer;
            const restored = () => {
              world.say("Restored “" + titleOf(answer) + "”");
              act({ type: "acted", kind: "recordings", id, reload: true });
            };
            if (!answer.restoring) return restored();
            // The audio is copied back from the card: the row says how the import goes, and is held while it runs.
            const first = importView(answer.import);
            act({ type: "restoring", id, text: first.text, running: first.kind === "progress" });
            if (first.kind !== "progress") return;
            const url = answer.import_url;
            if (!url) {
              world.say(NO_JOB_URL);
              return act({ type: "restoring", id, text: first.text, running: false });
            }
            const follower = followJobView({
              fetch: () => api(url),
              read: importView,
              what: "restore",
              show: (view: { kind: string; text: string }) => act({ type: "restoring", id, text: view.text, running: view.kind === "progress" }),
              onDone: restored,
              env: world.env ?? null,
            });
            stops.push(follower.stop);
          })().catch(fail);
          break;
        }
        case "purge": {
          const { kind, row } = effect;
          const id = idOf(kind, row);
          attempt({
            toast: world.say,
            failWhat: "purge",
            ...purging(kind, row),
            after: async () => {
              try {
                // A purged track is unavailable in the playlists that name it.
                if (kind === "tracks") await world.playlists();
              } finally {
                act({ type: "acted", kind, id, reload: true });
              }
            },
          }).catch(fail);
          break;
        }
        case "empty":
          attempt({
            toast: world.say,
            perform: async () => emptySummary(await emptyKinds([...effect.kinds], EMPTY)),
            done: (summary: { text: string }) => summary.text,
            failWhat: "empty the bin",
            after: async () => {
              try {
                await world.library();
              } finally {
                // whatever the reload did, the button comes back and the sections are read again
                act({ type: "emptied" });
              }
            },
          }).catch(fail);
          break;
        case "say":
          world.say(effect.text);
          break;
        case "refocus":
          // Queued after the draw that start() queued before running the effects.
          world.frames.draw(() => {
            const active = world.doc.activeElement;
            if (!gone && (active === null || active === world.page)) world.heading.focus();
          });
          break;
      }
    },
  });
  return () => {
    gone = true;
    stops.splice(0).forEach((stop) => stop());
  };
}

/** The Bin page; the router calls what it returns when the page is left. */
function viewBin(root: HTMLElement): () => void {
  const heading = pageHead(root, { href: "#/library", text: "Library" }, "Bin").querySelector("h1")!;
  const body = document.createElement("div");
  root.append(body);
  return binPage(body, {
    doc: document,
    frames: pageFrames,
    say: toast,
    report: reportFault,
    confirm: confirmDlg,
    library: reloadAfterBin,
    playlists: loadPlaylists,
    heading,
    page: document.body,
  });
}

/** Register the Bin page. app.js calls it. */
export function init(): void {
  route("bin", viewBin, { nav: "bin" });
}
