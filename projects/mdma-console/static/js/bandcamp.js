// The Bandcamp settings page (#/settings/bandcamp): status, pause/resume, sync and the account configuration.
// The page is drawn once and the status is painted onto it by a poll, so the configuration form stays
// reachable (and keeps what was typed) whatever the status says, Bandcamp being down included.
import { api, call, h, setText } from "./core.js";
import { exclusive } from "./flow.js";
import { markBusy, sectionHead, settingsPage } from "./lists.js";
import { createPoller, lifetime } from "./poll.js";
import { bandcampLine, bandcampSummary } from "./logic.js";

const POLL_MS = 5000;

export function viewBandcamp(root) {
  const body = h("div", { class: "section" });
  settingsPage(root, "Bandcamp", [body]);
  const life = lifetime();
  let ui = null;

  function paint() {
    const s = bandcampSummary(ui.status);
    let auth = bandcampLine(ui.status, ui.error);
    if (!ui.loaded) auth = "Loading…";
    setText(ui.auth, auth);
    setText(ui.counts, [s.counts, s.cookies].filter(Boolean).join(" · "));
    setText(ui.pause, s.pauseLabel);
    ui.pause.dataset.paused = String(s.paused);
    const busy = one.busy();
    ui.pause.disabled = !s.connected || busy;
    ui.sync.disabled = !s.connected || busy;
    ui.save.disabled = busy;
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

  // One action at a time with the buttons held, so a double click sends nothing twice; then look at the status again.
  const mark = markBusy(body);
  const one = exclusive((on) => {
    mark(on);
    paint(); // paint owns which buttons are disabled
  });
  const act = (fn) =>
    one.run(async () => {
      await fn();
      poller.poke();
    });

  const togglePause = () =>
    act(() => {
      const pausing = ui.pause.dataset.paused !== "true";
      return call((pausing ? "pause" : "resume") + " downloads", () => api(pausing ? "/bandcamp/pause" : "/bandcamp/resume", { body: {} }));
    });

  const sync = () => act(() => call("sync", () => api("/bandcamp/sync", { body: {} }), { done: (r) => "Sync started: " + (r.new_items || 0) + " new of " + (r.total_items || 0) + " items" }));

  function configure(ev) {
    ev.preventDefault();
    // Only what was filled in is sent: a username alone keeps the saved cookies.
    const form = new FormData();
    if (ui.cookies.files.length) form.append("cookies", ui.cookies.files[0]);
    form.append("username", ui.username.value.trim());
    return act(async () => {
      const saved = await call("save the configuration", () => api("/bandcamp/configure", { body: form }), { done: () => "Configuration saved" });
      if (saved.ok) ui.cookies.value = "";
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
    ui = { auth, counts, pause, sync: syncBtn, save, cookies, username, loaded: false, status: null, error: null };
    body.replaceChildren(
      sectionHead("Status"),
      auth,
      counts,
      h("div", { class: "btn-row" }, [pause, syncBtn]),
      sectionHead("Configuration"),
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
