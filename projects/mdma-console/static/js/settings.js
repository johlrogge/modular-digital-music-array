// Settings: an index of sections and the pages behind it (#/settings/<page>).
import { KEY_NOTATIONS, api, getKeyNotation, h, icon, route, setKeyNotation, toast } from "./core.js";
import { SETTINGS_LINK, pageHead } from "./collections.js";
import { emptyNote, failedNote, topbar } from "./lists.js";
import { failure } from "./errors.js";
import { lifetime } from "./poll.js";
import { speakerRows } from "./logic.js";
import { viewAbout } from "./about.js";
import { viewAddMusic } from "./addmusic.js";
import { viewBandcamp } from "./bandcamp.js";
import { viewCli } from "./cli.js";
import { onExtensionsChange, settingsSections } from "./extensionsUi.js";
import { viewRekordbox } from "./rekordbox.js";
import { viewUpdates } from "./updates.js";

/* ------------------------------------------------------------ theme */

// Dark is the default whatever the OS prefers; light is an opt-in kept per device. app.html applies it
// before the first paint (same key), this keeps the two in step when it is changed.
const THEME_KEY = "mdma-theme";
const THEMES = [
  ["dark", "Dark"],
  ["light", "Light"],
];

function getTheme() {
  try {
    return localStorage.getItem(THEME_KEY) === "light" ? "light" : "dark";
  } catch (e) {
    return "dark";
  }
}

function setTheme(t) {
  if (t === "light") document.documentElement.dataset.theme = "light";
  else delete document.documentElement.dataset.theme;
  try {
    localStorage.setItem(THEME_KEY, t);
  } catch (e) {
    /* storage is off: the choice lasts until the page reloads */
  }
}

/* ------------------------------------------------------------ pages */

function seg(label, items, current, pick) {
  const box = h(
    "div",
    { class: "seg", role: "group", "aria-label": label },
    items.map(([id, text]) =>
      h("button", {
        "aria-pressed": String(id === current),
        text,
        onclick: () => {
          pick(id);
          box.querySelectorAll("button").forEach((b, i) => b.setAttribute("aria-pressed", String(items[i][0] === id)));
        },
      }),
    ),
  );
  return box;
}

const inUse = (on) => (on ? [h("span", { text: "In use" }), icon("check", "sm")] : []);

function viewSpeakers(root) {
  pageHead(root, SETTINGS_LINK, "Speakers");
  const body = h("div", { class: "section" });
  root.appendChild(h("div", { class: "settings-wrap" }, [body]));
  const life = lifetime();

  async function load() {
    body.replaceChildren(h("div", { class: "empty", text: "Loading…" }));
    let rows;
    try {
      const [outputs, config] = await Promise.all([api("/player/audio-outputs"), api("/player/audio-output")]);
      rows = speakerRows(outputs, config);
    } catch (e) {
      if (!life.gone) body.replaceChildren(...failedNote("Couldn't load speakers", e, load));
      return;
    }
    if (life.gone) return;
    if (!rows.length) return body.replaceChildren(emptyNote("No speakers found", "The node reports no audio output devices."));
    const list = h(
      "div",
      { class: "list", role: "group", "aria-label": "Audio output" },
      rows.map((r) =>
        h("button", { "data-name": r.name, "aria-pressed": String(r.current), onclick: (e) => pick(r, list, e.currentTarget) }, [
          h("span", { class: "ico" }, [icon("speaker")]),
          h("span", { class: "ttl", text: r.label }),
          h("span", { class: "val" }, inUse(r.current)),
        ]),
      ),
    );
    body.replaceChildren(list);
  }

  async function pick(r, list, btn) {
    if (btn.getAttribute("aria-pressed") === "true") return; // already the output: do not send it again
    const buttons = list.querySelectorAll("button");
    list.setAttribute("aria-busy", "true");
    buttons.forEach((b) => (b.disabled = true));
    try {
      await api("/player/audio-output", { body: { device_name: r.name } });
    } catch (e) {
      toast(failure("switch to " + r.label, e));
      return;
    } finally {
      list.removeAttribute("aria-busy");
      buttons.forEach((b) => (b.disabled = false));
    }
    // The POST answers { success: true } only, so the pick itself is what gets painted.
    buttons.forEach((b) => {
      const on = b.dataset.name === r.name;
      b.setAttribute("aria-pressed", String(on));
      b.querySelector(".val").replaceChildren(...inUse(on));
    });
    toast("Audio output changed to " + r.label);
  }

  load();
  return life.end;
}

function viewKeyNotation(root) {
  pageHead(root, SETTINGS_LINK, "Key notation");
  root.appendChild(h("div", { class: "section" }, [seg("Key notation", KEY_NOTATIONS, getKeyNotation(), setKeyNotation)]));
}

function viewTheme(root) {
  pageHead(root, SETTINGS_LINK, "Theme");
  root.appendChild(h("div", { class: "section" }, [seg("Theme", THEMES, getTheme(), setTheme)]));
}

// Service mode and reboot live on a page of their own (/admin), which comes back here.
function viewAdvanced(root) {
  pageHead(root, SETTINGS_LINK, "Advanced");
  root.appendChild(
    h("div", { class: "settings-wrap" }, [
      h("div", { class: "section" }, [
        h("p", { class: "sub", text: "Service mode and rebooting the node. Music stops while the node restarts." }),
        h("a", { class: "btn", href: "/admin" }, ["Open the admin page", icon("right", "sm")]),
      ]),
    ]),
  );
}

/* ------------------------------------------------------------ index */

// Every entry the settings have. One without a `view` is not built yet: the index hides it and the
// route ignores it until it gets a view.
const SECTIONS = [
  [
    "Playback",
    [
      { id: "speakers", icon: "speaker", title: "Speakers", sub: "Where the music plays", view: viewSpeakers },
      { id: "key", icon: "tag", title: "Key notation", sub: "Musical, Camelot or Open Key", view: viewKeyNotation },
      { id: "theme", icon: "sliders", title: "Theme", sub: "Dark or light", view: viewTheme },
    ],
  ],
  [
    "Library",
    [
      { id: "add", icon: "upload", title: "Add music", sub: "Upload tracks", view: viewAddMusic },
      { id: "bandcamp", icon: "cloud", title: "Bandcamp", sub: "Your collection and playlists", view: viewBandcamp },
      { id: "rekordbox", icon: "tag", title: "Rekordbox", sub: "Import and export with rekordbox", view: viewRekordbox },
    ],
  ],
  [
    "System",
    [
      { id: "updates", icon: "download", title: "Updates", sub: "Software on this node", view: viewUpdates },
      { id: "cli", icon: "download", title: "Command line", sub: "Install mdma and mdma-tui on your computer", view: viewCli },
      { id: "about", icon: "info", title: "About", sub: "Versions and status", view: viewAbout },
      { id: "advanced", icon: "wrench", title: "Advanced", sub: "For tinkering", view: viewAdvanced },
    ],
  ],
];
const ENTRIES = SECTIONS.flatMap(([, es]) => es);
const pageOf = (id) => ENTRIES.find((e) => e.id === id && e.view) || null;

// The built-in sections plus what installed extensions contribute (a settings slot entry has an `href`
// to its plugin page instead of a `view`). The index is drawn again when the extensions change.
function viewIndex(root) {
  const draw = () => {
    root.replaceChildren(topbar("Settings"));
    for (const [title, entries] of settingsSections(SECTIONS)) {
      const shown = entries.filter((e) => e.view || e.href);
      if (!shown.length) continue;
      root.appendChild(
        h("div", { class: "section" }, [
          h("div", { class: "section-head" }, [h("h2", { text: title })]),
          h(
            "div",
            { class: "list" },
            shown.map((e) =>
              h("a", { href: e.href || "#/settings/" + e.id, class: e.muted ? "muted" : null }, [
                h("span", { class: "ico" }, [icon(e.icon)]),
                h("span", { class: "ttl" }, [e.title, h("small", { text: e.sub })]),
                h("span", { class: "chev" }, [icon("right", "sm")]),
              ]),
            ),
          ),
        ]),
      );
    }
  };
  draw();
  return onExtensionsChange(draw);
}

/** Register the settings pages. app.js calls it. */
export function init() {
  route(
    "settings/:page?",
    (root, params) => {
      const page = pageOf(params.page);
      // Not `?.view(root) ?? viewIndex(root)`: a view that returns nothing would draw the index as well.
      return page ? page.view(root) : viewIndex(root);
    },
    { nav: "settings" },
  );
}
