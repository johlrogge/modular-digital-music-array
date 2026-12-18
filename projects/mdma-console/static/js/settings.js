// Settings: an index of sections and the pages behind it (#/settings/<page>).
import { KEY_NOTATIONS, api, call, getKeyNotation, h, icon, route, setKeyNotation, toast } from "./core.js";
import { SETTINGS_LINK } from "./links.js";
import { emptyNote, holding, loadInto, pageHead, sectionHead, segmented, settingsPage, titleCell, topbar } from "./lists.js";
import { exclusive } from "./flow.js";
import { browserStorage, pref } from "./storage.js";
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

// Storage that is off does not keep the choice: it lasts until the page reloads.
const themePref = pref(
  browserStorage,
  THEME_KEY,
  THEMES.map(([id]) => id),
  "dark",
);

function setTheme(t) {
  if (t === "light") document.documentElement.dataset.theme = "light";
  else delete document.documentElement.dataset.theme;
  themePref.write(t);
}

/* ------------------------------------------------------------ pages */

const inUse = (on) => (on ? [h("span", { text: "In use" }), icon("check", "sm")] : []);

function viewSpeakers(root) {
  const body = h("div", { class: "section" });
  settingsPage(root, "Speakers", [body]);
  const life = lifetime();

  function speakers(rows) {
    if (!rows.length) return [emptyNote("No speakers found", "The node reports no audio output devices.")];
    const list = h(
      "div",
      { class: "list", role: "group", "aria-label": "Audio output" },
      rows.map((r) =>
        h("button", { "data-name": r.name, "aria-pressed": String(r.current), onclick: (e) => pick(r, e.currentTarget) }, [
          h("span", { class: "ico" }, [icon("speaker")]),
          titleCell(r.label),
          h("span", { class: "val" }, inUse(r.current)),
        ]),
      ),
    );
    const switching = exclusive(holding(list));

    async function pick(r, btn) {
      if (btn.getAttribute("aria-pressed") === "true") return; // already the output: do not send it again
      const switched = await switching.run(() => call("switch to " + r.label, () => api("/player/audio-output", { body: { device_name: r.name } })));
      if (!switched || !switched.ok) return;
      // The POST answers { success: true } only, so the pick itself is what gets painted.
      list.querySelectorAll("button").forEach((b) => {
        const on = b.dataset.name === r.name;
        b.setAttribute("aria-pressed", String(on));
        b.querySelector(".val").replaceChildren(...inUse(on));
      });
      toast("Audio output changed to " + r.label);
    }
    return [list];
  }

  loadInto(body, {
    life,
    load: async () => speakerRows(...(await Promise.all([api("/player/audio-outputs"), api("/player/audio-output")]))),
    failTitle: "Couldn't load speakers",
    render: speakers,
  }).reload();
  return life.end;
}

function viewKeyNotation(root) {
  pageHead(root, SETTINGS_LINK, "Key notation");
  root.appendChild(h("div", { class: "section" }, [segmented("Key notation", KEY_NOTATIONS, getKeyNotation(), setKeyNotation)]));
}

function viewTheme(root) {
  pageHead(root, SETTINGS_LINK, "Theme");
  root.appendChild(h("div", { class: "section" }, [segmented("Theme", THEMES, themePref.read(), setTheme)]));
}

// Service mode and reboot live on a page of their own (/admin), which comes back here.
function viewAdvanced(root) {
  settingsPage(root, "Advanced", [
    h("div", { class: "section" }, [
      h("p", { class: "sub", text: "Service mode and rebooting the node. Music stops while the node restarts." }),
      h("a", { class: "btn", href: "/admin" }, ["Open the admin page", icon("right", "sm")]),
    ]),
  ]);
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
          sectionHead(title),
          h(
            "div",
            { class: "list" },
            shown.map((e) =>
              h("a", { href: e.href || "#/settings/" + e.id, class: e.muted ? "muted" : null }, [
                h("span", { class: "ico" }, [icon(e.icon)]),
                titleCell(e.title, e.sub),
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
