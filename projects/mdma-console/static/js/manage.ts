// Library > Manage: upkeep of the library, one section per job. For now "Find duplicates" (ADR-013), on
// utsikt (ADR-073, #262 S5.5): the library's duplicate groups, paged; a person chooses which copies of
// each group to keep (the library preselects them) and merges a whole page with one click, a group at a
// time. Keeping copies records nothing; the toggles live in the state, by the group's winner, so they
// survive a scan but not a page load. A state, a pure update, a pure view; the scan, the confirms, each
// group's merge and the toasts are effects, as data, and `managePage` runs them. Everything decided or
// said is in duplicatesLogic.js. While a merge runs nothing else can change: every control is held and
// `update` refuses what would. Leaving the page during a run stops it after the group in flight (the
// node merges that one whatever the page does); the toast says what was merged and what was not tried.
import { type Step } from "./ui/app.js";
import { type HostElement } from "./ui/reconcile.js";
import { type View, viewsOf } from "./ui/view.js";
import { mountPage, mountRoot, type RootWorld } from "./pageRoots.js";
import { api } from "./core.js";
import { confirmDlg } from "./overlays.js";
import { toast } from "./toast.js";
import { route } from "./router.js";
import { type Failure, reason } from "./errors.js";
import { headPart } from "./pageHead.js";
import { pageWorld } from "./pageFrames.js";
import { failedNote, iconButton, loadingNote, note, sectionHead } from "./listViews.js";
import {
  CONFIRM_NOTE,
  type DuplicateGroup,
  type DuplicateMember,
  type Duplicates,
  failedOutcome,
  FINISH_LABEL,
  finishConfirm,
  foldRun,
  groupLine,
  groupTitle,
  groupWhy,
  keptCopies,
  LEFT_BEFORE_OK,
  leftText,
  leftTone,
  mergedOutcome,
  mergedText,
  mergedTone,
  mergeFailText,
  memberRow,
  NONE,
  overridden,
  overriddenNote,
  pageConfirm,
  pageNote,
  pagePlan,
  pagesOf,
  progressText,
  role,
  runText,
  runTone,
  SAFE_NOTE,
  sections,
  stopsRun,
  summaryText,
  toggled,
  unfinishedText,
} from "./duplicatesLogic.js";

/* ------------------------------------------------------------ the state */

/** What merging a page does, as worked out when it was asked. */
export type Plan = ReturnType<typeof pagePlan>;
/** One group's merge. */
export type MergeStep = Plan["steps"][number];
/** What one group's merge came to. */
export type Outcome = ReturnType<typeof mergedOutcome> | ReturnType<typeof failedOutcome>;

/** What the last merge said: a summary, a line per group, and whether anything was left undone. */
export interface Last {
  readonly text: string;
  readonly lines: readonly string[];
  readonly warn: boolean;
}

/** A page's merge under way: its groups, and what those merged so far came to. */
export interface Run {
  readonly steps: readonly MergeStep[];
  readonly outcomes: readonly Outcome[];
}

export interface State {
  /** The last scan; it stays while a later one loads or fails. */
  readonly answer: Duplicates | null;
  readonly loading: boolean;
  /** Why the last scan failed. */
  readonly failed: string | null;
  /** The kept copies a person chose, by the group's winner. */
  readonly toggles: Readonly<Record<string, string[]>>;
  /** The page shown, from 0. */
  readonly page: number;
  /** The confirm open: one at a time. */
  readonly asking: "page" | "finish" | null;
  readonly run: Run | null;
  /** Finish earlier merges is out. */
  readonly finishing: boolean;
  /** What the last merge said, shown over the list until the person scans or merges again. */
  readonly last: Last | null;
}

export type Action =
  | { type: "findPressed" } // Find duplicates, Look again, Try again
  | { type: "scanned"; answer: Duplicates }
  | { type: "scanFailed"; why: string }
  | { type: "toggled"; winner: string; hash: string }
  | { type: "paged"; to: number }
  | { type: "mergePressed" }
  | { type: "mergeConfirmed"; plan: Plan } // the confirm was answered OK
  | { type: "stepAnswered"; outcome: Outcome }
  | { type: "finishPressed" }
  | { type: "finishConfirmed" }
  | { type: "finished"; text: string; warn: boolean }
  | { type: "cancelled" }; // the confirm closed any other way

export type Effect =
  | { type: "scan" }
  | { type: "confirm"; title: string; text: string; ok: string; yes: Action; no: Action }
  /** One group's merge; `done` and `total` tell what a run left during it came to. */
  | { type: "merge"; step: MergeStep; done: readonly Outcome[]; total: number }
  | { type: "finish" }
  | { type: "say"; text: string; warn: boolean };

/** The page as it opens: nothing asked until the person presses Find duplicates. */
export function initial(): Step<State, Effect> {
  return {
    state: { answer: null, loading: false, failed: null, toggles: {}, page: 0, asking: null, run: null, finishing: false, last: null },
    effects: [],
  };
}

/** A merge is running: nothing may change the page, the toggles or the list meanwhile. */
const busyOf = (s: State): boolean => s.run !== null || s.finishing;

/** The groups of the page shown. */
const shownPage = (s: State): DuplicateGroup[] => (s.answer ? pagesOf(s.answer)[s.page] ?? [] : []);

/** The page number within the answer's pages. */
const clampPage = (answer: Duplicates, page: number): number => Math.max(0, Math.min(page, pagesOf(answer).length - 1));

/** A merge is over: say what it did, and scan again. */
const over = (s: State, last: Last): Step<State, Effect> => ({
  state: { ...s, run: null, finishing: false, last, loading: true, failed: null },
  effects: [{ type: "say", text: last.text, warn: last.warn }, { type: "scan" }],
});

const unchanged = (s: State): Step<State, Effect> => ({ state: s, effects: [] });

export function update(s: State, a: Action): Step<State, Effect> {
  switch (a.type) {
    case "findPressed":
      if (busyOf(s) || s.loading || s.asking) return unchanged(s);
      return { state: { ...s, loading: true, failed: null, last: null }, effects: [{ type: "scan" }] };
    case "scanned":
      return unchanged({ ...s, answer: a.answer, loading: false, failed: null, page: clampPage(a.answer, s.page) });
    case "scanFailed":
      return unchanged({ ...s, loading: false, failed: a.why });
    case "toggled": {
      const g = s.answer?.groups.find((g) => g.winner === a.winner);
      if (busyOf(s) || s.asking || !g) return unchanged(s);
      const next = toggled(g, s.toggles[g.winner], a.hash);
      if (!next) return { state: s, effects: [{ type: "say", text: "At least one copy stays kept.", warn: false }] };
      return unchanged({ ...s, toggles: { ...s.toggles, [g.winner]: next } });
    }
    case "paged":
      if (busyOf(s) || !s.answer) return unchanged(s);
      return unchanged({ ...s, page: clampPage(s.answer, a.to) });
    case "mergePressed": {
      if (busyOf(s) || s.asking || !s.answer) return unchanged(s);
      // The plan as it is when asked: the same one is confirmed and then run.
      const plan = pagePlan(shownPage(s), s.toggles);
      if (!plan.groups) return unchanged(s);
      const c = pageConfirm(plan);
      return {
        state: { ...s, asking: "page" },
        effects: [{ type: "confirm", title: c.title, text: c.text, ok: c.ok, yes: { type: "mergeConfirmed", plan }, no: { type: "cancelled" } }],
      };
    }
    case "mergeConfirmed": {
      if (busyOf(s) || !a.plan.steps.length) return unchanged(s);
      const total = a.plan.steps.length;
      return {
        state: { ...s, asking: null, last: null, run: { steps: a.plan.steps, outcomes: [] } },
        effects: [{ type: "merge", step: a.plan.steps[0], done: [], total }],
      };
    }
    case "stepAnswered": {
      if (!s.run) return unchanged(s);
      const { steps } = s.run;
      const outcomes = [...s.run.outcomes, a.outcome];
      if (stopsRun(a.outcome) || outcomes.length === steps.length) {
        const folded = foldRun(outcomes, steps.length);
        return over(s, { text: runText(folded), lines: outcomes.map((o) => o.text), warn: runTone(folded) === "warn" });
      }
      return {
        state: { ...s, run: { steps, outcomes } },
        effects: [{ type: "merge", step: steps[outcomes.length], done: outcomes, total: steps.length }],
      };
    }
    case "finishPressed": {
      if (busyOf(s) || s.asking || !s.answer || overridden(s.answer, s.toggles).length) return unchanged(s);
      const c = finishConfirm();
      return {
        state: { ...s, asking: "finish" },
        effects: [{ type: "confirm", title: c.title, text: c.text, ok: c.ok, yes: { type: "finishConfirmed" }, no: { type: "cancelled" } }],
      };
    }
    case "finishConfirmed":
      if (busyOf(s)) return unchanged(s);
      return { state: { ...s, asking: null, last: null, finishing: true }, effects: [{ type: "finish" }] };
    case "finished":
      if (!s.finishing) return unchanged(s);
      return over(s, { text: a.text, lines: [], warn: a.warn });
    case "cancelled":
      return unchanged({ ...s, asking: null });
  }
}

/* ------------------------------------------------------------ the view */

const v = viewsOf<Action>();

/** The views drawn, without the parts left out (null). */
const present = (views: (View<Action> | null)[]): View<Action>[] => views.filter((x): x is View<Action> => x !== null);

/** What the section says under its head. */
const INTRO = "Copies of the same audio, found by their fingerprints. Nothing changes until you merge.";

/** A copy's row: a toggle that keeps it, named by its label and described by its details. */
function copyView(g: DuplicateGroup, m: DuplicateMember, kept: string[], busy: boolean): View<Action> {
  const r = memberRow(m);
  const on = kept.includes(m.hash);
  const id = "dup-" + r.hash.replace(/^sha256:/, "");
  const details = [r.short, r.origin, r.quality, r.usage]
    .map((text, i) => ({ text, id: id + "-" + (i + 1), cls: i === 0 ? "dup-hash" : null }))
    .filter((d) => d.text);
  return v(
    "button",
    {
      key: m.hash,
      type: "button",
      class: "dup-row",
      "aria-pressed": on ? "true" : "false",
      // the last kept copy cannot be switched off, and nothing can while a merge runs
      "aria-disabled": busy || (on && kept.length === 1) ? "true" : "false",
      "aria-labelledby": id + "-0",
      "aria-describedby": details.map((d) => d.id).join(" "),
      "data-hash": m.hash,
      on: { click: { type: "toggled", winner: g.winner, hash: m.hash } },
    },
    v("span", { class: on ? "pill keep" : "pill", "aria-hidden": "true" }, role(kept, m)),
    v(
      "span",
      { class: "ttl keep-small" },
      v("span", { id: id + "-0" }, r.label),
      ...details.map((d) => v("small", { id: d.id, ...(d.cls ? { class: d.cls } : {}) }, d.text)),
    ),
  );
}

/** One duplicate group: its head, why, what its toggles do, and its copies. */
function groupView(g: DuplicateGroup, saved: string[] | undefined, busy: boolean): View<Action> {
  const kept = keptCopies(g, saved);
  const head = groupTitle(g, saved);
  return v(
    "div",
    { key: g.winner, class: "dup-group" },
    v("div", { class: "dup-head" }, v("b", {}, head.title), v("small", {}, head.copies + " · " + groupWhy(g)), v("small", { class: "dup-line" }, groupLine(g, saved))),
    v("div", { class: "list", role: "group", "aria-label": "Copies to keep: " + head.title }, g.members.map((m) => copyView(g, m, kept, busy))),
  );
}

/** A kind of group: its head, a note and the groups; nothing when there are none. */
function kindViews(title: string, text: string, groups: DuplicateGroup[], s: State, busy: boolean): View<Action>[] {
  if (!groups.length) return [];
  return [v("h3", { class: "dup-kind" }, title), v("p", { class: "dup-note" }, text), ...groups.map((g) => groupView(g, s.toggles[g.winner], busy))];
}

/** What the last merge said, and the run's progress: one live line, kept in every draw. */
function statusViews(s: State): View<Action>[] {
  const progress = s.run ? progressText(s.run.outcomes.length + 1, s.run.steps.length) : "";
  return present([
    s.last ? v("p", { key: "last", class: "dup-summary" + (s.last.warn ? " warn" : ""), role: "status" }, s.last.text) : null,
    s.last?.lines.length ? v("ul", { key: "lines", class: "dup-lines" }, s.last.lines.map((text) => v("li", {}, text))) : null,
    v("p", { key: "progress", class: "dup-summary", role: "status", "data-progress": "" }, ...(progress ? [progress] : [])),
  ]);
}

/** The scan's answer: the summary, finishing earlier merges, the pages, merging one, and the groups shown. */
function answerViews(s: State, answer: Duplicates, busy: boolean): View<Action>[] {
  const pages = pagesOf(answer);
  const page = pages[s.page] ?? [];
  const waiting = overridden(answer, s.toggles).length;
  const unfinished = unfinishedText(answer.unfinished);
  const unfinishedNote = unfinished ? v("p", { key: "unfinished", class: "dup-note" }, unfinished) : null;
  const finishRow = answer.unfinished
    ? v(
      "div",
      { key: "finish", class: "btn-row" },
      iconButton<Action>("check", FINISH_LABEL, "", { type: "finishPressed" }, { held: busy || waiting > 0, describedby: "dup-finish-note" }),
      v("small", { class: "dup-note", id: "dup-finish-note" }, overriddenNote(waiting)),
    )
    : null;
  if (!pages.length) return present([note(NONE[0], NONE[1]), unfinishedNote, finishRow]);
  const plan = pagePlan(page, s.toggles);
  const { confirm, safe } = sections({ groups: page, unfinished: 0 });
  const nav = pages.length > 1
    ? v(
      "div",
      { key: "nav", class: "btn-row" },
      v("button", { type: "button", class: "btn", disabled: busy || s.page === 0 ? "disabled" : "enabled", on: { click: { type: "paged", to: s.page - 1 } } }, "Previous"),
      v("span", { class: "dup-note" }, "Page " + (s.page + 1) + " of " + pages.length),
      v("button", { type: "button", class: "btn", disabled: busy || s.page === pages.length - 1 ? "disabled" : "enabled", on: { click: { type: "paged", to: s.page + 1 } } }, "Next"),
    )
    : null;
  return present([
    v("p", { key: "summary", class: "dup-summary" }, summaryText(answer)),
    unfinishedNote,
    finishRow,
    nav,
    v("div", { key: "merge", class: "btn-row" }, iconButton<Action>("check", "Merge this page", "", { type: "mergePressed" }, { held: busy || !plan.groups, describedby: "dup-page-note" })),
    v("p", { key: "page-note", class: "dup-note", id: "dup-page-note" }, pageNote(plan)),
    ...kindViews("Needs your decision", CONFIRM_NOTE, confirm, s, busy),
    ...kindViews("Safe to merge", SAFE_NOTE, safe, s, busy),
  ]);
}

export function view(s: State): View<Action>[] {
  const busy = busyOf(s);
  const results = s.loading
    ? [loadingNote<Action>("Looking for duplicates…")]
    : s.failed
    ? failedNote<Action>("Couldn't look for duplicates", s.failed, { type: "findPressed" }, busy)
    : s.answer
    ? answerViews(s, s.answer, busy)
    : [];
  return [
    sectionHead("Find duplicates", null, { spaced: true }),
    v("p", { class: "dup-note" }, INTRO),
    v("div", { class: "btn-row" }, iconButton<Action>("search", s.answer ? "Look again" : "Find duplicates", "", { type: "findPressed" }, { held: busy || s.loading })),
    v("div", {}, ...statusViews(s), ...results),
  ];
}

/* ------------------------------------------------------------ the effects */

/** What the page needs from around it, so that tests can supply it. */
export interface World extends RootWorld {
  /** A toast; `warn` when something was left undone. */
  readonly say: (text: string, warn: boolean) => void;
  /** Asks `title` with `text`: `yes` on `ok`, `no` on any other close (overlays.ts confirmDlg). */
  readonly confirm: (title: string, text: string, ok: string, yes: () => unknown, no: () => unknown) => unknown;
}

const SCAN = "/api/library/duplicates";
const MERGE = "/api/library/duplicates/merge";
const FINISH = "/api/library/duplicates/merge-automatic";

/**
 * Runs the page on `body`, until the returned function is called. A group's merge answered after that
 * starts no other and scans nothing; the toast tells what the run came to (`leftText`), as does a
 * Finish answered then. An OK answered after it sends nothing, and the toast says so.
 */
export function managePage(body: HostElement, world: World): () => void {
  return mountRoot(body, { init: initial(), update, view }, world, (effect, act, at) => {
    const fail = (error: unknown) => world.report(error);
    switch (effect.type) {
      case "scan":
        api(SCAN).then(
          (answer: Duplicates) => act({ type: "scanned", answer }),
          (error: unknown) => act({ type: "scanFailed", why: reason(error as Failure) }),
        ).catch(fail);
        break;
      case "confirm": {
        const { yes, no } = effect;
        // an OK after leaving sends nothing, and says so
        world.confirm(effect.title, effect.text, effect.ok, () => (at.gone() ? world.say(LEFT_BEFORE_OK, false) : act(yes)), () => act(no));
        break;
      }
      case "merge": {
        const { step, done, total } = effect;
        // an answer that can't be read is a failure of that group, told as one
        api(MERGE, { body: step.request })
          .then((answer) => mergedOutcome(step, answer) as Outcome)
          .catch((error) => failedOutcome(step, error as Failure))
          .then((outcome) => {
            if (!at.gone()) return act({ type: "stepAnswered", outcome });
            const folded = foldRun([...done, outcome], total);
            world.say(leftText(folded), leftTone(folded) === "warn");
          })
          .catch(fail);
        break;
      }
      case "finish":
        api(FINISH, { method: "POST" })
          .then((answer) => ({ text: mergedText(answer), warn: mergedTone(answer) === "warn" }))
          // after leaving nothing is scanned again, so the refusal does not say the list is refreshed
          .catch((error) => ({ text: mergeFailText(error as Failure, at.gone() ? "" : undefined), warn: true }))
          .then((told) => (at.gone() ? world.say(told.text, told.warn) : act({ type: "finished", ...told })))
          .catch(fail);
        break;
      case "say":
        world.say(effect.text, effect.warn);
        break;
    }
  }).stop;
}

/** The Manage page; the router calls what it returns when the page is left. */
function viewManage(root: HTMLElement): () => void {
  const world = pageWorld();
  return mountPage(root as unknown as HostElement, [headPart({ href: "#/library", text: "Library" }, "Manage", world), (body) => managePage(body, {
    ...world,
    say: (text, warn) => toast(text, null, undefined, { warn }),
    confirm: (title, text, ok, yes, no) => confirmDlg(title, text, ok, yes, { onCancel: no }),
  })], document);
}

/** Register the Manage page. app.js calls it. */
export function init(): void {
  route("manage", viewManage, { nav: "library" });
}
