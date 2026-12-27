// Settings > Bandcamp, on utsikt (ADR-068): the status, polled, pause and resume, sync and the account
// form. A state, a pure update, a pure view. The poll, the requests and the toasts are effects, as data;
// `bandcampPage` runs them. What is typed lives in the state, so a poll redraw keeps it whatever the
// status says, Bandcamp being down included.
import { start, type Step } from "./ui/app.js";
import { type HostDocument, type HostElement, renderer } from "./ui/reconcile.js";
import { type Frames } from "./ui/frame.js";
import { pageFrames } from "./pageFrames.js";
import { type View, viewsOf } from "./ui/view.js";
import { api, reportFault, toast } from "./core.js";
import { type Failure, failure } from "./errors.js";
import { createPoller, type Env } from "./poll.js";
import { disabledWhen, sectionHead } from "./listViews.js";
import { settingsPage } from "./lists.js";
import { bandcampLine, bandcampSummary } from "./logic.js";
import type { BandcampStatus, BandcampSync } from "../../types/api.d.ts";

const POLL_MS = 5000;

/** What the last look at /bandcamp/status gave. */
export type Look =
  | { readonly kind: "loading" }
  | { readonly kind: "read"; readonly status: BandcampStatus }
  | { readonly kind: "failed"; readonly error: Failure };

/** The one action that runs; every button is held while it does. */
export type Task = "pause" | "resume" | "sync" | "save";

export interface State {
  readonly look: Look;
  readonly busy: Task | null;
  /** The username as typed; null until the field is typed in, and then it shows the known one. */
  readonly typed: string | null;
  /**
   * The configured username from the last connected read that had one: an outage, or a Bandcamp that
   * says "", leaves it, so the field neither blanks nor is written until the name really changes.
   */
  readonly known: string;
  /** The cookie file chosen, sent with the next save. */
  readonly cookies: File | null;
  /** Saves done: the file field's key, so a save clears its choice. */
  readonly saves: number;
}

export type Action =
  | { type: "read"; status: BandcampStatus }
  | { type: "readFailed"; error: Failure }
  | { type: "pausePressed" }
  | { type: "syncPressed" }
  | { type: "savePressed" }
  | { type: "typed"; text: string }
  | { type: "chose"; files: File[] }
  | { type: "sent"; answer: unknown }
  | { type: "refused"; error: Failure };

export type Effect =
  | { type: "watch" } // start the poll, with a look now
  | { type: "look" } // look now, in place of the wait
  | { type: "post"; path: string }
  | { type: "configure"; username: string; cookies: File | null }
  | { type: "say"; text: string }; // a toast

const WHAT: Record<Task, string> = {
  pause: "pause downloads",
  resume: "resume downloads",
  sync: "sync",
  save: "save the configuration",
};

export function init(): Step<State, Effect> {
  return {
    state: { look: { kind: "loading" }, busy: null, typed: null, known: "", cookies: null, saves: 0 },
    effects: [{ type: "watch" }],
  };
}

const statusOf = ({ look }: State): BandcampStatus | null => (look.kind === "read" ? look.status : null);

/** The username in the field: what was typed, else the known one. */
export const username = (state: State): string => state.typed ?? state.known;

function said(task: Task, answer: unknown): string {
  if (task === "sync") {
    const r = answer as BandcampSync;
    return "Sync started: " + (r.new_items || 0) + " new of " + (r.total_items || 0) + " items";
  }
  return task === "save" ? "Configuration saved" : "";
}

export function update(state: State, action: Action): Step<State, Effect> {
  const stay = { state, effects: [] };
  const { busy } = state;
  const run = (task: Task, effect: Effect): Step<State, Effect> =>
    busy ? stay : { state: { ...state, busy: task }, effects: [effect] };
  switch (action.type) {
    case "read": {
      const { status } = action;
      const known = (status.connected && status.configured_username) || state.known;
      return { state: { ...state, look: { kind: "read", status }, known }, effects: [] };
    }
    case "readFailed":
      return { state: { ...state, look: { kind: "failed", error: action.error } }, effects: [] };
    case "pausePressed": {
      const s = bandcampSummary(statusOf(state));
      if (!s.connected) return stay;
      return s.paused
        ? run("resume", { type: "post", path: "/bandcamp/resume" })
        : run("pause", { type: "post", path: "/bandcamp/pause" });
    }
    case "syncPressed":
      return bandcampSummary(statusOf(state)).connected ? run("sync", { type: "post", path: "/bandcamp/sync" }) : stay;
    case "savePressed":
      // Only what was filled in is sent: a username alone keeps the saved cookies.
      return run("save", { type: "configure", username: username(state).trim(), cookies: state.cookies });
    case "typed":
      return { state: { ...state, typed: action.text }, effects: [] };
    case "chose":
      return { state: { ...state, cookies: action.files[0] ?? null }, effects: [] };
    case "sent": {
      if (!busy) return stay;
      const text = said(busy, action.answer);
      const saved = busy === "save" ? { cookies: null, saves: state.saves + 1 } : {};
      return {
        state: { ...state, ...saved, busy: null },
        effects: [...(text ? [{ type: "say" as const, text }] : []), { type: "look" }],
      };
    }
    case "refused":
      if (!busy) return stay;
      return {
        state: { ...state, busy: null },
        effects: [{ type: "say", text: failure(WHAT[busy], action.error) }, { type: "look" }],
      };
  }
}

const v = viewsOf<Action>();

function line({ look }: State): string {
  switch (look.kind) {
    case "loading":
      return "Loading…";
    case "read":
      return bandcampLine(look.status, null);
    case "failed":
      return bandcampLine(null, look.error);
  }
}

export function view(state: State): View<Action>[] {
  const s = bandcampSummary(statusOf(state));
  const held = state.busy !== null;
  return [
    v(
      "div",
      { class: "section", "aria-busy": held ? "true" : "false" },
      sectionHead<Action>("Status"),
      v("div", { role: "status" }, line(state)),
      v("div", { class: "sub" }, [s.counts, s.cookies].filter(Boolean).join(" · ")),
      v(
        "div",
        { class: "btn-row" },
        v("button", {
          class: "btn",
          type: "button",
          "data-paused": String(s.paused),
          disabled: disabledWhen(!s.connected || held),
          on: { click: { type: "pausePressed" } },
        }, s.pauseLabel),
        v("button", {
          class: "btn primary",
          type: "button",
          disabled: disabledWhen(!s.connected || held),
          on: { click: { type: "syncPressed" } },
        }, "Sync collection"),
      ),
      sectionHead<Action>("Configuration"),
      v(
        "form",
        { class: "settings-form", on: { submit: { type: "savePressed" } } },
        v(
          "div",
          { class: "field" },
          v("label", { for: "bc-cookies" }, "Cookie file"),
          v("input", {
            key: state.saves,
            id: "bc-cookies",
            type: "file",
            name: "cookies",
            accept: ".json,.txt,application/json,text/plain",
            "aria-describedby": "bc-cookies-hint",
            on: { change: (e) => ({ type: "chose", files: [...e.currentTarget.files ?? []] }) },
          }),
          v(
            "small",
            { id: "bc-cookies-hint", class: "sub" },
            "Your Bandcamp cookies exported from the browser, as a .json or Netscape .txt file.",
          ),
        ),
        v(
          "div",
          { class: "field" },
          v("label", { for: "bc-username" }, "Username"),
          v("input", {
            id: "bc-username",
            type: "text",
            name: "username",
            value: username(state),
            autocomplete: "username",
            spellcheck: "false",
            required: "required",
            pattern: "[A-Za-z0-9_\\-]+",
            title: "Letters, digits, _ and - only",
            on: { input: (e) => ({ type: "typed", text: e.currentTarget.value }) },
          }),
        ),
        v("div", { class: "btn-row" }, v("button", { class: "btn", type: "submit", disabled: disabledWhen(held) }, "Save")),
      ),
    ),
  ];
}

/** What the page needs from around it, so that tests can supply it. */
export interface World {
  readonly doc: HostDocument;
  /** The page's frame queue (pageFrames.ts): the renderer's frames, and when the app draws. */
  readonly frames: Frames;
  /** A toast. */
  readonly say: (text: string) => void;
  /** Gets what an update, view or draw threw. */
  readonly report: (error: unknown) => void;
  /** Timers for the polling; the browser's when not given. */
  readonly env?: Env;
}

/** The multipart body of a save: the username, and the cookie file when one was chosen. */
function form(username: string, cookies: File | null): FormData {
  const body = new FormData();
  if (cookies) body.append("cookies", cookies);
  body.append("username", username);
  return body;
}

/**
 * Runs the page on `body`, until the returned function is called: then the poll stops, and an answer
 * that comes later does nothing.
 */
export function bandcampPage(body: HostElement, world: World): () => void {
  let gone = false;
  let poller: ReturnType<typeof createPoller> | null = null;
  start({ init: init(), update, view }, {
    mount: (dispatch) => renderer(body, world.doc, (action) => gone || dispatch(action), { frames: world.frames }),
    schedule: world.frames.draw,
    report: world.report,
    run(effect, dispatch) {
      const act = (action: Action) => gone || dispatch(action);
      const send = (request: Promise<unknown>) =>
        request.then((answer) => act({ type: "sent", answer }), (error: Failure) => act({ type: "refused", error }));
      switch (effect.type) {
        case "watch":
          // A failure is only shown: the poller tries again at the same pace.
          poller = createPoller({
            fetch: () => api("/bandcamp/status"),
            onResult: (status: BandcampStatus) => act({ type: "read", status }),
            onError: (error: Failure) => act({ type: "readFailed", error }),
            intervalMs: POLL_MS,
            env: world.env ?? null,
          });
          poller.start();
          poller.poke(); // the first look is now, not an interval away
          break;
        case "look":
          poller?.poke();
          break;
        case "post":
          send(api(effect.path, { body: {} }));
          break;
        case "configure":
          send(api("/bandcamp/configure", { body: form(effect.username, effect.cookies) }));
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

/** The page at #/settings/bandcamp; the router calls what it returns when the page is left. */
export function viewBandcamp(root: HTMLElement): () => void {
  return bandcampPage(settingsPage(root, "Bandcamp", []), {
    doc: document,
    frames: pageFrames,
    say: toast,
    report: reportFault,
  });
}
