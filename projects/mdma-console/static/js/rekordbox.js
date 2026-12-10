// @ts-check
// Settings > Rekordbox: how to bring a rekordbox library into MDMA and back out. Static guidance, no node
// calls: the work happens with the `mdma` CLI on the user's Mac. The words and commands come from
// rekordboxLogic.js; this file only draws them.
import { h } from "./core.js";
import { SETTINGS_LINK, pageHead } from "./collections.js";
import { copyWithToast } from "./clipboard.js";
import { CLI_PAGE, exportCommand, exportUnanalysedCommand, importCommand, inboxAddress, nodeName, pingCommand, selectCommand } from "./rekordboxLogic.js";

/** A command to copy: the text, and a Copy button that says it was copied. @param {string} text */
function command(text) {
  const copy = () => copyWithToast(text);
  return h("div", { class: "cmd" }, [h("code", { text }), h("button", { class: "btn", type: "button", "aria-label": "Copy: " + text, onclick: copy, text: "Copy" })]);
}

const para = (/** @type {string} */ text) => h("p", { class: "sub", text });
const step = (/** @type {string} */ title, /** @type {any[]} */ kids) => h("div", { class: "section" }, [h("div", { class: "section-head" }, [h("h2", { text: title })]), ...kids]);

/** @param {HTMLElement} root */
export function viewRekordbox(root) {
  pageHead(root, SETTINGS_LINK, "Rekordbox");
  const node = nodeName(location.hostname);
  root.appendChild(
    h("div", { class: "settings-wrap" }, [
      para("Menu names are from rekordbox 6 and 7. The import and export run with the mdma command on your Mac."),
      step("1. Get your music into MDMA first", [
        para("The import only matches tracks that are already in MDMA. Add them under Settings, Add music, or copy them to the inbox network drive, then press Ingest all."),
        command(inboxAddress(node)),
      ]),
      step("2. Install the CLI on your Mac", [
        h("p", { class: "sub" }, ["Install mdma on your Mac: see ", h("a", { href: CLI_PAGE, text: "Settings, Command line" }), ". Then point it at this node and check that it answers."]),
        command(selectCommand(node)),
        command(pingCommand()),
      ]),
      step("3. Export from rekordbox", [para("In rekordbox choose File, Export Collection in xml format. Save it as rekordbox.xml in your home folder.")]),
      step("4. Import into MDMA", [
        para("Matching only: the audio must already be in MDMA. Tracks are matched by artist, title and length (within 2 seconds). Nothing is copied from rekordbox."),
        para("What comes across: playlists, BPM, key, beat grids, memory cues and the star rating (as energy). If a rating changed on both sides, MDMA's energy is kept and the conflict is reported."),
        para("First a dry run. It changes nothing and lists the tracks it could not match in a file on your Desktop. Check it."),
        command(importCommand({ dryRun: true })),
        para("Then the same without the dry run."),
        command(importCommand()),
      ]),
      step("5. Export from MDMA to rekordbox", [
        para("Import first. Ratings changed in rekordbox are overwritten by an export that comes before the import."),
        para("This downloads the playlist's audio as AIFF to ~/Music/mdma_rekordbox and writes rekordbox.xml there, with cues, beat grids and energy as stars. Run it again later to add what is new."),
        command(exportCommand()),
        para("To have rekordbox analyse key and beat grid, export the tracks that have no beat grid in MDMA yet. They are added to the rekordbox collection without playlists, up to the size given; run it again for the next batch after you have analysed these and imported them (step 4)."),
        command(exportUnanalysedCommand()),
      ]),
      step("6. Read it in rekordbox", [
        para("Open Preferences, Advanced, Database. Under rekordbox xml, set Imported Library to ~/Music/mdma_rekordbox/rekordbox.xml. The tracks appear under rekordbox xml in the sidebar."),
      ]),
      step("Known limits", [para("A track with no tags that you export to rekordbox is not recognised when you import it back (issue 121).")]),
    ]),
  );
}
