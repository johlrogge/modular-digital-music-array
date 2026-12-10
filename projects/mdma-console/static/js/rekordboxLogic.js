// @ts-check
// What the Rekordbox page tells the user to type, with no page: the node's name and the commands.
// Pure: rekordbox.js is the thin DOM view over it. Tested in tests-js/rekordbox.test.js.
// The commands are the CLI's (projects/mdma-cli/src/rekordbox.rs, ADR-034).

/** Where the console tells how to install mdma (Settings, Command line). */
export const CLI_PAGE = "#/settings/cli";

/** Where the CLI reads the rekordbox export, and where it writes what it could not match. */
const XML_PATH = "~/rekordbox.xml";
const REPORT_PATH = "~/Desktop/mdma-unmatched.tsv";

/**
 * The node's name as `mdma node select` takes it: the page's host name without ".local".
 * "" when the page was not opened by a node name (localhost, an address): the CLI then asks.
 * @param {string | null | undefined} hostname
 */
export function nodeName(hostname) {
  const name = String(hostname ?? "").replace(/\.local$/i, "");
  return /^(localhost|[\d.]+)$/i.test(name) || name.includes(":") ? "" : name;
}

/** @param {string} node */
export const selectCommand = (node) => (node ? "mdma node select " + node : "mdma node select");

export const pingCommand = () => "mdma ping";

/** The inbox network drive of the node. @param {string} node */
export const inboxAddress = (node) => "smb://" + (node || "<node>") + ".local/inbox";

/**
 * `mdma rekordbox import` for the whole collection, with the unmatched tracks reported.
 * @param {{ dryRun?: boolean }} [opts]
 */
export function importCommand({ dryRun = false } = {}) {
  const parts = ["mdma rekordbox import --enrich --all-playlists"];
  if (dryRun) parts.push("--dry-run");
  parts.push("--report " + REPORT_PATH, XML_PATH);
  return parts.join(" ");
}

/**
 * `mdma rekordbox export` of the tracks without a beat grid, for rekordbox to analyse, a batch
 * of at most `size` at a time.
 * @param {string} [size]
 */
export const exportUnanalysedCommand = (size = "20G") => "mdma rekordbox export --unanalysed --max-size " + size;

/**
 * `mdma rekordbox export` of one playlist, the name quoted for the shell.
 * @param {string} [playlist]
 */
export function exportCommand(playlist) {
  const name = playlist ? playlist.replace(/[\\"$`]/g, "\\$&") : "<name>";
  return 'mdma rekordbox export --playlist "' + name + '"';
}
