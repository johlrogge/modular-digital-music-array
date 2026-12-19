// Settings > Add music: upload tracks to the inbox and ingest what waits there.
import { api, call, confirmDlg, fill, h, icon, toast } from "./core.js";
import { btn, emptyNote, failedNote, holding, loadingNote, sectionHead, settingsPage, titleCell } from "./lists.js";
import { exclusive } from "./flow.js";
import { createPoller, lifetime } from "./poll.js";
import { attempt, confirmIrreversible } from "./destructive.js";
import { canActOn, doneRows, fileNote, inboxFiles, ingestSummary, ingestedOne, isConverting, shown, tooLarge, uploadName, uploadPath, uploadRow } from "./logic.js";

const MAX_ROWS = 200; // the inbox list shows this many; the rest is a count
const POLL_MS = 2000; // how often the list is read again while a conversion runs
const MAX_FAILS = 3; // failed polls in a row before the page says so and stops

const row = (icn, name, note, actions) => h("div", { role: "listitem" }, [h("span", { class: "ico" }, [icon(icn)]), titleCell(name, note), actions ? h("div", { class: "btn-row" }, actions) : null]);
const list = (label, rows) => h("div", { class: "list", role: "list", "aria-label": label }, rows);

export function viewAddMusic(root) {
  const results = h("div", { "aria-live": "polite" });
  const inbox = h("div");
  const head = h("div");
  const input = h("input", { type: "file", id: "add-music-files", multiple: "", onchange: () => send() });
  const ingest = btn("download", "Ingest all", { class: "primary", onclick: () => ingestAll() });
  const ingestRow = h("div", { class: "btn-row", style: "margin-top:var(--s-4)" }, [ingest]);
  const ingesting = exclusive(holding(ingestRow)); // Ingest all is one request at a time
  const uploadBox = h("div", { class: "section" }, [
    h("label", { class: "field", for: "add-music-files" }, ["Upload music files or a ZIP", input]),
    results,
  ]);
  const heading = (count) => head.replaceChildren(sectionHead("Inbox", { count }));
  heading(null);
  // The button stays outside the list a poll redraws, so it keeps its focus.
  settingsPage(root, "Add music", [uploadBox, h("div", { class: "section" }, [head, inbox, ingestRow])]);
  const life = lifetime();
  const busy = new Set(); // files with an Ingest or Remove in flight
  let maxBytes = null; // the most bytes a file may have, as the node last said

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
    inbox.replaceChildren(loadingNote());
    ingest.disabled = true;
    poller.poke({ failFast: true });
  }

  /** Draw the inbox from the answer. False when no conversion runs, so the polling rests. */
  function draw(data) {
    if (data.accept) input.accept = data.accept.join(","); // the server's ingest policy
    if (typeof data.max_bytes === "number") maxBytes = data.max_bytes; // and the most a file may have
    const files = inboxFiles(data);
    const done = doneRows(data);
    heading(files.length);
    const all = ingesting.busy();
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
    const rows = [];
    const show = (note) => {
      if (!life.gone) results.replaceChildren(...shown([rows.length ? list("Upload results", rows.map((r) => row(r.ok ? "check" : "close", r.name, r.text))) : null, note]));
    };
    try {
      // One file at a time, streamed as the file is (the CLI's route: no copy of it in memory), so a refusal is that file's row.
      for (const [i, f] of files.entries()) {
        const name = uploadName(f);
        const over = tooLarge(f, maxBytes);
        let outcome;
        if (over) {
          outcome = { error: { status: 413, body: { error: over } } }; // refused here, in the node's words: it would see a reset connection, not the 413
        } else {
          show(loadingNote("Uploading " + (i + 1) + " of " + files.length + ": " + name + "…"));
          try {
            outcome = { body: await api(uploadPath(f), { method: "PUT", body: f, contentType: "application/octet-stream" }) };
          } catch (e) {
            outcome = { error: e };
          }
        }
        rows.push(uploadRow(name, outcome));
      }
      show(null);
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
          button.disabled = true;
        },
        after: () => {
          busy.delete(f.path);
          if (!life.gone) poller.poke();
        },
      };
      const name = label + " " + f.path;
      const onclick = ask ? () => confirmIrreversible({ ...doing, confirm: confirmDlg, title: name + "?", what: "the file from the inbox", okLabel: label }) : () => attempt(doing);
      const button = btn(icn, label, { class: cls, "aria-label": name, disabled: busy.has(f.path), onclick });
      return button;
    };
    return [act("Ingest", "download", "ghost", "/api/inbox/ingest", ingestedOne), act("Remove", "trash", "danger", "/api/inbox/delete", () => "Removed " + f.path, true)];
  }

  async function ingestAll() {
    await ingesting.run(() => call("ingest", () => api("/ingest-all", { method: "POST" }), { done: ingestSummary }));
    if (!life.gone) loadInbox();
  }

  poller.start();
  loadInbox();
  return life.end;
}
