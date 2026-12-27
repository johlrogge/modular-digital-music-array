// Settings: an index of sections and the pages behind it (#/settings/<page>).
import { route } from "./router.js";
import { viewsOf } from "./ui/view.js";
import { glyph, sectionHead, titleCell, topbar } from "./listViews.js";
import { mountRoot } from "./pageRoots.js";
import { pageWorld } from "./pageFrames.js";
import { viewSpeakers } from "./speakers.js";
import { viewKeyNotation } from "./keyNotation.js";
import { viewTheme } from "./theme.js";
import { viewAbout } from "./about.js";
import { viewAdvanced } from "./advanced.js";
import { viewAddMusic } from "./addmusic.js";
import { viewBandcamp } from "./bandcamp.js";
import { viewCli } from "./cli.js";
import { onExtensionsChange, settingsSections } from "./extensionsUi.js";
import { viewRekordbox } from "./rekordbox.js";
import { viewUpdates } from "./updates.js";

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

const v = viewsOf();

/**
 * The index: its title, then each section with an entry shown (one with a page, built in or a plugin's), a
 * link each. `sections` are settingsSections' (the built-in ones plus what installed extensions contribute:
 * a settings slot entry has an `href` to its plugin page instead of a `view`).
 * @param {readonly [string, readonly { id?: string, href?: string, view?: unknown, muted?: boolean, icon: string, title: string, sub: string }[]][]} sections
 */
export function indexView(sections) {
  const shown = sections.map(([title, entries]) => [title, entries.filter((e) => e.view || e.href)]).filter(([, entries]) => entries.length);
  return [
    topbar("Settings", ""),
    ...shown.map(([title, entries]) =>
      v(
        "div",
        { key: title, class: "section" },
        sectionHead(title),
        v(
          "div",
          { class: "list" },
          entries.map((e) => {
            const href = e.href || "#/settings/" + e.id;
            return v(
              "a",
              { key: href, href, ...(e.muted ? { class: "muted" } : {}) },
              v("span", { class: "ico" }, glyph(e.icon, "i")),
              titleCell(e.title, e.sub),
              v("span", { class: "chev" }, glyph("right", "i sm")),
            );
          }),
        ),
      )
    ),
  ];
}

/** The index, a root: drawn again when the extensions change. */
function viewIndex(root) {
  const sections = () => settingsSections(SECTIONS);
  const index = mountRoot(
    root,
    { init: { state: sections(), effects: [] }, update: (_s, a) => ({ state: a.sections, effects: [] }), view: indexView },
    pageWorld(),
    () => {},
  );
  const off = onExtensionsChange(() => index.dispatch({ type: "sections", sections: sections() }));
  return () => {
    off();
    index.stop();
  };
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
