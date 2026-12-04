// Settings > Add music: upload tracks to the inbox and ingest what waits there.
import { api, confirmDlg, fill, h, icon, kicker, plural, toast } from "./core.js";
import { SETTINGS_LINK, pageHead } from "./collections.js";
import { emptyNote, failedNote } from "./lists.js";
import { failure, reason } from "./errors.js";
import { createPoller, lifetime } from "./poll.js";
import { attempt, confirmIrreversible } from "./destructive.js";
import { canActOn, doneRows, fileNote, inboxFiles, ingestSummary, ingestedOne, isConverting, uploadRows } from "./logic.js";

const MAX_ROWS = 200; // the inbox list shows this many; the rest is a count
const POLL_MS = 2000; // how often the list is read again while a conversion runs
const MAX_FAILS = 3; // failed polls in a row before the page says so and stops

const row = (icn, name, note, actions) => h("div", { role: "listitem" }, [h("span", { class: "ico" }, [icon(icn)]), h("span", { class: "ttl" }, [name, note ? h("small", { text: note }) : null]), actions ? h("div", { class: "btn-row" }, actions) : null]);
const list = (label, rows) => h("div", { class: "list", role: "list", "aria-label": label }, rows);

export function viewAddMusic(root) {
  pageHead(root, SETTINGS_LINK, "Add music");
  const results = h("div", { "aria-live": "polite" });
  const inbox = h("div");
  const head = h("div", { class: "section-head" });
  const input = h("input", { type: "file", id: "add-music-files", multiple: "", onchange: () => send() });
  const ingest = h("button", { class: "btn primary", onclick: () => ingestAll() }, [icon("download", "sm"), "Ingest all"]);
  const uploadBox = h("div", { class: "section" }, [
    h("label", { class: "field", for: "add-music-files" }, ["Upload music files or a ZIP", input]),
    results,
  ]);
  const heading = (count) => head.replaceChildren(h("h2", {}, ["Inbox", count == null ? null : " ", count == null ? null : kicker(count)]));
  heading(null);
  // The button stays outside the list a poll redraws, so it keeps its focus.
  root.appendChild(h("div", { class: "settings-wrap" }, [uploadBox, h("div", { class: "section" }, [head, inbox, h("div", { class: "btn-row", style: "margin-top:var(--s-4)" }, [ingest])])]));
  const life = lifetime();
  const busy = new Set(); // files with an Ingest or Remove in flight

  // Polls only while a conversion runs and the tab shows; quiet, retrying up to MAX_FAILS. loadInbox says Loading and fails fast.
  const poller = createPoller({
    fetch: () => api("/api/inbox"),
    onResult: draw,
    onGiveUp: (e) => {
      heading(null);
      inbox.replaceChildren(...failedNote("Couldn't load the inbox", e, () => loadInbox()));
    },
    intervalMs: POLL_MS,
    maxFails: MAX_FAILS,
    pauseWhenHidden: true,
  });
  life.onEnd(poller.stop);

  function loadInbox() {
    inbox.replaceChildren(h("div", { class: "empty", text: "Loading…" }));
    ingest.disabled = true;
    poller.poke({ failFast: true });
  }

  /** Draw the inbox from the answer. False when no conversion runs, so the polling rests. */
  function draw(data) {
    if (data.accept) input.accept = data.accept.join(","); // the server's ingest policy
    const files = inboxFiles(data);
    const done = doneRows(data);
    heading(files.length);
    const all = ingest.hasAttribute("aria-busy");
    ingest.disabled = !files.length || all; // a poll must not undo the in-flight guard
    const focused = inbox.contains(document.activeElement) && document.activeElement.getAttribute("aria-label");
    fill(
      inbox,
      files.length ? list("Inbox", files.slice(0, MAX_ROWS).map((f) => row(f.state === "failed" ? "close" : "upload", f.path, fileNote(f), canActOn(f) && !all ? fileActions(f) : null))) : emptyNote("The inbox is empty", "Uploaded files wait here until they are ingested."),
      files.length > MAX_ROWS ? h("div", { class: "sub", text: "and " + (files.length - MAX_ROWS) + " more" }) : null,
      done.length ? h("div", { class: "sub", text: "Recently ingested" }) : null,
      done.length ? list("Recently ingested", done.map((d) => row("check", d.name, d.text))) : null,
    );
    if (focused) inbox.querySelector('[aria-label="' + CSS.escape(focused) + '"]')?.focus();
    return isConverting(data);
  }

  async function send() {
    const files = Array.from(input.files);
    if (!files.length) return;
    input.disabled = true;
    results.replaceChildren(h("div", { class: "empty", text: "Uploading " + plural(files.length, "file") + "…" }));
    const form = new FormData();
    for (const f of files) form.append("files", f); // the field name `/upload` reads
    try {
      const rows = uploadRows(await api("/upload", { body: form }));
      if (!life.gone) {
        results.replaceChildren(list("Upload results", rows.map((r) => row(r.ok ? "check" : "close", r.name, r.text))));
      }
    } catch (e) {
      if (!life.gone) results.replaceChildren(emptyNote("Upload failed", reason(e)));
    } finally {
      input.disabled = false;
      input.value = "";
    }
    if (!life.gone) loadInbox();
  }

  function fileActions(f) {
    const act = (label, icn, cls, route, done, ask) => {
      const doing = {
        toast,
        perform: () => api(route, { body: { path: f.path } }),
        done,
        failWhat: label.toLowerCase() + " " + f.path,
        before: () => {
          busy.add(f.path);
          btn.disabled = true;
        },
        after: () => {
          busy.delete(f.path);
          if (!life.gone) poller.poke();
        },
      };
      const name = label + " " + f.path;
      const onclick = ask ? () => confirmIrreversible({ ...doing, confirm: confirmDlg, title: name + "?", what: "the file from the inbox", okLabel: label }) : () => attempt(doing);
      const btn = h("button", { class: "btn " + cls, "aria-label": name, disabled: busy.has(f.path), onclick }, [icon(icn, "sm"), label]);
      return btn;
    };
    return [act("Ingest", "download", "ghost", "/api/inbox/ingest", ingestedOne), act("Remove", "trash", "danger", "/api/inbox/delete", () => "Removed " + f.path, true)];
  }

  async function ingestAll() {
    ingest.disabled = true;
    ingest.setAttribute("aria-busy", "true");
    try {
      toast(ingestSummary(await api("/ingest-all", { method: "POST" })));
    } catch (e) {
      toast(failure("ingest", e));
    } finally {
      ingest.removeAttribute("aria-busy");
    }
    if (!life.gone) loadInbox();
  }

  poller.start();
  loadInbox();
  return life.end;
}
