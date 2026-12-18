// Library > Manage: upkeep of the library, one section per job. For now "Find duplicates" (ADR-013):
// the library's duplicate groups, paged; a person chooses which copies of each group to keep (the
// library preselects the best) and merges a whole page with one click. Keeping copies records
// nothing. Archive and bin may join here later. Everything it says is in duplicatesLogic.js; this
// file draws and asks the node.
import { h, route, api, toast, confirmDlg } from "./core.js";
import { exclusive } from "./flow.js";
import { lifetime } from "./poll.js";
import { btn, emptyNote, failedNote, loadingNote, pageHead, sectionHead } from "./lists.js";
import { confirmIrreversible } from "./destructive.js";
import {
  sections,
  pagesOf,
  pagePlan,
  pageConfirm,
  pageNote,
  finishConfirm,
  overridden,
  overriddenNote,
  progressText,
  mergedOutcome,
  failedOutcome,
  stopsRun,
  foldRun,
  runText,
  runTone,
  summaryText,
  unfinishedText,
  FINISH_LABEL,
  groupTitle,
  groupWhy,
  groupLine,
  memberRow,
  role,
  keptCopies,
  toggled,
  mergedText,
  mergedTone,
  mergeFailText,
  SAFE_NOTE,
  CONFIRM_NOTE,
  NONE,
} from "./duplicatesLogic.js";

/** Ids for the labels and details of the copies' rows. */
let uid = 0;

/**
 * One duplicate group: its head, why, what its toggles do, and the copies, each with a Keep toggle
 * (the library's preselection to start with). `toggles` holds the kept copies by the group's
 * winner; `changed()` hears every change; `busy()` says a merge is running (nothing changes then).
 */
function groupCard(g, toggles, changed, busy) {
  const head = h("b");
  const line = h("small", { class: "dup-line" });
  const rows = [];
  const draw = () => {
    const kept = keptCopies(g, toggles[g.winner]);
    head.textContent = groupTitle(g, toggles[g.winner]).title;
    for (const [i, r] of rows.entries()) {
      const on = kept.includes(g.members[i].hash);
      r.setAttribute("aria-checked", String(on));
      // the last kept copy cannot be switched off
      r.setAttribute("aria-disabled", String(on && kept.length === 1));
      r.querySelector(".pill").textContent = role(kept, g.members[i]);
      r.querySelector(".pill").classList.toggle("keep", on);
    }
    line.textContent = groupLine(g, toggles[g.winner]);
  };
  const flip = (hash) => {
    if (busy()) return;
    const next = toggled(g, toggles[g.winner], hash);
    if (!next) return toast("At least one copy stays kept.");
    toggles[g.winner] = next;
    draw();
    changed();
  };
  for (const m of g.members) {
    const r = memberRow(m);
    const [label, ...details] = [r.label, r.short, r.origin, r.quality, r.usage].map((text, i) => (text ? h(i ? "small" : "span", { id: "dup-" + ++uid, class: i === 1 ? "dup-hash" : "", text }) : null));
    const onkey = (e) => {
      if (e.key !== " " && e.key !== "Enter") return;
      e.preventDefault();
      flip(r.hash);
    };
    rows.push(
      h(
        "div",
        {
          class: "dup-row",
          role: "checkbox",
          "aria-checked": "false",
          "aria-labelledby": label.id,
          "aria-describedby": details.filter(Boolean).map((d) => d.id).join(" "),
          tabindex: "0",
          "data-hash": r.hash,
          onclick: () => flip(r.hash),
          onkeydown: onkey,
        },
        [h("span", { class: "pill", "aria-hidden": "true" }), h("div", { class: "ttl keep-small" }, [label, ...details])],
      ),
    );
  }
  draw();
  return h("div", { class: "dup-group" }, [
    h("div", { class: "dup-head" }, [head, h("small", { text: groupTitle(g).copies + " · " + groupWhy(g) }), line]),
    h("div", { class: "list", role: "group", "aria-label": "Copies to keep: " + head.textContent }, rows),
  ]);
}

/** A kind of group: its head, a note and the cards; nothing when there are none. */
function kind(title, note, groups, toggles, changed, busy) {
  if (!groups.length) return [];
  return [h("h3", { class: "dup-kind", text: title }), h("p", { class: "dup-note", text: note }), ...groups.map((g) => groupCard(g, toggles, changed, busy))];
}

/** The "Find duplicates" section: a button that asks the library, what it answered, and merging. */
function duplicatesSection(container, life) {
  const out = h("div");
  const findBtn = btn("search", "Find duplicates", { onclick: () => busy() || find() });
  container.append(
    sectionHead("Find duplicates", { spaced: true }),
    h("p", { class: "dup-note", text: "Copies of the same audio, found by their fingerprints. Nothing changes until you merge." }),
    h("div", { class: "btn-row" }, [findBtn]),
    out,
  );
  /** The kept copies a person chose, by the group's winner: they survive a scan, not a page load. */
  const toggles = {};
  /** The last scan, and the page of it shown. */
  let answer = null;
  let pageNo = 0;
  /** A page is being merged: nothing else may change the page, the toggles or the list meanwhile. */
  const merging = exclusive();
  const busy = merging.busy;
  /** What the run says it is doing: one element every draw includes, updated in place per step. */
  const progress = h("p", { class: "dup-summary", role: "status", hidden: true });
  const say = (text) => {
    progress.textContent = text;
    progress.hidden = !text;
  };
  /** What the last merge did, shown over the refreshed list: a summary, a line per group, a warning or not. */
  let last = { text: "", lines: [], warn: false };

  /** What the last merge said, once: its summary and a line per group. */
  const lastParts = () => {
    const parts = [
      last.text ? h("p", { class: "dup-summary" + (last.warn ? " warn" : ""), role: "status", text: last.text }) : "",
      last.lines.length ? h("ul", { class: "dup-lines" }, last.lines.map((text) => h("li", { text }))) : "",
    ];
    last = { text: "", lines: [], warn: false };
    return parts;
  };

  /** Finish the earlier merges (the library's apply): ask first, say what happened, scan again. */
  const finish = () => {
    if (busy()) return;
    const confirm = finishConfirm();
    confirmIrreversible({
      confirm: confirmDlg,
      title: confirm.title,
      text: confirm.text,
      okLabel: confirm.ok,
      toast: (msg) => {
        last = { ...last, text: msg };
        toast(msg, null, undefined, { warn: last.warn });
      },
      perform: () => api("/api/library/duplicates/merge-automatic", { method: "POST" }),
      failWhat: "merge",
      done: (r) => {
        last = { text: "", lines: [], warn: mergedTone(r) === "warn" };
        return mergedText(r);
      },
      reasons: (e) => {
        last = { text: "", lines: [], warn: true };
        return mergeFailText(e);
      },
      after: () => (life.gone ? null : find()),
    });
  };

  /** Merge the page's groups one at a time, say what happened to each, then scan once. */
  async function run(plan) {
    const outcomes = await merging.run(async () => {
      const done = [];
      try {
        say(progressText(1, plan.steps.length));
        draw();
        for (const [i, step] of plan.steps.entries()) {
          if (life.gone) return null;
          say(progressText(i + 1, plan.steps.length));
          let outcome;
          try {
            outcome = mergedOutcome(step, await api("/api/library/duplicates/merge", { body: step.request }));
          } catch (e) {
            outcome = failedOutcome(step, e);
          }
          done.push(outcome);
          if (stopsRun(outcome)) break;
        }
      } finally {
        say("");
      }
      return done;
    });
    if (!outcomes) return; // another merge is running, or the page went
    const folded = foldRun(outcomes, plan.steps.length);
    last = { text: runText(folded), lines: outcomes.map((o) => o.text), warn: runTone(folded) === "warn" };
    toast(last.text, null, undefined, { warn: last.warn });
    if (!life.gone) await find();
  }

  /** The page shown: its groups and what can be done with them. */
  function draw() {
    if (life.gone) return;
    findBtn.disabled = busy();
    const pages = pagesOf(answer);
    pageNo = Math.min(pageNo, Math.max(pages.length - 1, 0));
    const page = pages[pageNo] || [];
    const { confirm, safe } = sections({ groups: page, unfinished: 0 });
    const mergeBtn = btn("check", "Merge this page", { onclick: () => ask() });
    const note = h("p", { class: "dup-note", id: "dup-page-note" });
    mergeBtn.setAttribute("aria-describedby", "dup-page-note");
    const finishBtn = btn("check", FINISH_LABEL, { "aria-describedby": "dup-finish-note", onclick: finish });
    const finishNote = h("small", { class: "dup-note", id: "dup-finish-note" });
    /** What the toggles allow: merging the page, and finishing earlier merges (which ignores them). */
    const sync = () => {
      const plan = pagePlan(page, toggles);
      mergeBtn.disabled = busy() || !plan.groups;
      note.textContent = pageNote(plan);
      const waiting = overridden(answer, toggles).length;
      finishBtn.disabled = busy() || waiting > 0;
      finishNote.textContent = overriddenNote(waiting);
    };
    const ask = () => {
      if (busy()) return;
      const plan = pagePlan(page, toggles);
      const c = pageConfirm(plan);
      confirmDlg(c.title, c.text, c.ok, () => run(plan));
    };
    const go = (to) => () => {
      if (busy()) return;
      pageNo = to;
      draw();
    };
    const nav =
      pages.length > 1
        ? h("div", { class: "btn-row" }, [
            h("button", { class: "btn", disabled: busy() || pageNo === 0, onclick: go(pageNo - 1) }, ["Previous"]),
            h("span", { class: "dup-note", text: "Page " + (pageNo + 1) + " of " + pages.length }),
            h("button", { class: "btn", disabled: busy() || pageNo === pages.length - 1, onclick: go(pageNo + 1) }, ["Next"]),
          ])
        : "";
    const unfinished = unfinishedText(answer.unfinished);
    const finishRow = answer.unfinished ? h("div", { class: "btn-row" }, [finishBtn, finishNote]) : "";
    const status = [...lastParts(), progress];
    if (!pages.length) {
      out.replaceChildren(...status, emptyNote(...NONE), unfinished ? h("p", { class: "dup-note", text: unfinished }) : "", finishRow);
      sync();
      return;
    }
    out.replaceChildren(
      ...status,
      h("p", { class: "dup-summary", text: summaryText(answer) }),
      unfinished ? h("p", { class: "dup-note", text: unfinished }) : "",
      finishRow,
      nav,
      h("div", { class: "btn-row" }, [mergeBtn]),
      note,
      ...kind("Needs your decision", CONFIRM_NOTE, confirm, toggles, sync, busy),
      ...kind("Safe to merge", SAFE_NOTE, safe, toggles, sync, busy),
    );
    sync();
  }

  async function find() {
    findBtn.disabled = true;
    out.replaceChildren(loadingNote("Looking for duplicates…"));
    try {
      answer = await api("/api/library/duplicates");
    } catch (e) {
      if (life.gone) return;
      findBtn.disabled = busy();
      out.replaceChildren(...lastParts(), ...failedNote("Couldn't look for duplicates", e, find));
      return;
    }
    if (life.gone) return;
    findBtn.lastChild.textContent = "Look again";
    draw();
  }
}

function viewManage(root) {
  const life = lifetime();
  pageHead(root, { href: "#/library", text: "Library" }, "Manage");
  const body = h("div");
  root.append(body);
  duplicatesSection(body, life);
  return life.end;
}

/** Register the Manage page. app.js calls it. */
export function init() {
  route("manage", viewManage, { nav: "library" });
}
