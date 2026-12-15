// The Bin's playlist parts (ADR-033) and the section every kind of bin is drawn with (ADR-055).
// A playlist deleted from its page lands in the bin and can be undone at once (playlist.js uses
// `restoreBinned`). Restore answers 409 when the name is taken: the row then asks "Restore as…"
// with an input where the user types a name (core.js askName; the console never suggests one).
// Purge cannot be undone, so it confirms. The page that holds the sections is binView.js.
import { h, icon, kicker, api, enc, plural, toast, confirmDlg, loadPlaylists, askName } from "./core.js";
import { isGone } from "./errors.js";
import { confirmIrreversible, runRestore } from "./destructive.js";
import { ago } from "./format.js";
import { emptyNote, failedNote } from "./lists.js";

/** The sentence for a restore whose name is taken, said once for every place that asks for another name. */
const taken = (name) => "There is already a playlist called “" + name + "”. Type another name.";

/** The sentences of the restore request's own failures, by status. */
export const PLAYLIST_RESTORE_OWN = { 404: "That playlist is no longer in the bin" };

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
  const out = await runRestore(() => restoreRequest(id, as), { own: PLAYLIST_RESTORE_OWN });
  if (out.kind === "restored") return out.value;
  if (out.kind === "taken") return { taken: true };
  toast(out.text);
}

/**
 * One kind's section of a bin page, said once for every kind: a head with the kind and its count,
 * and the rows (or a note when there are none) drawn into `container`. `kind` heads the section
 * ("Playlists"); `load()` resolves the list; `row(item, draw, life)` is a row's node (`draw(true)`
 * redraws and moves the focus (`focus()`) after a row has gone; `life.onEnd(fn)` stops what the row
 * started); `note` is the empty section's [title, text]. `absent(e)` turns a failed load into a note
 * [title, text] (a source that is not running) or null. `onLoaded(list)` is told what the section holds
 * after each draw, `onLoaded(null, "absent" | "failed")` when it could not be read. Returns { draw }.
 */
export function binSection(container, { life, kind, load, row, note, absent = () => null, onLoaded = () => {}, focus = () => {} }) {
  const head = h("div", { class: "section-head", style: "margin-top:var(--s-3)" });
  const body = h("div");
  container.append(head, body);

  async function draw(refocus) {
    let list;
    try {
      list = await load();
    } catch (e) {
      if (life.gone) return;
      const why = absent(e);
      head.replaceChildren(h("h2", { text: kind }));
      body.replaceChildren(...(why ? [emptyNote(...why)] : failedNote("Couldn't load " + kind.toLowerCase(), e, () => draw(false))));
      onLoaded(null, why ? "absent" : "failed");
      return;
    }
    if (life.gone) return;
    head.replaceChildren(h("h2", {}, [kind + " ", kicker(list.length)]));
    if (list.length) body.replaceChildren(h("div", { class: "list" }, list.map((item) => row(item, draw, life))));
    else body.replaceChildren(emptyNote(...note));
    onLoaded(list);
    if (refocus) focus();
  }

  return { draw };
}

/** A binned playlist's row: Restore (asking for another name when it is taken) and Purge. */
export function playlistBinRow(e, draw) {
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
  const restoreBtn = h("button", { class: "btn", "aria-label": "Restore “" + e.name + "”", onclick: restore }, [icon("undo", "sm"), "Restore"]);
  return h("div", { class: "bin-row" }, [
    h("div", { class: "ttl keep-small" }, [e.name, h("small", { text: ago(e.binned_at_ms) + " · " + plural(e.entry_count, "song") })]),
    h("div", { class: "btn-row" }, [restoreBtn, h("button", { class: "btn danger", "aria-label": "Purge “" + e.name + "”", onclick: purge }, [icon("trash", "sm"), "Purge"])]),
    ask,
  ]);
}

/** What the playlist bin shows when it is empty ([title, text]). */
export const PLAYLIST_BIN_NOTE = ["No playlists in the bin", "Playlists you delete wait here until you purge them."];
