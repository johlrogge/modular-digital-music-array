// Library > Manage: upkeep of the library, one section per job. For now "Find duplicates" (ADR-013),
// read only: the library's duplicate groups, the copy it would keep and why a group needs a person's
// decision. Merging comes next; archive and bin may join here later. Everything it says is in
// duplicatesLogic.js; this file draws and asks the node.
import { h, icon, route, api } from "./core.js";
import { lifetime } from "./poll.js";
import { pageHead } from "./collections.js";
import { emptyNote, failedNote } from "./lists.js";
import { sections, summaryText, unfinishedText, groupTitle, groupWhy, memberRow, SAFE_NOTE, CONFIRM_NOTE, NONE } from "./duplicatesLogic.js";

/** One duplicate group: its head, why, and a row per copy (the kept one first). */
function groupCard(g) {
  const { title, copies } = groupTitle(g);
  const rows = g.members.map((m) => {
    const r = memberRow(g, m);
    return h("div", { class: "dup-row" }, [
      h("span", { class: "pill" + (r.role === "Keep" ? " keep" : ""), text: r.role }),
      h("div", { class: "ttl keep-small" }, [
        r.label,
        h("small", { text: r.origin }),
        r.quality ? h("small", { text: r.quality }) : null,
        h("small", { text: r.usage }),
      ]),
    ]);
  });
  return h("div", { class: "dup-group" }, [
    h("div", { class: "dup-head" }, [h("b", { text: title }), h("small", { text: copies + " · " + groupWhy(g) })]),
    h("div", { class: "list" }, rows),
  ]);
}

/** A kind of group: its head, a note and the cards; nothing when there are none. */
function kind(title, note, groups) {
  if (!groups.length) return [];
  return [h("h3", { class: "dup-kind", text: title }), h("p", { class: "dup-note", text: note }), ...groups.map(groupCard)];
}

/** The "Find duplicates" section: a button that asks the library, and what it answered. */
function duplicatesSection(container, life) {
  const out = h("div", { "aria-live": "polite" });
  const btn = h("button", { class: "btn", onclick: () => find() }, [icon("search", "sm"), "Find duplicates"]);
  container.append(
    h("div", { class: "section-head", style: "margin-top:var(--s-3)" }, [h("h2", { text: "Find duplicates" })]),
    h("p", { class: "dup-note", text: "Copies of the same audio, found by their fingerprints. Nothing is changed." }),
    h("div", { class: "btn-row" }, [btn]),
    out,
  );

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
    const unfinished = unfinishedText(answer.unfinished);
    if (!confirm.length && !safe.length) {
      out.replaceChildren(emptyNote(...NONE), unfinished ? h("p", { class: "dup-note", text: unfinished }) : "");
      return;
    }
    out.replaceChildren(
      h("p", { class: "dup-summary", text: summaryText(answer) }),
      unfinished ? h("p", { class: "dup-note", text: unfinished }) : "",
      ...kind("Needs your decision", CONFIRM_NOTE, confirm),
      ...kind("Safe to merge", SAFE_NOTE, safe),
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
