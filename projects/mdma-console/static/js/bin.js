// The Bin (ADR-033): deleted playlists, newest first (the library's order), with Restore and Purge.
// A playlist deleted from its page lands here and can be undone at once (playlist.js uses
// `restoreBinned`). Restore answers 409 when the name is taken: the row then asks "Restore as…"
// with an input where the user types a name (core.js askName; the console never suggests one).
// Purge and Empty bin cannot be undone, so they confirm.
import { fill, h, icon, kicker, route, api, enc, plural, toast, confirmDlg, loadPlaylists, askName } from "./core.js";
import { isGone } from "./errors.js";
import { confirmIrreversible, runRestore } from "./destructive.js";
import { lifetime } from "./poll.js";
import { ago } from "./format.js";
import { pageHead } from "./collections.js";
import { emptyNote, failedNote } from "./lists.js";

/** The sentence for a restore whose name is taken, said once for every place that asks for another name. */
const taken = (name) => "There is already a playlist called “" + name + "”. Type another name.";

/** The sentences of the restore request's own failures, by status. */
export const RESTORE_OWN = { 404: "That playlist is no longer in the bin" };

/** Restore the binned playlist `id` under `as` when given, then reload the playlists: the library's answer ({ name }). A failure throws. */
export async function restoreRequest(id, as) {
  const done = await api("/api/bin/" + enc(id) + "/restore", { method: "POST", body: { as } });
  await loadPlaylists();
  return done;
}

/**
 * Restore the binned playlist `id`, under `as` when given. Resolves { name } (the playlists are
 * reloaded), { taken: true } when the name is taken (409), or undefined after toasting any other
 * failure.
 */
export async function restoreBinned(id, as) {
  const out = await runRestore(() => restoreRequest(id, as), { own: RESTORE_OWN });
  if (out.kind === "restored") return out.value;
  if (out.kind === "taken") return { taken: true };
  toast(out.text);
}

function viewBin(root) {
  const life = lifetime();
  const heading = pageHead(root, { href: "#/library/playlists", text: "Library" }, "Bin").querySelector("h1");
  const head = h("div", { class: "section-head", style: "margin-top:var(--s-3)" });
  const body = h("div");
  root.append(head, body);

  /** Draw the bin from the library; `refocus` moves the focus to the heading (a row has just gone). */
  async function draw(refocus) {
    let entries;
    try {
      entries = await api("/api/bin");
    } catch (e) {
      if (!life.gone) {
        head.replaceChildren();
        body.replaceChildren(...failedNote("Couldn't load the bin", e, () => draw(false)));
      }
      return;
    }
    if (life.gone) return;
    const count = h("h2", {}, ["Playlists ", kicker(entries.length)]);
    const onEmpty = () =>
      confirmIrreversible({
        confirm: confirmDlg,
        toast,
        title: "Empty the bin?",
        what: plural(entries.length, "playlist"),
        okLabel: "Empty bin",
        perform: () => api("/api/bin", { method: "DELETE" }),
        done: () => "Bin emptied",
        failWhat: "empty the bin",
        after: () => draw(true),
      });
    const empty = h("button", { class: "btn danger", onclick: onEmpty }, [icon("trash", "sm"), "Empty bin"]);
    fill(head, count, entries.length ? empty : null);
    if (entries.length) body.replaceChildren(h("div", { class: "list" }, entries.map(row)));
    else body.replaceChildren(emptyNote("The bin is empty", "Playlists you delete wait here until you purge them."));
    if (refocus) heading.focus();
  }

  function row(e) {
    const ask = h("div", { class: "bin-ask" });
    const restoreAs = (name) =>
      restoreBinned(e.id, name).then((res) => {
        if (!res) return false;
        if (res.taken) {
          toast(taken(name));
          return false;
        }
        toast("Restored as “" + res.name + "”");
        draw(true);
        return true;
      });
    const restore = async () => {
      restoreBtn.disabled = true;
      const res = await restoreBinned(e.id);
      restoreBtn.disabled = false;
      if (!res) return;
      if (res.taken) {
        toast(taken(e.name));
        askName(ask, restoreBtn, { label: "Restore as", placeholder: "Restore as…", submit: restoreAs });
      } else {
        toast("Restored “" + res.name + "”");
        draw(true);
      }
    };
    const purge = () =>
      confirmIrreversible({
        confirm: confirmDlg,
        toast,
        title: "Purge “" + e.name + "”?",
        what: "the playlist",
        okLabel: "Purge",
        perform: () => api("/api/bin/" + enc(e.id), { method: "DELETE" }),
        failWhat: "purge",
        ignore: isGone,
        after: () => draw(true),
      });
    const restoreBtn = h("button", { class: "btn", onclick: restore }, [icon("undo", "sm"), "Restore"]);
    return h("div", { class: "bin-row" }, [
      h("div", { class: "ttl" }, [e.name, h("small", { text: ago(e.binned_at_ms) + " · " + plural(e.entry_count, "song") })]),
      h("div", { class: "btn-row" }, [restoreBtn, h("button", { class: "btn danger", onclick: purge }, [icon("trash", "sm"), "Purge"])]),
      ask,
    ]);
  }

  draw(false);
  return life.end;
}

/** Register the bin's view. app.js calls it. */
export function init() {
  route("bin", viewBin, { nav: "bin" });
}
