// Settings > Updates: the packages on this node, a check for newer versions and one Update all.
import { api, confirmDlg, h, toast } from "./core.js";
import { SETTINGS_LINK, pageHead } from "./collections.js";
import { emptyNote, failedNote } from "./lists.js";
import { failure } from "./errors.js";
import { createPoller, lifetime } from "./poll.js";
import { packageRows, updateProgress, updatesSummary } from "./logic.js";

const UPDATE_POLL_MS = 1500;
const UPDATE_SILENT_MS = 180000;
const UPDATE_GIVE_UP_MS = 900000;
const UPDATE_LOG = "/var/log/mdma-update/all.log";

export function viewUpdates(root) {
  pageHead(root, SETTINGS_LINK, "Updates");
  const summary = h("div", { class: "sub", role: "status", "aria-live": "polite", tabindex: "-1" });
  const table = h("div");
  const problem = h("pre", { class: "sub", role: "alert" });
  const check = h("button", { class: "btn", type: "button", text: "Check for updates", onclick: () => checkNow() });
  const all = h("button", { class: "btn primary", type: "button", text: "Update all", hidden: "", onclick: () => updateAll() });
  root.appendChild(h("div", { class: "settings-wrap" }, [h("div", { class: "section" }, [summary, table, problem, h("div", { class: "btn-row", style: "margin-top:var(--s-4)" }, [check, all])])]));
  const life = lifetime();
  let busy = false;
  let loads = 0;
  let rows = [];

  // One action at a time: every button is held while one runs, so nothing is sent twice.
  function hold(on) {
    busy = on;
    root.querySelector(".settings-wrap").toggleAttribute("aria-busy", on);
    check.disabled = all.disabled = on;
  }

  async function load(hadFocus = false) {
    const mine = ++loads;
    try {
      rows = packageRows(await api("/api/packages"));
    } catch (e) {
      if (!life.gone && mine === loads) {
        summary.textContent = "";
        table.replaceChildren(...failedNote("Couldn't load the packages", e, () => load()));
      }
      return;
    }
    if (life.gone || mine !== loads) return;
    summary.textContent = updatesSummary(rows);
    all.hidden = !rows.some((r) => r.update);
    hadFocus = hadFocus || table.contains(document.activeElement); // the button that was pressed is about to go
    if (!rows.length) table.replaceChildren(emptyNote("No MDMA packages installed", "Nothing on this node can be updated."));
    else {
      table.replaceChildren(
        h(
          "div",
          { class: "list", role: "list", "aria-label": "Packages" },
          rows.map((r) =>
            h("div", { role: "listitem" }, [
              h("span", { class: "ttl" }, [r.name, h("small", { text: r.update ? r.version + " → " + r.update : r.version, "aria-label": r.update ? r.version + ", update to " + r.update : null })]),
            ]),
          ),
        ),
      );
    }
    if (hadFocus) summary.focus();
  }

  async function checkNow() {
    if (busy) return;
    const hadFocus = table.contains(document.activeElement);
    hold(true);
    try {
      await api("/check-updates", { method: "POST" });
    } catch (e) {
      toast(failure("check for updates", e));
    } finally {
      hold(false);
    }
    if (!life.gone) load(hadFocus);
  }

  function updateAll() {
    if (busy) return;
    confirmDlg("Update all?", "All MDMA packages update together. The console restarts, so this page reloads when done.", "Update all", run);
  }

  async function run() {
    if (busy) return;
    hold(true);
    problem.textContent = "";
    try {
      await api("/update-all", { method: "POST" });
    } catch (e) {
      toast(failure("update", e));
      hold(false);
      if (!life.gone) load();
      return;
    }
    waitFor(rows.filter((r) => r.update));
  }

  const fail = (said, tail = []) => (problem.textContent = ["Couldn't update: " + said, ...tail].join("\n"));

  // Poll until the status says how it went; the asks fail while the console restarts.
  function waitFor(pending) {
    hold(true);
    summary.textContent = "Updating…";
    const start = Date.now();
    let heard = start;
    const end = (said, tail) => {
      poller.stop();
      hold(false);
      fail(said, tail);
      load();
    };
    const late = (answered) => {
      const now = Date.now();
      if (answered) heard = now;
      if (now - heard > UPDATE_SILENT_MS || now - start > UPDATE_GIVE_UP_MS) end("taking too long, see " + UPDATE_LOG);
    };
    const poller = createPoller({
      fetch: async () => [await api("/api/packages"), await api("/api/update-status")],
      onResult: ([list, last]) => {
        const said = updateProgress(pending, packageRows(list), last);
        if (said === null) return void late(true);
        if (said) end(said, last.log_tail);
        else location.reload();
        return false;
      },
      onError: () => late(false),
      intervalMs: UPDATE_POLL_MS,
    });
    life.onEnd(poller.stop);
    poller.start();
  }

  load()
    .then(() => api("/api/update-status"))
    .then((last) => {
      if (last && last.state === "running") waitFor(rows.filter((r) => r.update));
      else if (last && last.state === "failed") fail(updateProgress([], rows, last), last.log_tail);
    }, () => {});
  return life.end;
}
