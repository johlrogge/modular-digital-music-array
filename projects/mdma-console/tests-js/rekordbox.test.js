// What the Rekordbox page tells the user to type: the commands and the node name, with no page.
import { CLI_PAGE, exportCommand, exportUnanalysedCommand, importCommand, inboxAddress, nodeName, pingCommand, selectCommand } from "../static/js/rekordboxLogic.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

Deno.test("nodeName drops .local, whatever its case, and keeps the rest", () => {
  same(nodeName("mdma-johlyroger.local"), "mdma-johlyroger");
  same(nodeName("MDMA-Stage.LOCAL"), "MDMA-Stage");
  same(nodeName("mdma-johlyroger"), "mdma-johlyroger");
  same(nodeName("my.local.box.local"), "my.local.box");
});

Deno.test("nodeName is empty when the page has no host name", () => {
  same(nodeName(""), "");
  same(nodeName(undefined), "");
  same(nodeName(null), "");
  same(nodeName("localhost"), "");
});

Deno.test("selectCommand names the node, or asks the CLI to pick when unknown", () => {
  same(selectCommand("mdma-johlyroger"), "mdma node select mdma-johlyroger");
  same(selectCommand(""), "mdma node select");
});

Deno.test("pingCommand is the CLI's, and install help is the Command line page", () => {
  same(pingCommand(), "mdma ping");
  same(CLI_PAGE, "#/settings/cli");
});

Deno.test("inboxAddress is the node's network drive", () => {
  same(inboxAddress("mdma-johlyroger"), "smb://mdma-johlyroger.local/inbox");
  same(inboxAddress(""), "smb://<node>.local/inbox");
});

Deno.test("importCommand: a dry run first, the real one without --dry-run", () => {
  same(importCommand({ dryRun: true }), "mdma rekordbox import --enrich --all-playlists --dry-run --report ~/Desktop/mdma-unmatched.tsv ~/rekordbox.xml");
  same(importCommand({ dryRun: false }), "mdma rekordbox import --enrich --all-playlists --report ~/Desktop/mdma-unmatched.tsv ~/rekordbox.xml");
  same(importCommand(), importCommand({ dryRun: false }));
});

Deno.test("exportUnanalysedCommand: the tracks without a beat grid, in batches of a size", () => {
  same(exportUnanalysedCommand(), "mdma rekordbox export --unanalysed --max-size 20G");
  same(exportUnanalysedCommand("5G"), "mdma rekordbox export --unanalysed --max-size 5G");
});

Deno.test("exportCommand quotes the playlist name", () => {
  same(exportCommand("my set"), 'mdma rekordbox export --playlist "my set"');
  same(exportCommand('a"b$c`d\\e'), 'mdma rekordbox export --playlist "a\\"b\\$c\\`d\\\\e"');
  same(exportCommand(""), 'mdma rekordbox export --playlist "<name>"');
});
