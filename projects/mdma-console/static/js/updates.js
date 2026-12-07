// Settings > Updates: the packages on this node, a check for newer versions, one Update all, and the optional plugins to install.
import { api, appInfo, confirmDlg, h, toast } from "./core.js";
import { SETTINGS_LINK, pageHead } from "./collections.js";
import { emptyNote, failedNote } from "./lists.js";
import { failure } from "./errors.js";
import { refreshExtensions } from "./extensionsUi.js";
import { followJob, lifetime } from "./poll.js";
import { UPDATE_JOB, consoleChanged, installJob, jobBusy, jobName, packageBadge, packageRows, pendingFor, pluginRows, updateProgress, updatesSummary } from "./logic.js";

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
  const plugins = h("div");
  root.appendChild(h("div", { class: "settings-wrap" }, [h("div", { class: "section" }, [summary, table, problem, h("div", { class: "btn-row", style: "margin-top:var(--s-4)" }, [check, all])]), plugins]));
  const life = lifetime();
  let busy = false;
  let loads = 0;
  let pluginLoads = 0;
  let rows = [];

  // One action at a time: every button is held while one runs, so nothing is sent twice.
  function hold(on) {
    busy = on;
    const wrap = root.querySelector(".settings-wrap");
    wrap.toggleAttribute("aria-busy", on);
    for (const button of wrap.querySelectorAll("button")) button.disabled = on;
  }

  // The plugins the repository offers that this node has not installed; the list is as fresh as the last check.
  async function loadPlugins() {
    const mine = ++pluginLoads;
    let list;
    try {
      list = pluginRows(await api("/api/plugins"));
    } catch (e) {
      if (!life.gone && mine === pluginLoads) show(...failedNote("Couldn't load the optional plugins", e, () => loadPlugins()));
      return;
    }
    if (life.gone || mine !== pluginLoads) return;
    if (!list.length) return void plugins.replaceChildren();
    show(
      h(
        "div",
        { class: "list", role: "list", "aria-label": "Optional plugins" },
        list.map((p) =>
          h("div", { role: "listitem" }, [
            h("span", { class: "ttl" }, [p.name, h("small", { text: p.note })]),
            h("div", { class: "btn-row" }, [h("button", { class: "btn", type: "button", text: "Install", "aria-label": "Install " + p.name, disabled: busy ? "" : null, onclick: () => start("/api/plugins/" + encodeURIComponent(p.name) + "/install", installJob(p.name)) })]),
          ]),
        ),
      ),
    );
  }

  // The "Optional plugins" section: its heading, then what the section has to say.
  const show = (...nodes) => plugins.replaceChildren(h("div", { class: "section-head" }, [h("h2", { text: "Optional plugins" })]), ...nodes);

  async function load(hadFocus = false) {
    const mine = ++loads;
    loadPlugins();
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
              ...(packageBadge(r) ? [h("span", { class: "pill", text: packageBadge(r) })] : []),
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
    confirmDlg("Update all?", "All MDMA packages update together. The console restarts, so this page reloads when done.", "Update all", () => start("/update-all", UPDATE_JOB));
  }

  // Start a detached job (an update or a plugin install) and wait for the node to say how it went.
  async function start(path, job) {
    if (busy) return;
    hold(true);
    problem.textContent = "";
    try {
      await api(path, { method: "POST" });
    } catch (e) {
      toast(failure(jobName(job), e));
      hold(false);
      if (!life.gone) load();
      return;
    }
    waitFor(job);
  }

  const fail = (job, said, tail = []) => (problem.textContent = ["Couldn't " + jobName(job) + ": " + said, ...tail].join("\n"));

  // Poll until the status says how it went; the asks fail while the console restarts.
  function waitFor(job) {
    hold(true);
    summary.textContent = jobBusy(job);
    const pending = pendingFor(job, rows);
    const end = (said, tail) => {
      hold(false);
      fail(job, said, tail);
      load();
    };
    const follow = followJob({
      fetch: async () => {
        const [list, last] = [await api("/api/packages"), await api("/api/update-status")];
        return { last, said: updateProgress(pending, packageRows(list), last) };
      },
      classify: ({ said }) => (said === null ? "progress" : said ? "failed" : "done"),
      onFailed: ({ said, last }) => end(said, last.log_tail),
      onDone: async () => {
        if (!job || job.kind !== "install") return location.reload();
        // A plugin install restarts no service, unless a package it pulled in updated this console:
        // then this page is old and reloads. Otherwise look for its console part (ADR-049 section 6).
        try {
          if (consoleChanged(packageRows(await api("/api/packages")), appInfo().version)) return location.reload();
        } catch (e) {
          /* cannot tell: carry on without a reload */
        }
        refreshExtensions().finally(() => {
          hold(false);
          if (!life.gone) load();
        });
      },
      onLost: () => end("taking too long, see " + UPDATE_LOG),
      giveUp: ({ elapsed, silent }) => silent > UPDATE_SILENT_MS || elapsed > UPDATE_GIVE_UP_MS,
      lostOn: () => false, // the asks fail while the console restarts
      intervalMs: UPDATE_POLL_MS,
    });
    life.onEnd(follow.stop);
  }

  load()
    .then(() => api("/api/update-status"))
    .then((last) => {
      if (last && last.state === "running") waitFor(last.job);
      else if (last && last.state === "failed") fail(last.job, updateProgress([], rows, last), last.log_tail);
    }, () => {});
  return life.end;
}
