// Library > Manage: upkeep of the library, one section per job. For now "Find duplicates" (ADR-013):
// the library's duplicate groups, the copy it would keep and why a group needs a person's decision;
// a person chooses the copy to keep and merges a group, or merges every safe group at once. Archive
// and bin may join here later. Everything it says is in duplicatesLogic.js; this file draws and asks
// the node.
import { h, icon, route, api, toast, confirmDlg } from "./core.js";
import { lifetime } from "./poll.js";
import { pageHead } from "./collections.js";
import { emptyNote, failedNote } from "./lists.js";
import { confirmIrreversible } from "./destructive.js";
import { sections, summaryText, unfinishedText, groupTitle, groupWhy, memberRow, role, keptCopy, mergeRequest, mergeConfirm, mergeAllConfirm, mergeAllState, mergedText, mergedTone, mergeFailText, SAFE_NOTE, CONFIRM_NOTE, NONE } from "./duplicatesLogic.js";

/**
 * One duplicate group: its head, why, the copies as a radio group (the one to keep is checked,
 * the library's choice first) and a Merge button. `merge(g, keep)` merges it; `chose(g, keep)`
 * hears every change of the choice.
 */
function groupCard(g, merge, chose) {
  const { title, copies } = groupTitle(g);
  let keep = keptCopy(g);
  const radios = [];
  const pick = (hash, focus) => {
    keep = hash;
    for (const [i, r] of radios.entries()) {
      const on = r.dataset.hash === keep;
      r.setAttribute("aria-checked", String(on));
      r.tabIndex = on ? 0 : -1;
      r.querySelector(".pill").textContent = role(g, g.members[i], keep);
      r.querySelector(".pill").classList.toggle("keep", on);
      if (on && focus) r.focus();
    }
    chose(g, keep);
  };
  const onkey = (e) => {
    const i = radios.findIndex((r) => r.dataset.hash === keep);
    const step = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[e.key];
    if (step) pick(radios[(i + step + radios.length) % radios.length].dataset.hash, true);
    else if (e.key !== " " && e.key !== "Enter") return;
    e.preventDefault();
  };
  for (const m of g.members) {
    const r = memberRow(g, m);
    radios.push(
      h("div", { class: "dup-row", role: "radio", "aria-checked": "false", tabindex: "-1", "data-hash": r.hash, onclick: () => pick(r.hash, true), onkeydown: onkey }, [
        h("span", { class: "pill", "aria-hidden": "true", text: r.role }),
        h("div", { class: "ttl keep-small" }, [
          r.label,
          h("small", { class: "dup-hash", text: r.short }),
          h("small", { text: r.origin }),
          r.quality ? h("small", { text: r.quality }) : null,
          h("small", { text: r.usage }),
        ]),
      ]),
    );
  }
  pick(keep, false);
  return h("div", { class: "dup-group" }, [
    h("div", { class: "dup-head" }, [h("b", { text: title }), h("small", { text: copies + " · " + groupWhy(g) })]),
    h("div", { class: "list", role: "radiogroup", "aria-label": "Copy to keep: " + title }, radios),
    h("div", { class: "btn-row" }, [h("button", { class: "btn", "aria-label": "Merge the copies of “" + title + "”", onclick: () => merge(g, keep) }, [icon("check", "sm"), "Merge"])]),
  ]);
}

/** A kind of group: its head, a note, an optional action and the cards; nothing when there are none. */
function kind(title, note, groups, merge, chose, action) {
  if (!groups.length) return [];
  return [h("h3", { class: "dup-kind", text: title }), h("p", { class: "dup-note", text: note }), action || "", ...groups.map((g) => groupCard(g, merge, chose))];
}

/** The "Find duplicates" section: a button that asks the library, what it answered, and merging. */
function duplicatesSection(container, life) {
  const out = h("div", { "aria-live": "polite" });
  const btn = h("button", { class: "btn", onclick: () => find() }, [icon("search", "sm"), "Find duplicates"]);
  container.append(
    h("div", { class: "section-head", style: "margin-top:var(--s-3)" }, [h("h2", { text: "Find duplicates" })]),
    h("p", { class: "dup-note", text: "Copies of the same audio, found by their fingerprints. Nothing changes until you merge." }),
    h("div", { class: "btn-row" }, [btn]),
    out,
  );
  /** What the last merge did or why it failed, shown over the refreshed list. */
  let last = "";
  /** Whether that is a warning (something left undone, or a failure). */
  let warn = false;

  /** Ask before merging; say what happened (toast and page), then look again. */
  const merging = (confirm, perform) =>
    confirmIrreversible({
      confirm: confirmDlg,
      title: confirm.title,
      text: confirm.text,
      okLabel: confirm.ok,
      toast: (msg) => {
        last = msg;
        toast(msg, null, undefined, { warn });
      },
      perform,
      failWhat: "merge",
      done: (r) => {
        warn = mergedTone(r) === "warn";
        return mergedText(r);
      },
      reasons: (e) => {
        warn = true;
        return mergeFailText(e);
      },
      after: () => (life.gone ? null : find()),
    });
  const mergeGroup = (g, keep) => merging(mergeConfirm(g, keep), () => api("/api/library/duplicates/merge", { body: mergeRequest(g, keep) }));
  const mergeAll = (n) => merging(mergeAllConfirm(n), () => api("/api/library/duplicates/merge-automatic", { method: "POST" }));

  async function find() {
    btn.disabled = true;
    out.replaceChildren(h("p", { class: "dup-note", text: "Looking for duplicates…" }));
    let answer;
    try {
      answer = await api("/api/library/duplicates");
    } catch (e) {
      if (life.gone) return;
      btn.disabled = false;
      out.replaceChildren(...failedNote("Couldn't look for duplicates", e, find));
      return;
    }
    if (life.gone) return;
    btn.disabled = false;
    btn.lastChild.textContent = "Look again";
    const { confirm, safe } = sections(answer);
    const lastNote = last ? h("p", { class: "dup-summary" + (warn ? " warn" : ""), role: "status", text: last }) : "";
    last = "";
    const unfinished = unfinishedText(answer.unfinished);
    // Only "Merge all" (the library's apply) finishes earlier merges: without safe groups, a button of its own.
    const finish = unfinished && !safe.length ? h("div", { class: "btn-row" }, [h("button", { class: "btn", onclick: () => mergeAll(0) }, [icon("check", "sm"), "Finish them"])]) : "";
    if (!confirm.length && !safe.length) {
      out.replaceChildren(lastNote, emptyNote(...NONE), unfinished ? h("p", { class: "dup-note", text: unfinished }) : "", finish);
      return;
    }
    // "Merge all" keeps the library's choice in every safe group: it waits while another copy is chosen in any.
    const chosen = {};
    const allBtn = h("button", { class: "btn", onclick: () => mergeAll(safe.length) }, [icon("check", "sm"), "Merge all " + safe.length]);
    const allNote = h("p", { class: "dup-note", id: "dup-all-note" });
    const all = h("div", {}, [h("div", { class: "btn-row" }, [allBtn]), allNote]);
    const chose = (g, keep) => {
      if (!g.automatic) return;
      chosen[g.winner] = keep;
      const { enabled, note } = mergeAllState(safe, chosen);
      allBtn.disabled = !enabled;
      allNote.textContent = note;
      if (note) allBtn.setAttribute("aria-describedby", "dup-all-note");
      else allBtn.removeAttribute("aria-describedby");
    };
    out.replaceChildren(
      lastNote,
      h("p", { class: "dup-summary", text: summaryText(answer) }),
      unfinished ? h("p", { class: "dup-note", text: unfinished }) : "",
      finish,
      ...kind("Needs your decision", CONFIRM_NOTE, confirm, mergeGroup, chose),
      ...kind("Safe to merge", SAFE_NOTE, safe, mergeGroup, chose, all),
    );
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
