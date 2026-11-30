// The Bandcamp settings page (#/settings/bandcamp): status, pause/resume, sync and the account configuration.
// The page is drawn once and the status is painted onto it by a poll, so the configuration form stays
// reachable (and keeps what was typed) whatever the status says, Bandcamp being down included.
import { api, h, toast } from "./core.js";
import { SETTINGS_LINK, pageHead } from "./collections.js";
import { failure } from "./errors.js";
import { createPoller, lifetime } from "./poll.js";
import { bandcampLine, bandcampSummary } from "./logic.js";

const POLL_MS = 5000;

export function viewBandcamp(root) {
  pageHead(root, SETTINGS_LINK, "Bandcamp");
  const body = h("div", { class: "section" });
  root.appendChild(h("div", { class: "settings-wrap" }, [body]));
  const life = lifetime();
  let ui = null;

  // Written only when it changed: the status line is a live region and repeats would be announced.
  const setText = (el, text) => {
    if (el.textContent !== text) el.textContent = text;
  };

  function paint() {
    const s = bandcampSummary(ui.status);
    let auth = bandcampLine(ui.status, ui.error);
    if (!ui.loaded) auth = "Loading…";
    setText(ui.auth, auth);
    setText(ui.counts, [s.counts, s.cookies].filter(Boolean).join(" · "));
    setText(ui.pause, s.pauseLabel);
    ui.pause.dataset.paused = String(s.paused);
    ui.pause.disabled = !s.connected || ui.busy;
    ui.sync.disabled = !s.connected || ui.busy;
    ui.save.disabled = ui.busy;
    const name = ui.status && ui.status.configured_username;
    if (name && !ui.username.value && !ui.username.dataset.touched) ui.username.value = name;
  }

  // A failure is only shown: the poller retries at the same pace.
  const poller = createPoller({
    fetch: () => api("/bandcamp/status"),
    onResult: (status) => {
      Object.assign(ui, { status, error: null, loaded: true });
      paint();
    },
    onError: (error) => {
      Object.assign(ui, { status: null, error, loaded: true });
      paint();
    },
    intervalMs: POLL_MS,
  });
  life.onEnd(poller.stop);

  // Run one action with the buttons held, so a double click sends nothing twice; then look at the status again.
  async function act(fn) {
    if (ui.busy) return;
    ui.busy = true;
    body.setAttribute("aria-busy", "true");
    paint();
    try {
      await fn();
    } finally {
      ui.busy = false;
      body.removeAttribute("aria-busy");
    }
    poller.poke();
  }

  const togglePause = () =>
    act(async () => {
      const pausing = ui.pause.dataset.paused !== "true";
      try {
        await api(pausing ? "/bandcamp/pause" : "/bandcamp/resume", { body: {} });
      } catch (e) {
        toast(failure((pausing ? "pause" : "resume") + " downloads", e));
      }
    });

  const sync = () =>
    act(async () => {
      try {
        const r = await api("/bandcamp/sync", { body: {} });
        toast("Sync started: " + (r.new_items || 0) + " new of " + (r.total_items || 0) + " items");
      } catch (e) {
        toast(failure("sync", e));
      }
    });

  function configure(ev) {
    ev.preventDefault();
    if (ui.busy) return;
    // Only what was filled in is sent: a username alone keeps the saved cookies.
    const form = new FormData();
    if (ui.cookies.files.length) form.append("cookies", ui.cookies.files[0]);
    form.append("username", ui.username.value.trim());
    return act(async () => {
      try {
        await api("/bandcamp/configure", { body: form });
      } catch (e) {
        toast(failure("save the configuration", e));
        return;
      }
      ui.cookies.value = "";
      toast("Configuration saved");
    });
  }

  function build() {
    const auth = h("div", { role: "status", "aria-live": "polite" });
    const counts = h("div", { class: "sub" });
    const pause = h("button", { class: "btn", type: "button", onclick: togglePause });
    const syncBtn = h("button", { class: "btn primary", type: "button", text: "Sync collection", onclick: sync });
    const save = h("button", { class: "btn", type: "submit", text: "Save" });
    const cookies = h("input", { id: "bc-cookies", type: "file", accept: ".json,.txt,application/json,text/plain", "aria-describedby": "bc-cookies-hint" });
    const username = h("input", {
      id: "bc-username",
      type: "text",
      autocomplete: "username",
      spellcheck: "false",
      required: "",
      pattern: "[A-Za-z0-9_\\-]+",
      title: "Letters, digits, _ and - only",
    });
    username.addEventListener("input", () => (username.dataset.touched = "1"));
    ui = { auth, counts, pause, sync: syncBtn, save, cookies, username, busy: false, loaded: false, status: null, error: null };
    body.replaceChildren(
      h("div", { class: "section-head" }, [h("h2", { text: "Status" })]),
      auth,
      counts,
      h("div", { class: "btn-row" }, [pause, syncBtn]),
      h("div", { class: "section-head" }, [h("h2", { text: "Configuration" })]),
      h("form", { class: "settings-form", onsubmit: configure }, [
        h("div", { class: "field" }, [
          h("label", { for: "bc-cookies", text: "Cookie file" }),
          cookies,
          h("small", { id: "bc-cookies-hint", class: "sub", text: "Your Bandcamp cookies exported from the browser, as a .json or Netscape .txt file." }),
        ]),
        h("div", { class: "field" }, [h("label", { for: "bc-username", text: "Username" }), username]),
        h("div", { class: "btn-row" }, [save]),
      ]),
    );
    paint();
  }

  build();
  poller.start();
  poller.poke(); // the first look is now, not an interval away
  return life.end;
}
