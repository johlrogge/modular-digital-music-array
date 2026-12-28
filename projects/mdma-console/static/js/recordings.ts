// Recordings (#174), on utsikt (ADR-068, ADR-073, #262 S5.6): the recorder imports with their cover and
// metadata. The page is a stack of parts: the head, the `recordings.top` panels extensions bring (host v1
// DOM, ADR-049), and one root: the captures still being saved, then the list. A row has Play (on the node,
// ADR-065), Edit (title, artist, genre, description, cover), Export (pick a preset, follow the render,
// download) and Delete (into the bin, with Undo); the Bin page (bin.ts) restores and purges. A state, a pure
// update, a pure view; the requests, the watch on the saves and the export follows are effects, as data.
// Everything decided or said is in recordingsLogic.js.
import type { Step } from "./ui/app.js";
import { type View, viewsOf } from "./ui/view.js";
import type { HostElement } from "./ui/reconcile.js";
import { classed, mountPage, mountRoot, type Part, type Root, type RootWorld } from "./pageRoots.js";
import { fixedPart } from "./pageHead.js";
import { pageWorld } from "./pageFrames.js";
import { actions, api, enc } from "./core.js";
import { callOr } from "./calls.js";
import { type Say, toast } from "./toast.js";
import { route } from "./router.js";
import { type Failure, failure, reason } from "./errors.js";
import { binWithUndo } from "./destructive.js";
import { type Env, followJob, lifetime } from "./poll.js";
import { mountPanels } from "./extensionsUi.js";
import { disabledWhen, failedNote, glyph, iconButton, linkButton, loadingNote, note, sectionHead, segmentedView, sleeve, titleCell, topbar } from "./listViews.js";
import {
  BIN_REFUSALS,
  chooseLevel,
  choosePreset,
  clearedText,
  expectSession,
  exportStartText,
  exportView,
  followJobView,
  type JobView,
  LIST_POLL_MS,
  metadataPlan,
  NO_RECORDINGS,
  partLines,
  type PendingCapture,
  pendingIds,
  pendingResolved,
  pendingRow,
  pendingVerdict,
  RECORDING_RESTORE_OWN,
  RESTORE_REFUSED,
  SAVING_UNKNOWN,
  subLine,
  titleOf,
} from "./recordingsLogic.js";
import type { ApiRecording, ExportOptions, ExportStatus, RecordingMetadataBody } from "../../types/api.d.ts";

const BASE = "/api/recordings";
/** How many failed asks in a row lose the watch on the saves. */
const MAX_FAILS = 5;

/** A recording's address under the recordings routes. */
const at = (id: string, sub?: string) => BASE + "/" + enc(id) + (sub ? "/" + sub : "");

/**
 * A row's Play: the recording plays on the node (the mixer) as a held listen, over what plays, with Back
 * to it (ADR-065). To hear it on this device too, listen along (listen.js) follows the node.
 */
export const playOnNode = (rec: ApiRecording): unknown => actions.playRecording(rec.id, titleOf(rec));

/* ------------------------------------------------------------ the state */

/** The edit form's fields, as typed. */
export type Field = "title" | "artist" | "genre" | "description";
type Fields = Readonly<Record<Field, string>>;
const FIELDS: readonly Field[] = ["title", "artist", "genre", "description"];

/** What a row's panel shows: the edit form, or the export controls. */
export type Panel =
  | {
    readonly kind: "edit";
    readonly fields: Fields;
    /** Save is out. */
    readonly saving: boolean;
    /** How many covers were set: a new key draws the file field anew, with no file chosen. */
    readonly covers: number;
  }
  | {
    readonly kind: "export";
    readonly preset: string;
    readonly level: string;
    /** The level picked in Advanced: the level follows the preset until there is one. */
    readonly picked: string | null;
    readonly advanced: boolean;
    /** The start request is out. */
    readonly sending: boolean;
    /** The render's last line. */
    readonly job: JobView | null;
  };

/** The node's presets and levels, read once the first export panel opens. */
export type Options =
  | { readonly kind: "none" }
  | { readonly kind: "loading" }
  | { readonly kind: "failed"; readonly why: string }
  | { readonly kind: "ready"; readonly offered: ExportOptions };

export type Listing =
  | { readonly kind: "loading" }
  | { readonly kind: "failed"; readonly why: string }
  | { readonly kind: "ready"; readonly list: readonly ApiRecording[] };

export interface State {
  readonly listing: Listing;
  /** The newest read of the list: an answer of an older one is dropped. */
  readonly read: number;
  /** The captures being saved, or "lost" when the page could not ask. */
  readonly pending: readonly PendingCapture[] | "lost";
  /** The sessions shown as pending, and the one that has just ended (recordingsLogic expectSession). */
  readonly shown: readonly string[];
  /** Each open panel, by recording id. */
  readonly panels: Readonly<Record<string, Panel>>;
  readonly options: Options;
  /** The recordings whose cover failed to load. */
  readonly broken: readonly string[];
}

export type Action =
  | { type: "read"; at: number; list: readonly ApiRecording[] }
  | { type: "readFailed"; at: number; why: string }
  | { type: "retried" }
  /** The list is read again: a save became a recording, a delete or its Undo. */
  | { type: "reload" }
  | { type: "pending"; list: readonly PendingCapture[] }
  | { type: "pendingLost" }
  /** `recordings.top`'s `recordingEnded(session)`: watch the saves again. */
  | { type: "ended"; session?: string }
  | { type: "playPressed"; id: string }
  | { type: "deletePressed"; id: string }
  | { type: "editPressed"; id: string }
  | { type: "exportPressed"; id: string }
  | { type: "typed"; id: string; field: Field; text: string }
  | { type: "savePressed"; id: string }
  /** The node's answer to Save, or null when it failed (and said why). */
  | { type: "saved"; id: string; rec: ApiRecording | null }
  | { type: "coverPicked"; id: string; file: File | null }
  | { type: "coverSet"; id: string; rec: ApiRecording | null }
  | { type: "coverFailed"; id: string }
  | { type: "options"; offered: ExportOptions }
  | { type: "optionsFailed"; why: string }
  | { type: "presetPicked"; id: string; key: string }
  | { type: "levelPicked"; id: string; value: string }
  | { type: "advancedToggled"; id: string; open: boolean }
  | { type: "exportStartPressed"; id: string }
  | { type: "exportShown"; id: string; view: JobView };

export type Effect =
  | { type: "load"; at: number }
  /** Watch the saves (again): the runner stops the watch before. */
  | { type: "watch" }
  | { type: "play"; rec: ApiRecording }
  | { type: "delete"; rec: ApiRecording }
  | { type: "save"; id: string; body: RecordingMetadataBody; note: string | null }
  | { type: "cover"; id: string; file: File }
  | { type: "say"; text: string }
  | { type: "loadOptions" }
  | { type: "export"; id: string; preset: string; normalize: string }
  /** Stop following the exports of these recordings: their panel closed, or their row went. */
  | { type: "unfollow"; ids: readonly string[] };

/** The page as it opens: the list loading, and the saves under way watched. */
export function initial(): Step<State, Effect> {
  return {
    state: { listing: { kind: "loading" }, read: 0, pending: [], shown: [], panels: {}, options: { kind: "none" }, broken: [] },
    effects: [{ type: "load", at: 0 }, { type: "watch" }],
  };
}

const listOf = (state: State): readonly ApiRecording[] => (state.listing.kind === "ready" ? state.listing.list : []);
const recOf = (state: State, id: string) => listOf(state).find((r) => r.id === id);

const without = <T>(record: Readonly<Record<string, T>>, id: string): Record<string, T> => {
  const { [id]: _, ...rest } = record;
  return rest;
};

/** The ids of `panels` whose export is being followed, of those `gone` keeps. */
const exportsOf = (panels: Readonly<Record<string, Panel>>, gone: (id: string) => boolean): string[] =>
  Object.entries(panels).filter(([id, p]) => p.kind === "export" && gone(id)).map(([id]) => id);

/** The effect that stops following `ids`, when there are any. */
const unfollow = (ids: readonly string[]): Effect[] => (ids.length ? [{ type: "unfollow", ids }] : []);

/** Read the list again: the rows shown stay until the answer, else Loading shows. */
function reload(state: State): Step<State, Effect> {
  const read = state.read + 1;
  const listing = state.listing.kind === "ready" ? state.listing : { kind: "loading" as const };
  return { state: { ...state, read, listing }, effects: [{ type: "load", at: read }] };
}

/** `rec` in place of the row with its id. */
const replaced = (state: State, rec: ApiRecording): Listing =>
  state.listing.kind === "ready" ? { kind: "ready", list: state.listing.list.map((r) => (r.id === rec.id ? rec : r)) } : state.listing;

/** An export panel as it opens: the preset the node offers first (or share), the level of that preset. */
function exportPanel(options: Options): Panel {
  const presets = options.kind === "ready" ? options.offered.presets : [];
  const preset = choosePreset(presets) ?? "";
  return { kind: "export", preset, level: chooseLevel(presets, preset, null), picked: null, advanced: false, sending: false, job: null };
}

/** Each export panel opened before the options came, at its preset and level. */
const withOptions = (panels: Readonly<Record<string, Panel>>, options: Options): Record<string, Panel> =>
  Object.fromEntries(Object.entries(panels).map(([id, p]) => [id, p.kind === "export" && !p.preset ? { ...exportPanel(options), advanced: p.advanced } : p]));

export function update(state: State, action: Action): Step<State, Effect> {
  const stay = { state, effects: [] };
  const panel = (id: string) => state.panels[id];
  const setPanel = (id: string, p: Panel): State => ({ ...state, panels: { ...state.panels, [id]: p } });
  switch (action.type) {
    case "read": {
      if (action.at !== state.read) return stay;
      // A row that went takes its panel with it.
      const ids = new Set(action.list.map((r) => r.id));
      const panels = Object.fromEntries(Object.entries(state.panels).filter(([id]) => ids.has(id)));
      return {
        state: { ...state, listing: { kind: "ready", list: action.list }, panels },
        effects: unfollow(exportsOf(state.panels, (id) => !ids.has(id))),
      };
    }
    case "readFailed":
      if (action.at !== state.read) return stay;
      return { state: { ...state, listing: { kind: "failed", why: action.why }, panels: {} }, effects: unfollow(exportsOf(state.panels, () => true)) };
    case "retried":
      return state.listing.kind === "failed" ? reload(state) : stay;
    case "reload":
      return reload(state);
    case "pending": {
      // A session shown (or expected) that is not listed any more became a recording: read the list again.
      const list = [...action.list];
      const resolved = pendingResolved(new Set(state.shown), list);
      const next = { ...state, pending: action.list, shown: [...pendingIds(list)] };
      return resolved ? reload(next) : { state: next, effects: [] };
    }
    case "pendingLost":
      return { state: { ...state, pending: "lost" }, effects: [] };
    case "ended":
      return { state: { ...state, shown: [...expectSession(new Set(state.shown), action.session)] }, effects: [{ type: "watch" }] };
    case "playPressed": {
      const rec = recOf(state, action.id);
      return rec ? { state, effects: [{ type: "play", rec }] } : stay;
    }
    case "deletePressed": {
      const rec = recOf(state, action.id);
      return rec ? { state, effects: [{ type: "delete", rec }] } : stay;
    }
    case "editPressed": {
      const rec = recOf(state, action.id);
      if (!rec) return stay;
      const open = panel(action.id);
      if (open?.kind === "edit") return { state: { ...state, panels: without(state.panels, action.id) }, effects: [] };
      const fields = Object.fromEntries(FIELDS.map((f) => [f, rec[f] || ""])) as Fields;
      return { state: setPanel(action.id, { kind: "edit", fields, saving: false, covers: 0 }), effects: unfollow(open ? [action.id] : []) };
    }
    case "exportPressed": {
      if (!recOf(state, action.id)) return stay;
      const open = panel(action.id);
      if (open?.kind === "export") return { state: { ...state, panels: without(state.panels, action.id) }, effects: unfollow([action.id]) };
      const next = setPanel(action.id, exportPanel(state.options));
      // The options are read once; a read that failed is tried again when an export opens.
      if (state.options.kind === "none" || state.options.kind === "failed") {
        return { state: { ...next, options: { kind: "loading" } }, effects: [{ type: "loadOptions" }] };
      }
      return { state: next, effects: [] };
    }
    case "typed": {
      const p = panel(action.id);
      if (p?.kind !== "edit") return stay;
      return { state: setPanel(action.id, { ...p, fields: { ...p.fields, [action.field]: action.text } }), effects: [] };
    }
    case "savePressed": {
      const p = panel(action.id);
      const rec = recOf(state, action.id);
      if (p?.kind !== "edit" || p.saving || !rec) return stay;
      const { body, cleared } = metadataPlan({ ...p.fields }, rec);
      const note = clearedText(cleared);
      if (!body) return { state, effects: [{ type: "say", text: note || "Nothing to save" }] };
      return { state: setPanel(action.id, { ...p, saving: true }), effects: [{ type: "save", id: action.id, body, note }] };
    }
    case "saved": {
      const p = panel(action.id);
      if (!action.rec) return p?.kind === "edit" ? { state: setPanel(action.id, { ...p, saving: false }), effects: [] } : stay;
      // The node's answer is the row now; the form has done its work. The list is read again, so that a read
      // asked before the save, and answered after it, is dropped and can't put the old row back.
      return reload({ ...state, listing: replaced(state, action.rec), panels: without(state.panels, action.id) });
    }
    case "coverPicked":
      return action.file && panel(action.id)?.kind === "edit" ? { state, effects: [{ type: "cover", id: action.id, file: action.file }] } : stay;
    case "coverSet": {
      const p = panel(action.id);
      // The file field is drawn anew either way, so the same file can be chosen again.
      const panels = p?.kind === "edit" ? { ...state.panels, [action.id]: { ...p, covers: p.covers + 1 } } : state.panels;
      if (!action.rec) return { state: { ...state, panels }, effects: [] };
      // Read again as after a save: an older read can't put the old cover back.
      return reload({ ...state, listing: replaced(state, action.rec), panels, broken: state.broken.filter((id) => id !== action.id) });
    }
    case "coverFailed":
      return state.broken.includes(action.id) ? stay : { state: { ...state, broken: [...state.broken, action.id] }, effects: [] };
    case "options": {
      const options: Options = { kind: "ready", offered: action.offered };
      return { state: { ...state, options, panels: withOptions(state.panels, options) }, effects: [] };
    }
    case "optionsFailed":
      return { state: { ...state, options: { kind: "failed", why: action.why } }, effects: [] };
    case "presetPicked": {
      const p = panel(action.id);
      if (p?.kind !== "export" || state.options.kind !== "ready") return stay;
      return { state: setPanel(action.id, { ...p, preset: action.key, level: chooseLevel(state.options.offered.presets, action.key, p.picked) }), effects: [] };
    }
    case "levelPicked": {
      const p = panel(action.id);
      return p?.kind === "export" ? { state: setPanel(action.id, { ...p, level: action.value, picked: action.value }), effects: [] } : stay;
    }
    case "advancedToggled": {
      const p = panel(action.id);
      return p?.kind === "export" && p.advanced !== action.open ? { state: setPanel(action.id, { ...p, advanced: action.open }), effects: [] } : stay;
    }
    case "exportStartPressed": {
      const p = panel(action.id);
      if (p?.kind !== "export" || exportHeld(state, p)) return stay;
      return { state: setPanel(action.id, { ...p, sending: true }), effects: [{ type: "export", id: action.id, preset: p.preset, normalize: p.level }] };
    }
    case "exportShown": {
      // A panel closed meanwhile shows nothing: its follow was stopped with it.
      const p = panel(action.id);
      return p?.kind === "export" ? { state: setPanel(action.id, { ...p, sending: false, job: action.view }), effects: [] } : stay;
    }
  }
}

/** Whether Export gives nothing: no options yet, its request is out, or the render it started runs. */
const exportHeld = (state: State, p: Panel & { kind: "export" }) => state.options.kind !== "ready" || !p.preset || p.sending || p.job?.kind === "progress";

/* ------------------------------------------------------------ the view */

const v = viewsOf<Action>();

/** A field of the edit form, labelled. */
function field(id: string, name: Field, label: string, value: string, focus = false): View<Action> {
  const fid = "rec-" + name + "-" + id;
  const on = { input: (e: { currentTarget: { value: string } }) => ({ type: "typed" as const, id, field: name, text: e.currentTarget.value }) };
  return v(
    "div",
    { class: "field" },
    v("label", { for: fid }, label),
    name === "description"
      ? v("textarea", { id: fid, name, value, rows: 4, on })
      : v("input", { id: fid, name, value, maxlength: 200, ...(focus ? { focus: "on-create" as const } : {}), on }),
  );
}

function editView(id: string, rec: ApiRecording, p: Panel & { kind: "edit" }): View<Action> {
  const cover = "rec-cover-" + id;
  return v(
    "form",
    { class: "rec-edit", on: { submit: { type: "savePressed", id } } },
    field(id, "title", "Title", p.fields.title, true),
    field(id, "artist", "Artist", p.fields.artist),
    field(id, "genre", "Genre", p.fields.genre),
    field(id, "description", "Description", p.fields.description),
    v("div", { class: "btn-row" }, v("button", { type: "submit", class: "btn", disabled: disabledWhen(p.saving) }, glyph<Action>("check", "i sm"), "Save")),
    // A cover is set as soon as it is chosen, apart from Save.
    v(
      "div",
      { class: "field" },
      v("label", { for: cover }, "Cover"),
      v("input", {
        key: p.covers,
        id: cover,
        type: "file",
        name: "cover",
        accept: "image/jpeg,image/png",
        on: { change: (e) => ({ type: "coverPicked", id, file: e.currentTarget.files?.[0] ?? null }) },
      }),
    ),
    v("div", { class: "idle-note" }, partLines(rec).map((line: string) => v("div", {}, line))),
  );
}

function exportPanelView(state: State, id: string, p: Panel & { kind: "export" }): View<Action> {
  const o = state.options;
  const pick = (label: string, group: View<Action>) => v("div", { class: "field" }, v("span", {}, label), group);
  const job = p.job;
  const said = o.kind === "failed" ? o.why : job?.text ?? "";
  return v(
    "div",
    { class: "rec-export" },
    o.kind === "ready"
      ? pick("Preset", segmentedView<Action, string>("Preset", o.offered.presets.map((x) => [x.key, x.label]), p.preset, (key) => ({ type: "presetPicked", id, key })))
      : null,
    o.kind === "ready"
      ? v(
        "details",
        { class: "rec-advanced", open: p.advanced ? "open" : "closed", on: { toggle: (e) => ({ type: "advancedToggled", id, open: e.currentTarget.open }) } },
        v("summary", {}, "Advanced"),
        pick("Level", segmentedView<Action, string>("Level", o.offered.levels.map((c) => [c.value, c.label]), p.level, (value) => ({ type: "levelPicked", id, value }))),
      )
      : null,
    v("div", { class: "btn-row" }, iconButton<Action>("download", "Export", "", { type: "exportStartPressed", id }, { held: exportHeld(state, p) })),
    v(
      "div",
      { class: "idle-note", role: "status" },
      said,
      job?.download ? linkButton<Action>(job.download.href, "download", "Download " + job.download.name, { cls: "" }) : null,
    ),
  );
}

function row(state: State, rec: ApiRecording): View<Action> {
  const { id } = rec;
  const title = titleOf(rec);
  const p = state.panels[id];
  const cover = rec.cover_url && !state.broken.includes(id) ? { src: rec.cover_url, failed: { type: "coverFailed" as const, id } } : null;
  return v(
    "div",
    { key: id, class: "bin-row rec-row" },
    sleeve<Action>(title, cover),
    titleCell<Action>(title, subLine(rec), { keepSmall: true }),
    v(
      "div",
      { class: "btn-row" },
      iconButton<Action>("play", "Play", "", { type: "playPressed", id }),
      iconButton<Action>("wrench", "Edit", "", { type: "editPressed", id }, { expanded: p?.kind === "edit" }),
      iconButton<Action>("download", "Export", "", { type: "exportPressed", id }, { expanded: p?.kind === "export" }),
      iconButton<Action>("trash", "Delete", "danger", { type: "deletePressed", id }),
    ),
    v("div", { class: "rec-panel" }, p?.kind === "edit" ? editView(id, rec, p) : p?.kind === "export" ? exportPanelView(state, id, p) : null),
  );
}

/** A capture being saved: what it is and since when, no buttons. */
function pendingView(pending: PendingCapture): View<Action> {
  const { title, sub } = pendingRow(pending);
  return v("div", { key: pending.session, class: "bin-row rec-row", role: "status" }, sleeve<Action>(title, null), titleCell<Action>(title, sub, { keepSmall: true }));
}

function listView(state: State): View<Action>[] {
  const l = state.listing;
  switch (l.kind) {
    case "loading":
      return [loadingNote()];
    case "failed":
      return failedNote<Action>("Couldn't load the recordings", l.why, { type: "retried" });
    case "ready":
      return l.list.length
        ? [sectionHead<Action>("Recordings", l.list.length), v("div", { class: "list" }, l.list.map((r) => row(state, r)))]
        : [note<Action>(...(NO_RECORDINGS as [string, string]))];
  }
}

export function view(state: State): View<Action>[] {
  // The saves have rows of their own above the list; when one has gone it became a recording, and the list is read again.
  const saving = state.pending === "lost" ? [v("div", { class: "idle-note" }, SAVING_UNKNOWN)] : state.pending.map(pendingView);
  return [v("div", { class: "list" }, saving), v("div", {}, listView(state))];
}

/* ------------------------------------------------------------ the effects */

/** What the page needs from around it, so that tests can supply it. */
export interface World extends RootWorld {
  /** A toast, with an action when it has one (Delete's Undo). */
  readonly say: Say;
  /** Plays the recording on the node: playOnNode. */
  readonly play: (rec: ApiRecording) => unknown;
  /** Timers for the watch on the saves and the export follows; the browser's when not given. */
  readonly env?: Env;
}

/** Runs the root on `host` until its stop: then the watch and the follows stop, and a later answer does nothing. */
export function recordingsRoot(host: HostElement, world: World): Root<Action> {
  const env = world.env ?? null;
  let watching: { stop: () => void } | null = null;
  const follows = new Map<string, () => void>();
  // Each export's start request out, by recording id: an answer whose token is no longer here was
  // unfollowed while it was out (its panel closed), and starts no follow and shows nothing.
  const starts = new Map<string, object>();
  const stopFollow = (id: string) => {
    starts.delete(id);
    follows.get(id)?.();
    follows.delete(id);
  };
  const root = mountRoot(host, { init: initial(), update, view }, world, (effect, act, life) => {
    const fail = (error: unknown) => world.report(error);
    switch (effect.type) {
      case "load": {
        const { at } = effect;
        api(BASE).then(
          (list: unknown) => act(Array.isArray(list) ? { type: "read", at, list } : { type: "readFailed", at, why: "The node's answer is not a list." }),
          (error: unknown) => act({ type: "readFailed", at, why: reason(error as Failure) }),
        ).catch(fail);
        break;
      }
      case "watch":
        watching?.stop();
        watching = followJob({
          fetch: () => api(BASE + "/pending"),
          classify: pendingVerdict,
          intervalMs: LIST_POLL_MS,
          maxFails: MAX_FAILS,
          env,
          onProgress: (list: PendingCapture[]) => act({ type: "pending", list }),
          onDone: (list: PendingCapture[]) => act({ type: "pending", list }),
          onLost: () => act({ type: "pendingLost" }),
        });
        break;
      case "play":
        world.play(effect.rec);
        break;
      case "delete": {
        const { rec } = effect;
        binWithUndo({
          toast: world.say,
          bin: () => api(at(rec.id), { method: "DELETE" }),
          restore: () => api(at(rec.id, "restore"), { method: "POST" }),
          failWhat: "delete the recording",
          binnedText: "“" + titleOf(rec) + "” moved to the bin",
          restoredText: (back: ApiRecording) => "Restored “" + titleOf(back) + "”",
          takenText: RESTORE_REFUSED,
          onBinned: () => act({ type: "reload" }),
          onRestored: () => act({ type: "reload" }),
          reasons: BIN_REFUSALS,
          restoreOwn: RECORDING_RESTORE_OWN,
        }).catch(fail);
        break;
      }
      case "save": {
        const { id, body, note } = effect;
        callOr(world.say, "save", () => api(at(id), { method: "PATCH", body })).then((out) => {
          act({ type: "saved", id, rec: out.ok ? out.value : null });
          if (out.ok) world.say(note ? "Saved. " + note : "Saved");
        }).catch(fail);
        break;
      }
      case "cover": {
        const { id, file } = effect;
        callOr(world.say, "set the cover", () => api(at(id, "cover"), { method: "PUT", body: file })).then((out) => {
          act({ type: "coverSet", id, rec: out.ok ? out.value : null });
          if (out.ok) world.say("Cover set");
        }).catch(fail);
        break;
      }
      case "say":
        world.say(effect.text);
        break;
      case "loadOptions":
        api(BASE + "/presets").then(
          (offered: ExportOptions) => act({ type: "options", offered }),
          (error: unknown) => act({ type: "optionsFailed", why: failure("load the presets", error as Failure) }),
        ).catch(fail);
        break;
      case "export": {
        const { id, preset, normalize } = effect;
        const show = (view: JobView) => act({ type: "exportShown", id, view });
        stopFollow(id);
        const token = {};
        starts.set(id, token);
        const current = () => starts.get(id) === token && !life.gone();
        api(at(id, "export"), { method: "POST", body: { preset, normalize } }).then(
          (status: ExportStatus) => {
            if (!current()) return;
            starts.delete(id);
            // What the node says it started is what later statuses are compared with.
            const asked = { preset: status.preset ?? "", normalize: status.normalize ?? "" };
            const read = (s: ExportStatus) => exportView(s, asked);
            show(read(status));
            if (read(status).kind !== "progress") return;
            follows.set(id, followJobView({ fetch: () => api(status.status_url), read, what: "export", show, env }).stop);
          },
          (error: unknown) => {
            if (!current()) return;
            starts.delete(id);
            show({ kind: "failed", text: exportStartText(error as Failure) });
          },
        ).catch(fail);
        break;
      }
      case "unfollow":
        effect.ids.forEach(stopFollow);
        break;
    }
  });
  root.onStop(() => {
    watching?.stop();
    [...follows.keys()].forEach(stopFollow);
  });
  return root;
}

/** The recordings page; the router calls what it returns when the page is left. */
function viewRecordings(root: HTMLElement): () => void {
  const world = pageWorld();
  // `recordings.top` (ADR-049): the panels extensions bring (the Record panel of mdma-capture). The page
  // documents one event for them: `recordingEnded(session)`, after which the saves are watched until each
  // is a recording in the list (the root also watches when it opens, for saves under way).
  let tell: (action: Action) => void = () => {};
  const panels: Part = (host) => {
    const life = lifetime();
    mountPanels("recordings.top", host as unknown as HTMLElement, { recordingEnded: (session?: string) => tell({ type: "ended", session }) }, life);
    return life.end;
  };
  const list: Part = (host) => {
    const r = recordingsRoot(host, { ...world, say: toast, play: playOnNode });
    tell = r.dispatch;
    return r.stop;
  };
  const head = fixedPart([topbar("Recordings", "", [linkButton("#/bin", "trash", "Bin")])], world);
  return mountPage(root as unknown as HostElement, [head, classed("ext-panels", panels), list], world.doc);
}

/** The recordings' own bin page moved into the one Bin page (ADR-055): the old address goes there. */
function viewRecordingsBin(): void {
  location.replace("#/bin");
}

/** Register the recordings page and the old address of its bin. app.js calls it. */
export function init(): void {
  route("recordings", viewRecordings, { nav: "recordings" });
  route("recordings/bin", viewRecordingsBin, { nav: "bin" });
}
