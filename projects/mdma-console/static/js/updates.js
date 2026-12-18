// Settings > Updates: the packages on this node, a check for newer versions, one Update all, and the optional plugins to install.
import { api, appInfo, call, confirmDlg, h } from "./core.js";
import { emptyNote, failedNote, holding, loadInto, sectionHead, settingsPage, titleCell } from "./lists.js";
import { exclusive } from "./flow.js";
import { refreshExtensions } from "./extensionsUi.js";
import { followJob, lifetime } from "./poll.js";
import { UPDATE_JOB, consoleChanged, installJob, jobBusy, jobName, packageBadge, packageRows, pendingFor, pluginRows, updateProgress, updatesSummary } from "./logic.js";

const UPDATE_POLL_MS = 1500;
const UPDATE_SILENT_MS = 180000;
const UPDATE_GIVE_UP_MS = 900000;
const UPDATE_LOG = "/var/log/mdma-update/all.log";

export function viewUpdates(root) {
  const summary = h("div", { class: "sub", role: "status", "aria-live": "polite", tabindex: "-1" });
  const table = h("div");
  const problem = h("pre", { class: "sub", role: "alert" });
  const check = h("button", { class: "btn", type: "button", text: "Check for updates", onclick: () => checkNow() });
  const all = h("button", { class: "btn primary", type: "button", text: "Update all", hidden: "", onclick: () => updateAll() });
  const plugins = h("div");
  const wrap = settingsPage(root, "Updates", [h("div", { class: "section" }, [summary, table, problem, h("div", { class: "btn-row", style: "margin-top:var(--s-4)" }, [check, all])]), plugins]);
  const life = lifetime();
  let rows = [];

  // One action at a time: every button is held while one runs, so nothing is sent twice.
  const action = exclusive(holding(wrap));

  const pluginsHead = () => sectionHead("Optional plugins");

  // The plugins the repository offers that this node has not installed; the list is as fresh as the last check.
  const pluginList = loadInto(plugins, {
    life,
    load: async () => pluginRows(await api("/api/plugins")),
    failed: (e, retry) => [pluginsHead(), ...failedNote("Couldn't load the optional plugins", e, retry)],
    render: (list) =>
      list.length
        ? [
            pluginsHead(),
            h(
              "div",
              { class: "list", role: "list", "aria-label": "Optional plugins" },
              list.map((p) =>
                h("div", { role: "listitem" }, [
                  titleCell(p.name, p.note),
                  h("div", { class: "btn-row" }, [h("button", { class: "btn", type: "button", text: "Install", "aria-label": "Install " + p.name, disabled: action.busy() ? "" : null, onclick: () => start("/api/plugins/" + encodeURIComponent(p.name) + "/install", installJob(p.name)) })]),
                ]),
              ),
            ),
          ]
        : [],
  });

  const packageList = loadInto(table, {
    life,
    load: async () => packageRows(await api("/api/packages")),
    failed: (e, retry) => {
      summary.textContent = "";
      return failedNote("Couldn't load the packages", e, retry);
    },
    // `hadFocus`: the load knew the focus was in the table before it began
    render: (list, hadFocus = false) => {
      rows = list;
      summary.textContent = updatesSummary(rows);
      all.hidden = !rows.some((r) => r.update);
      const focused = hadFocus || table.contains(document.activeElement); // the button that was pressed is about to go
      if (focused) summary.focus();
      if (!rows.length) return [emptyNote("No MDMA packages installed", "Nothing on this node can be updated.")];
      return [
        h(
          "div",
          { class: "list", role: "list", "aria-label": "Packages" },
          rows.map((r) =>
            h("div", { role: "listitem" }, [
              titleCell(r.name, h("span", { "aria-label": r.update ? r.version + ", update to " + r.update : null }, [r.update ? r.version + " → " + r.update : r.version])),
              ...(packageBadge(r) ? [h("span", { class: "pill", text: packageBadge(r) })] : []),
            ]),
          ),
        ),
      ];
    },
  });

  function load(hadFocus = false) {
    pluginList.reload();
    return packageList.reload(hadFocus);
  }

  async function checkNow() {
    const focus = table.contains(document.activeElement);
    const checked = await action.run(() => call("check for updates", () => api("/check-updates", { method: "POST" })));
    if (checked && !life.gone) load(focus);
  }

  function updateAll() {
    if (action.busy()) return;
    confirmDlg("Update all?", "All MDMA packages update together. The console restarts, so this page reloads when done.", "Update all", () => start("/update-all", UPDATE_JOB));
  }

  // Run a held action, then read the lists again.
  async function held(go) {
    await action.run(go);
    if (!life.gone) load();
  }

  // Start a detached job (an update or a plugin install) and wait for the node to say how it went.
  const start = (path, job) =>
    held(async () => {
      problem.textContent = "";
      const started = await call(jobName(job), () => api(path, { method: "POST" }));
      if (started.ok) await waitFor(job);
    });

  const fail = (job, said, tail = []) => (problem.textContent = ["Couldn't " + jobName(job) + ": " + said, ...tail].join("\n"));

  // Poll until the status says how it went; the asks fail while the console restarts. Resolves when it is over.
  function waitFor(job) {
    summary.textContent = jobBusy(job);
    const pending = pendingFor(job, rows);
    return new Promise((over) => {
      const end = (said, tail) => {
        try {
          fail(job, said, tail);
        } finally {
          over();
        }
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
          Promise.resolve().then(refreshExtensions).finally(over);
        },
        onStop: over,
        onLost: () => end("taking too long, see " + UPDATE_LOG),
        giveUp: ({ elapsed, silent }) => silent > UPDATE_SILENT_MS || elapsed > UPDATE_GIVE_UP_MS,
        lostOn: () => false, // the asks fail while the console restarts
        intervalMs: UPDATE_POLL_MS,
      });
      life.onEnd(follow.stop);
    });
  }

  load()
    .then(() => api("/api/update-status"))
    .then((last) => {
      if (last && last.state === "running") held(() => waitFor(last.job));
      else if (last && last.state === "failed") fail(last.job, updateProgress([], rows, last), last.log_tail);
    }, () => {});
  return life.end;
}
