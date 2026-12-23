// Settings > Updates, on utsikt (ADR-068): the packages on this node, a check for newer versions, one
// Update all, and the optional plugins to install. A state, a pure update, a pure view. Requests, the
// job's polling, the confirm, the toast and the reload are effects, as data; `updatesPage` runs them.
import { start, type Step } from "./ui/app.js";
import { type HostDocument, type HostElement, renderer } from "./ui/reconcile.js";
import { type View, viewsOf } from "./ui/view.js";
import { api, appInfo, confirmDlg, h, toast } from "./core.js";
import { type Failure, failure, reason } from "./errors.js";
import { refreshExtensions } from "./extensionsUi.js";
import { followJob } from "./poll.js";
import { failedNote, loadingNote, note, sectionHead, titleCell } from "./listViews.js";
import { settingsPage } from "./lists.js";
import {
  consoleChanged,
  installJob,
  jobBusy,
  jobName,
  packageBadge,
  packageRows,
  pendingFor,
  pluginRows,
  UPDATE_JOB,
  updateProgress,
  updatesSummary,
} from "./logic.js";
import type { Job, LastUpdate } from "../../types/api.d.ts";

const UPDATE_POLL_MS = 1500;
const UPDATE_SILENT_MS = 180000;
const UPDATE_GIVE_UP_MS = 900000;
const UPDATE_LOG = "/var/log/mdma-update/all.log";

/** A row of GET /api/packages, from `packageRows`. */
export interface Package {
  readonly name: string;
  readonly version: string;
  readonly update: string | null;
  readonly optional: boolean;
}

/** A package that must change for an update to be done, from `pendingFor`. */
export type Pending = Pick<Package, "name" | "version" | "update">;

/** A row of GET /api/plugins, from `pluginRows`. */
export interface Plugin {
  readonly name: string;
  readonly note: string;
}

export type Shows<T> =
  | { readonly kind: "loading" }
  | { readonly kind: "failed"; readonly why: string }
  | { readonly kind: "ready"; readonly rows: T[] };

/** A list and its load: an answer to an older load than `gen` is dropped. */
export interface List<T> {
  readonly gen: number;
  readonly shows: Shows<T>;
}

export type Lists = "packages" | "plugins";

export interface State {
  /** The console version the page came from. */
  readonly version: string;
  readonly packages: List<Package>;
  readonly plugins: List<Plugin>;
  /** Whether the node was asked how its last job went; once, after the first packages answer. */
  readonly asked: boolean;
  /** The one action that runs; every button is held while it does. */
  readonly busy: null | { readonly kind: "check" } | { readonly kind: "job"; readonly job: Job };
  /** Why the last job failed, with the end of its log. */
  readonly problem: string;
}

export type Action =
  | { type: "loaded"; list: "packages"; gen: number; rows: Package[] }
  | { type: "loaded"; list: "plugins"; gen: number; rows: Plugin[] }
  | { type: "loadFailed"; list: Lists; gen: number; why: string }
  | { type: "retried"; list: Lists }
  | { type: "status"; last: LastUpdate }
  | { type: "statusFailed"; why: string }
  | { type: "checkPressed" }
  | { type: "updateAllPressed" }
  | { type: "confirmed" }
  | { type: "installPressed"; name: string }
  | { type: "sent" }
  | { type: "refused"; error: Failure }
  | { type: "jobFailed"; said: string; tail: readonly string[] }
  | { type: "jobDone"; rows: Package[] }
  | { type: "jobLost" };

export type Effect =
  | { type: "load"; list: Lists; gen: number }
  | { type: "askStatus" }
  | { type: "post"; path: string }
  | { type: "confirm" } // "Update all?"
  | { type: "follow"; job: Job; pending: Pending[] }
  | { type: "say"; text: string } // a toast
  | { type: "reloadPage" }
  | { type: "refreshExtensions" };

const fresh = <T>(gen: number): List<T> => ({ gen, shows: { kind: "loading" } });

/** The loads of both lists. */
const loads = ({ packages, plugins }: State): Effect[] => [
  { type: "load", list: "packages", gen: packages.gen },
  { type: "load", list: "plugins", gen: plugins.gen },
];

export function init(version: string): Step<State, Effect> {
  const state: State = { version, packages: fresh(0), plugins: fresh(0), asked: false, busy: null, problem: "" };
  return { state, effects: loads(state) };
}

/** Load `list` again; what it shows stays while it loads, unless that is a failure. */
function reload<T>(list: List<T>): List<T> {
  return list.shows.kind === "ready" ? { ...list, gen: list.gen + 1 } : fresh(list.gen + 1);
}

/** Read both lists again, with the action over. */
function settled(state: State, effects: Effect[] = []): Step<State, Effect> {
  const next = { ...state, busy: null, packages: reload(state.packages), plugins: reload(state.plugins) };
  return { state: next, effects: [...effects, ...loads(next)] };
}

const rowsOf = <T>(list: List<T>): T[] => (list.shows.kind === "ready" ? list.shows.rows : []);

const failed = (job: Job, said: string, tail: readonly string[] = []) =>
  ["Couldn't " + jobName(job) + ": " + said, ...tail].join("\n");

/** Start a job (an update or a plugin install) that the node runs apart from this page. */
function startJob(state: State, job: Job, path: string): Step<State, Effect> {
  return { state: { ...state, busy: { kind: "job", job }, problem: "" }, effects: [{ type: "post", path }] };
}

export function update(state: State, action: Action): Step<State, Effect> {
  const stay = { state, effects: [] };
  const { busy } = state;
  const job = busy?.kind === "job" ? busy.job : null;
  switch (action.type) {
    case "loaded":
    case "loadFailed": {
      const list = state[action.list];
      if (action.gen !== list.gen) return stay;
      const shows = action.type === "loaded"
        ? { kind: "ready" as const, rows: action.rows }
        : { kind: "failed" as const, why: action.why };
      const next = { ...state, [action.list]: { gen: list.gen, shows } };
      if (state.asked || action.list !== "packages") return { state: next, effects: [] };
      return { state: { ...next, asked: true }, effects: [{ type: "askStatus" }] };
    }
    case "retried": {
      const list = state[action.list];
      if (list.shows.kind !== "failed" || busy) return stay;
      const next = reload<unknown>(list);
      return {
        state: { ...state, [action.list]: next },
        effects: [{ type: "load", list: action.list, gen: next.gen }],
      };
    }
    case "status": {
      const { last } = action;
      const resumed = last.job ?? UPDATE_JOB;
      if (last.state === "running") {
        if (busy) return stay;
        return {
          state: { ...state, busy: { kind: "job", job: resumed } },
          effects: [{ type: "follow", job: resumed, pending: pendingFor(resumed, rowsOf(state.packages)) }],
        };
      }
      if (last.state !== "failed") return stay;
      return {
        state: { ...state, problem: failed(resumed, updateProgress([], rowsOf(state.packages), last) as string, last.log_tail) },
        effects: [],
      };
    }
    case "statusFailed":
      return { state: { ...state, problem: "Couldn't read how the last job went: " + action.why }, effects: [] };
    case "checkPressed":
      return busy ? stay : { state: { ...state, busy: { kind: "check" } }, effects: [{ type: "post", path: "/check-updates" }] };
    case "updateAllPressed":
      return busy ? stay : { state, effects: [{ type: "confirm" }] };
    case "confirmed":
      return busy ? stay : startJob(state, UPDATE_JOB, "/update-all");
    case "installPressed":
      return busy
        ? stay
        : startJob(state, installJob(action.name), "/api/plugins/" + encodeURIComponent(action.name) + "/install");
    case "sent":
      if (!busy) return stay;
      if (!job) return settled(state);
      return { state, effects: [{ type: "follow", job, pending: pendingFor(job, rowsOf(state.packages)) }] };
    case "refused":
      if (!busy) return stay;
      return settled(state, [{ type: "say", text: failure(job ? jobName(job) : "check for updates", action.error) }]);
    case "jobFailed":
      return job ? settled({ ...state, problem: failed(job, action.said, action.tail) }) : stay;
    case "jobLost":
      return job ? settled({ ...state, problem: failed(job, "taking too long, see " + UPDATE_LOG) }) : stay;
    case "jobDone":
      if (!job) return stay;
      // An update restarts the console, so the page is old. A plugin install restarts no service, unless
      // a package it pulled in updated this console; otherwise look for its console part (ADR-049 section 6).
      if (job.kind !== "install" || consoleChanged(action.rows, state.version)) {
        return { state, effects: [{ type: "reloadPage" }] };
      }
      return settled(state, [{ type: "refreshExtensions" }]);
  }
}

const v = viewsOf<Action>();

function packagesView(state: State, held: boolean): View<Action>[] {
  const { shows } = state.packages;
  switch (shows.kind) {
    case "loading":
      return [loadingNote()];
    case "failed":
      return failedNote<Action>("Couldn't load the packages", shows.why, { type: "retried", list: "packages" }, held);
    case "ready":
      if (!shows.rows.length) return [note("No MDMA packages installed", "Nothing on this node can be updated.")];
      return [
        v(
          "div",
          { class: "list", role: "list", "aria-label": "Packages" },
          shows.rows.map((r) => {
            const badge = packageBadge(r);
            return v(
              "div",
              { role: "listitem" },
              titleCell(
                r.name,
                r.update
                  ? v("span", { "aria-label": r.version + ", update to " + r.update }, r.version + " → " + r.update)
                  : v("span", {}, r.version),
              ),
              badge ? v("span", { class: "pill" }, badge) : null,
            );
          }),
        ),
      ];
  }
}

function pluginsView(state: State, held: boolean): View<Action>[] {
  const { shows } = state.plugins;
  const head = sectionHead<Action>("Optional plugins");
  switch (shows.kind) {
    case "loading":
      return [loadingNote()];
    case "failed":
      return [head, ...failedNote<Action>("Couldn't load the optional plugins", shows.why, { type: "retried", list: "plugins" }, held)];
    case "ready":
      if (!shows.rows.length) return [];
      return [
        head,
        v(
          "div",
          { class: "list", role: "list", "aria-label": "Optional plugins" },
          shows.rows.map((p) =>
            v(
              "div",
              { role: "listitem" },
              titleCell(p.name, p.note),
              v(
                "div",
                { class: "btn-row" },
                v("button", {
                  type: "button",
                  class: "btn",
                  "aria-label": "Install " + p.name,
                  disabled: held,
                  on: { click: { type: "installPressed", name: p.name } },
                }, "Install"),
              ),
            )
          ),
        ),
      ];
  }
}

function summary({ busy, packages }: State): string {
  if (busy?.kind === "job") return jobBusy(busy.job);
  return packages.shows.kind === "ready" ? updatesSummary(packages.shows.rows) : "";
}

export function view(state: State): View<Action>[] {
  const held = state.busy !== null;
  // Update all is left out, not hidden, when nothing has an update.
  const any = rowsOf(state.packages).some((r) => r.update);
  return [
    v(
      "div",
      { "aria-busy": held ? "true" : "false" },
      v(
        "div",
        { class: "section" },
        v("div", { class: "sub", role: "status" }, summary(state)),
        v("div", {}, packagesView(state, held)),
        v("pre", { class: "sub", role: "alert" }, state.problem),
        v(
          "div",
          { class: "btn-row spaced" },
          v("button", { type: "button", class: "btn", disabled: held, on: { click: { type: "checkPressed" } } }, "Check for updates"),
          any
            ? v("button", {
              type: "button",
              class: "btn primary",
              disabled: held,
              on: { click: { type: "updateAllPressed" } },
            }, "Update all")
            : null,
        ),
      ),
      v("div", {}, pluginsView(state, held)),
    ),
  ];
}

/** Timers for the job's polling, as poll.js takes them; the browser's when not given. */
export interface Env {
  setTimer(fn: () => void, ms: number): unknown;
  clearTimer(timer: unknown): void;
  hidden(): boolean;
  onVisibility(fn: () => void): () => void;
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
  /** Asks "Update all?", and calls `yes` on OK. */
  readonly confirm: (yes: () => void) => void;
  readonly reloadPage: () => void;
  readonly refreshExtensions: () => unknown;
  /** The console version the page came from. */
  readonly version: string;
  readonly env?: Env;
  readonly now?: () => number;
}

const LOADS: Record<Lists, (gen: number) => Promise<Action>> = {
  packages: async (gen) => ({ type: "loaded", list: "packages", gen, rows: packageRows(await api("/api/packages")) }),
  plugins: async (gen) => ({ type: "loaded", list: "plugins", gen, rows: pluginRows(await api("/api/plugins")) }),
};

/**
 * Runs the page on `body`, until the returned function is called: then the polling stops, and an
 * answer that comes later does nothing.
 */
export function updatesPage(body: HostElement, world: World): () => void {
  let gone = false;
  const stops: (() => void)[] = [];
  start({ init: init(world.version), update, view }, {
    mount: (dispatch) => renderer(body, world.doc, (action) => gone || dispatch(action)),
    schedule: world.schedule,
    report: world.report,
    run(effect, dispatch) {
      const act = (action: Action) => gone || dispatch(action);
      switch (effect.type) {
        case "load": {
          const { list, gen } = effect;
          LOADS[list](gen).then(
            act,
            (e) => act({ type: "loadFailed", list, gen, why: reason(e) }),
          );
          break;
        }
        case "askStatus":
          api("/api/update-status").then(
            (last: LastUpdate | null) => last && act({ type: "status", last }), // null: no job has run
            (e) => act({ type: "statusFailed", why: reason(e) }),
          );
          break;
        case "post":
          api(effect.path, { method: "POST" }).then(() => act({ type: "sent" }), (error) => act({ type: "refused", error }));
          break;
        case "confirm":
          world.confirm(() => act({ type: "confirmed" }));
          break;
        case "follow":
          stops.push(follow(effect.job, effect.pending, act, world).stop);
          break;
        case "say":
          world.say(effect.text);
          break;
        case "reloadPage":
          world.reloadPage();
          break;
        case "refreshExtensions":
          world.refreshExtensions();
          break;
      }
    },
  });
  return () => {
    gone = true;
    stops.splice(0).forEach((stop) => stop());
  };
}

/** Poll until the node says how the job went; the asks fail while the console restarts, and that is no error. */
function follow(job: Job, pending: Pending[], act: (action: Action) => void, world: World) {
  return followJob({
    fetch: async () => {
      const rows: Package[] = packageRows(await api("/api/packages"));
      const last: LastUpdate = await api("/api/update-status");
      return { rows, last, said: updateProgress(pending, rows, last) };
    },
    classify: ({ said }: { said: string | null }) => (said === null ? "progress" : said ? "failed" : "done"),
    onFailed: ({ said, last }: { said: string; last: LastUpdate }) =>
      act({ type: "jobFailed", said, tail: last.log_tail ?? [] }),
    onDone: ({ rows }: { rows: Package[] }) => act({ type: "jobDone", rows }),
    onLost: () => act({ type: "jobLost" }),
    giveUp: ({ elapsed, silent }: { elapsed: number; silent: number }) =>
      silent > UPDATE_SILENT_MS || elapsed > UPDATE_GIVE_UP_MS,
    lostOn: () => false,
    intervalMs: UPDATE_POLL_MS,
    env: world.env ?? null,
    now: world.now,
  });
}

/** The page at #/settings/updates; the router calls what it returns when the page is left. */
export function viewUpdates(root: HTMLElement): () => void {
  const body = h("div");
  settingsPage(root, "Updates", [body]);
  return updatesPage(body, {
    doc: document,
    schedule: (draw) => requestAnimationFrame(draw),
    say: toast,
    report: (error) => {
      console.error(error);
      toast("Something went wrong; the page may be out of date.");
    },
    confirm: (yes) =>
      confirmDlg(
        "Update all?",
        "All MDMA packages update together. The console restarts, so this page reloads when done.",
        "Update all",
        yes,
      ),
    reloadPage: () => location.reload(),
    refreshExtensions,
    version: appInfo().version,
  });
}
