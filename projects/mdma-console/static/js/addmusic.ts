// Settings > Add music, on utsikt (ADR-068): upload tracks to the inbox, the inbox polled while files
// convert, ingest one or all, and remove a file behind a confirm. A state, a pure update, a pure view.
// The poll, the uploads, the requests, the confirm and the toasts are effects, as data; `addMusicPage`
// runs them.
import { start, type Step } from "./ui/app.js";
import { type HostDocument, type HostElement, renderer } from "./ui/reconcile.js";
import { type View, viewsOf } from "./ui/view.js";
import { api, confirmDlg, reportFault, toast } from "./core.js";
import { type Failure, reason } from "./errors.js";
import { createPoller, type Env } from "./poll.js";
import { attempt, confirmText } from "./destructive.js";
import { disabledWhen, failedNote, glyph, loadingNote, note, sectionHead, titleCell } from "./listViews.js";
import { settingsPage } from "./lists.js";
import {
  canActOn,
  doneRows,
  fileNote,
  inboxFiles,
  ingestedOne,
  ingestSummary,
  isConverting,
  tooLarge,
  uploadName,
  uploadPath,
  uploadRow,
} from "./logic.js";
import type { InboxView, PutAnswer } from "../../types/api.d.ts";

const MAX_ROWS = 200; // the inbox list shows this many; the rest is a count
const POLL_MS = 2000; // how often the list is read again while a conversion runs
const MAX_FAILS = 3; // failed polls in a row before the page says so and stops

/** What a done request toasts, as `attempt` takes it. */
type Done = NonNullable<Parameters<typeof attempt>[0]["done"]>;

export type Inbox =
  | { readonly kind: "loading" }
  | { readonly kind: "failed"; readonly why: string }
  | { readonly kind: "ready"; readonly data: InboxView };

/** An uploaded file's row, from `uploadRow`. */
export interface Uploaded {
  readonly name: string;
  readonly ok: boolean;
  readonly text: string;
}

/** The file that is being sent, the `i`th of `n`. */
export interface Sending {
  readonly i: number;
  readonly n: number;
  readonly name: string;
}

export interface State {
  readonly inbox: Inbox;
  /** What the field takes, as the node last said; null until it has. */
  readonly accept: string | null;
  /** The most bytes a file may have, as the node last said; null until it has. */
  readonly maxBytes: number | null;
  /** The results of the last batch, and of the one that runs. */
  readonly uploaded: readonly Uploaded[];
  /** Null when no batch runs; else the file it sends, or null between two. */
  readonly batch: null | { readonly sending: Sending | null };
  /** Batches done: the file field's key, so a batch clears its choice. */
  readonly batches: number;
  /** The files with an Ingest or a Remove out. */
  readonly busy: readonly string[];
  /** Whether Ingest all is out. */
  readonly ingesting: boolean;
}

export type Action =
  | { type: "read"; data: InboxView }
  | { type: "readFailed"; why: string }
  | { type: "retried" }
  | { type: "chose"; files: File[] }
  | { type: "sending"; sending: Sending }
  | { type: "sent"; row: Uploaded }
  | { type: "uploadsDone" }
  | { type: "ingestPressed"; path: string }
  | { type: "removePressed"; path: string }
  | { type: "removeConfirmed"; path: string } // the confirm was answered OK
  | { type: "acted"; path: string }
  | { type: "ingestAllPressed" }
  | { type: "ingestedAll" };

export type Effect =
  | { type: "watch" } // start the poll, with a load now
  | { type: "load" } // read now, giving up on the first failure
  | { type: "look" } // read now, in place of the wait
  | { type: "upload"; files: File[]; maxBytes: number | null }
  | { type: "ingest"; path: string }
  | { type: "confirmRemove"; path: string }
  | { type: "remove"; path: string }
  | { type: "ingestAll" }
  | { type: "say"; text: string }; // a toast

export function init(): Step<State, Effect> {
  return {
    state: {
      inbox: { kind: "loading" },
      accept: null,
      maxBytes: null,
      uploaded: [],
      batch: null,
      batches: 0,
      busy: [],
      ingesting: false,
    },
    effects: [{ type: "watch" }],
  };
}

/** Load the inbox again, with Loading in place of the list. */
const reload = (state: State): Step<State, Effect> => ({
  state: { ...state, inbox: { kind: "loading" } },
  effects: [{ type: "load" }],
});

const filesOf = ({ inbox }: State) => (inbox.kind === "ready" ? inboxFiles(inbox.data) : []);

export function update(state: State, action: Action): Step<State, Effect> {
  const stay = { state, effects: [] };
  const { busy, ingesting } = state;
  const free = (path: string) => !ingesting && !busy.includes(path);
  switch (action.type) {
    case "read": {
      const { data } = action;
      const accept = data.accept ? data.accept.join(",") : state.accept;
      const maxBytes = typeof data.max_bytes === "number" ? data.max_bytes : state.maxBytes;
      return { state: { ...state, inbox: { kind: "ready", data }, accept, maxBytes }, effects: [] };
    }
    case "readFailed":
      return { state: { ...state, inbox: { kind: "failed", why: action.why } }, effects: [] };
    case "retried":
      return state.inbox.kind === "failed" ? reload(state) : stay;
    case "chose":
      if (state.batch || !action.files.length) return stay;
      return {
        state: { ...state, batch: { sending: null }, uploaded: [] },
        effects: [{ type: "upload", files: action.files, maxBytes: state.maxBytes }],
      };
    case "sending":
      return state.batch ? { state: { ...state, batch: { sending: action.sending } }, effects: [] } : stay;
    case "sent":
      if (!state.batch) return stay;
      return { state: { ...state, batch: { sending: null }, uploaded: [...state.uploaded, action.row] }, effects: [] };
    case "uploadsDone":
      return state.batch ? reload({ ...state, batch: null, batches: state.batches + 1 }) : stay;
    case "ingestPressed":
      if (!free(action.path)) return stay;
      return { state: { ...state, busy: [...busy, action.path] }, effects: [{ type: "ingest", path: action.path }] };
    case "removePressed":
      return free(action.path) ? { state, effects: [{ type: "confirmRemove", path: action.path }] } : stay;
    case "removeConfirmed": {
      // The page behind the confirm can start another action on the file meanwhile.
      const { path } = action;
      if (free(path)) return { state: { ...state, busy: [...busy, path] }, effects: [{ type: "remove", path }] };
      const why = ingesting ? "Ingest all is running" : "it is already being ingested or removed";
      return { state, effects: [{ type: "say", text: "Couldn't remove " + path + ": " + why }] };
    }
    case "acted":
      // Read again whatever happened: a file the node still lists comes back with its buttons.
      return { state: { ...state, busy: busy.filter((p) => p !== action.path) }, effects: [{ type: "look" }] };
    case "ingestAllPressed":
      if (ingesting || !filesOf(state).length) return stay;
      return { state: { ...state, ingesting: true }, effects: [{ type: "ingestAll" }] };
    case "ingestedAll":
      return ingesting ? reload({ ...state, ingesting: false }) : stay;
  }
}

const v = viewsOf<Action>();

/** A row: its icon, its title and note, and its buttons when it has any; `key` when its title is unique. */
function row(icon: string, name: string, text: string, actions: View<Action>[] = [], key?: string): View<Action> {
  return v(
    "div",
    { key, role: "listitem" },
    v("span", { class: "ico" }, glyph<Action>(icon, "i")),
    titleCell(name, text || null),
    actions.length ? v("div", { class: "btn-row" }, actions) : null,
  );
}

const list = (label: string, rows: View<Action>[]) => v("div", { class: "list", role: "list", "aria-label": label }, rows);

/** A button with an icon before its label. */
function button(icon: string, label: string, cls: string, held: boolean, click: Action, aria?: string): View<Action> {
  return v(
    "button",
    { type: "button", class: "btn " + cls, ...(aria ? { "aria-label": aria } : {}), disabled: disabledWhen(held), on: { click } },
    glyph<Action>(icon, "i sm"),
    label,
  );
}

function uploadView(state: State): View<Action>[] {
  const sending = state.batch?.sending;
  return [
    v(
      "label",
      { class: "field", for: "add-music-files" },
      "Upload music files or a ZIP",
      v("input", {
        key: state.batches,
        id: "add-music-files",
        type: "file",
        name: "files",
        accept: state.accept ?? undefined,
        multiple: "multiple",
        disabled: disabledWhen(state.batch !== null),
        on: { change: (e) => ({ type: "chose", files: [...e.currentTarget.files ?? []] }) },
      }),
    ),
    v(
      "div",
      { role: "status" },
      state.uploaded.length
        ? list("Upload results", state.uploaded.map((r) => row(r.ok ? "check" : "close", r.name, r.text)))
        : null,
      sending ? loadingNote<Action>("Uploading " + sending.i + " of " + sending.n + ": " + sending.name + "…") : null,
    ),
  ];
}

function inboxView(state: State): View<Action>[] {
  const { inbox, busy, ingesting } = state;
  switch (inbox.kind) {
    case "loading":
      return [loadingNote()];
    case "failed":
      return failedNote<Action>("Couldn't load the inbox", inbox.why, { type: "retried" });
    case "ready": {
      const files = inboxFiles(inbox.data);
      const done = doneRows(inbox.data);
      const actions = (path: string): View<Action>[] => {
        const held = busy.includes(path);
        return [
          button("download", "Ingest", "ghost", held, { type: "ingestPressed", path }, "Ingest " + path),
          button("trash", "Remove", "danger", held, { type: "removePressed", path }, "Remove " + path),
        ];
      };
      return [
        files.length
          ? list(
            "Inbox",
            files.slice(0, MAX_ROWS).map((f) =>
              row(f.state === "failed" ? "close" : "upload", f.path, fileNote(f), canActOn(f) && !ingesting ? actions(f.path) : [], f.path)
            ),
          )
          : note<Action>("The inbox is empty", "Uploaded files wait here until they are ingested."),
        files.length > MAX_ROWS ? v("div", { class: "sub" }, "and " + (files.length - MAX_ROWS) + " more") : null,
        done.length ? v("div", { class: "sub" }, "Recently ingested") : null,
        done.length ? list("Recently ingested", done.map((d) => row("check", d.name, d.text))) : null,
      ].filter((x): x is View<Action> => x !== null);
    }
  }
}

export function view(state: State): View<Action>[] {
  const { inbox, ingesting } = state;
  const count = inbox.kind === "ready" ? inboxFiles(inbox.data).length : null;
  return [
    v("div", { class: "section" }, uploadView(state)),
    v(
      "div",
      { class: "section" },
      v("div", {}, sectionHead<Action>("Inbox", count)),
      v("div", {}, inboxView(state)),
      // Outside the list a poll redraws, so it keeps its focus.
      v(
        "div",
        { class: "btn-row spaced", "aria-busy": ingesting ? "true" : "false" },
        button("download", "Ingest all", "primary", !count || ingesting, { type: "ingestAllPressed" }),
      ),
    ),
  ];
}

/** What the page needs from around it, so that tests can supply it. */
export interface World {
  readonly doc: HostDocument;
  /** Calls a draw later. */
  readonly schedule: (draw: () => void) => void;
  /** A toast. */
  readonly say: (text: string) => void;
  /** Gets what an update, view or draw threw. */
  readonly report: (error: unknown) => void;
  /** Asks `title` with `text`, and calls `yes` on `ok`: core.js's confirmDlg. */
  readonly confirm: (title: string, text: string, ok: string, yes: () => unknown) => unknown;
  /** Timers for the polling; the browser's when not given. */
  readonly env?: Env;
}

/**
 * Sends `files` one at a time, streamed as each file is (the CLI's route: no copy of it in memory), so
 * a refusal is that file's row. A file over `maxBytes` is refused here, in the node's words: the node
 * would be seen as a reset connection, not as its 413.
 */
async function upload(files: File[], maxBytes: number | null, act: (action: Action) => void): Promise<void> {
  for (const [i, f] of files.entries()) {
    const name = uploadName(f);
    const over = tooLarge(f, maxBytes);
    let outcome: { body?: PutAnswer; error?: Failure };
    if (over) {
      outcome = { error: { status: 413, body: { error: over } } };
    } else {
      act({ type: "sending", sending: { i: i + 1, n: files.length, name } });
      try {
        outcome = { body: await api(uploadPath(f), { method: "PUT", body: f, contentType: "application/octet-stream" }) };
      } catch (error) {
        outcome = { error: error as Failure };
      }
    }
    act({ type: "sent", row: uploadRow(name, outcome) });
  }
  act({ type: "uploadsDone" });
}

/**
 * Runs the page on `body`, until the returned function is called: then the poll stops, and an answer
 * or a confirm that comes later does nothing.
 */
export function addMusicPage(body: HostElement, world: World): () => void {
  let gone = false;
  let poller: ReturnType<typeof createPoller> | null = null;
  start({ init: init(), update, view }, {
    mount: (dispatch) => renderer(body, world.doc, (action) => gone || dispatch(action)),
    schedule: world.schedule,
    report: world.report,
    run(effect, dispatch) {
      const act = (action: Action) => gone || dispatch(action);
      /** Ingest or remove `path`, said with a toast; the list is read again after. */
      const onFile = (path: string, route: string, what: string, done: Done) => ({
        toast: world.say,
        perform: () => api(route, { body: { path } }),
        failWhat: what + " " + path,
        done,
        after: () => act({ type: "acted", path }),
      });
      switch (effect.type) {
        case "watch":
          // Polls only while a conversion runs and the tab shows; quiet, retrying up to MAX_FAILS.
          poller = createPoller({
            fetch: () => api("/api/inbox"),
            onResult: (data: InboxView) => {
              act({ type: "read", data });
              return isConverting(data); // false: the poll rests
            },
            onGiveUp: (error: Failure) => act({ type: "readFailed", why: reason(error) }),
            intervalMs: POLL_MS,
            maxFails: MAX_FAILS,
            pauseWhenHidden: true,
            env: world.env ?? null,
          });
          poller.start();
          poller.poke({ failFast: true });
          break;
        case "load":
          poller?.poke({ failFast: true });
          break;
        case "look":
          poller?.poke();
          break;
        case "upload":
          upload(effect.files, effect.maxBytes, act).catch(world.report);
          break;
        case "ingest":
          attempt(onFile(effect.path, "/api/inbox/ingest", "ingest", ingestedOne)).catch(world.report);
          break;
        case "confirmRemove": {
          const { path } = effect;
          world.confirm("Remove " + path + "?", confirmText("the file from the inbox"), "Remove", () =>
            act({ type: "removeConfirmed", path }));
          break;
        }
        case "remove": {
          const { path } = effect;
          attempt(onFile(path, "/api/inbox/delete", "remove", () => "Removed " + path)).catch(world.report);
          break;
        }
        case "ingestAll":
          attempt({
            toast: world.say,
            perform: () => api("/ingest-all", { method: "POST" }),
            failWhat: "ingest",
            done: ingestSummary,
            after: () => act({ type: "ingestedAll" }),
          }).catch(world.report);
          break;
        case "say":
          world.say(effect.text);
          break;
      }
    },
  });
  return () => {
    gone = true;
    poller?.stop();
  };
}

/** The page at #/settings/add; the router calls what it returns when the page is left. */
export function viewAddMusic(root: HTMLElement): () => void {
  return addMusicPage(settingsPage(root, "Add music", []), {
    doc: document,
    schedule: (draw) => requestAnimationFrame(draw),
    say: toast,
    report: reportFault,
    confirm: confirmDlg,
  });
}
