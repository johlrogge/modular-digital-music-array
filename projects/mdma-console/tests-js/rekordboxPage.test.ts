/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Settings > Rekordbox on utsikt: the page's loop, run against an in-memory DOM, a clipboard that says
// what the test wants and a schedule that draws when the test says so.
import { FakeDocument, type FakeElement } from "./ui/dom.ts";
import { assertEquals, settle } from "./fakeNode.ts";
import { rekordboxPage } from "../static/js/rekordbox.ts";

const IMPORT_DRY = "mdma rekordbox import --enrich --all-playlists --dry-run --report ~/Desktop/mdma-unmatched.tsv ~/rekordbox.xml";
const IMPORT = "mdma rekordbox import --enrich --all-playlists --report ~/Desktop/mdma-unmatched.tsv ~/rekordbox.xml";
const EXPORT = 'mdma rekordbox export --playlist "<name>"';
const EXPORT_UNANALYSED = "mdma rekordbox export --unanalysed --max-size 20G";

interface Given {
  hostname?: string;
  /** What the clipboard says: whether the copy worked. */
  copies?: boolean;
}

function page({ hostname = "mdma-stage2.local", copies = true }: Given = {}) {
  const doc = new FakeDocument();
  const body = doc.createElement("div");
  const draws: (() => void)[] = [];
  const said: string[] = [];
  const copied: string[] = [];
  const reported: unknown[] = [];
  rekordboxPage(body, {
    doc,
    schedule: (draw) => draws.push(draw),
    say: (text) => said.push(text),
    report: (error) => reported.push(error),
    copy: (text) => (copied.push(text), Promise.resolve(copies)),
    hostname,
  });
  const draw = () => draws.splice(0).forEach((d) => d());
  draw();
  const sections = (): FakeElement[] => body.children.filter((c): c is FakeElement => (c as FakeElement).tag === "div");
  const heads = () => body.all("h2").map((h) => h.text);
  const cmds = () => body.all("div").filter((d) => d.getAttribute("class") === "cmd");
  /** Each command as shown, with its button's words and label. */
  const commands = () =>
    cmds().map((c) => {
      const [code, button] = c.children as FakeElement[];
      return [code!.tag, code!.text, button!.text, button!.getAttribute("aria-label"), button!.getAttribute("class"), button!.getAttribute("type")];
    });
  const copyButtons = () => cmds().map((c) => c.all("button")[0]!);
  const subs = () => body.all("p").filter((p) => p.getAttribute("class") === "sub").map((p) => p.text);
  const links = () => body.all("a").map((a) => [a.text, a.getAttribute("href")]);
  /** What the loop caught being thrown, as text. A page that works reports nothing. */
  const reports = () => reported.map(String);
  return { body, draw, said, copied, reports, sections, heads, commands, copyButtons, subs, links };
}

const shown = (text: string) => ["code", text, "Copy", "Copy: " + text, "btn", "button"];

Deno.test("rekordbox: the steps, in order, each a section with its head", () => {
  const p = page();
  assertEquals(p.heads(), [
    "1. Get your music into MDMA first",
    "2. Install the CLI on your Mac",
    "3. Export from rekordbox",
    "4. Import into MDMA",
    "5. Export from MDMA to rekordbox",
    "6. Read it in rekordbox",
    "Known limits",
  ]);
  assertEquals(p.sections().map((s) => s.getAttribute("class")), ["section", "section", "section", "section", "section", "section", "section"]);
  assertEquals(p.reports(), []);
});

Deno.test("rekordbox: every command names this node and has a Copy button", () => {
  const p = page();
  assertEquals(p.commands(), [
    shown("smb://mdma-stage2.local/inbox"),
    shown("mdma node select mdma-stage2"),
    shown("mdma ping"),
    shown(IMPORT_DRY),
    shown(IMPORT),
    shown(EXPORT),
    shown(EXPORT_UNANALYSED),
  ]);
  assertEquals(p.reports(), []);
});

Deno.test("rekordbox: a page opened by address lets the CLI ask for the node", () => {
  const p = page({ hostname: "192.168.1.20" });
  assertEquals(p.commands().slice(0, 2).map((c) => c[1]), ["smb://<node>.local/inbox", "mdma node select"]);
});

Deno.test("rekordbox: the guidance, and the link to the Command line page", () => {
  const p = page();
  assertEquals(p.subs(), [
    "Menu names are from rekordbox 6 and 7. The import and export run with the mdma command on your Mac.",
    "The import only matches tracks that are already in MDMA. Add them under Settings, Add music, or copy them to the inbox network drive, then press Ingest all.",
    "Install mdma on your Mac: see Settings, Command line. Then point it at this node and check that it answers.",
    "In rekordbox choose File, Export Collection in xml format. Save it as rekordbox.xml in your home folder.",
    "Matching only: the audio must already be in MDMA. Tracks are matched by artist, title and length (within 2 seconds). Nothing is copied from rekordbox.",
    "What comes across: playlists, BPM, key, beat grids, memory cues and the star rating (as energy). If a rating changed on both sides, MDMA's energy is kept and the conflict is reported.",
    "First a dry run. It changes nothing and lists the tracks it could not match in a file on your Desktop. Check it.",
    "Then the same without the dry run.",
    "Import first. Ratings changed in rekordbox are overwritten by an export that comes before the import.",
    "This downloads the playlist's audio as AIFF to ~/Music/mdma_rekordbox and writes rekordbox.xml there, with cues, beat grids and energy as stars. Run it again later to add what is new.",
    "To have rekordbox analyse key and beat grid, export the tracks that have no beat grid in MDMA yet. They are added to the rekordbox collection without playlists, up to the size given; run it again for the next batch after you have analysed these and imported them (step 4).",
    "Open Preferences, Advanced, Database. Under rekordbox xml, set Imported Library to ~/Music/mdma_rekordbox/rekordbox.xml. The tracks appear under rekordbox xml in the sidebar.",
    "A track with no tags that you export to rekordbox is not recognised when you import it back (issue 121).",
  ]);
  assertEquals(p.links(), [["Settings, Command line", "#/settings/cli"]]);
});

Deno.test("rekordbox: each Copy copies its own command and toasts", async () => {
  const p = page();
  const all = p.commands().map((c) => c[1]);
  for (const button of p.copyButtons()) {
    button.fire("click");
    await settle();
    p.draw();
  }
  assertEquals(p.copied, all);
  assertEquals(p.said, all.map(() => "Copied"));
  assertEquals(p.reports(), []);
});

Deno.test("rekordbox: a failed copy says so", async () => {
  const p = page({ copies: false });
  p.copyButtons()[4]!.fire("click");
  await settle();
  assertEquals(p.copied, [IMPORT]);
  assertEquals(p.said, ["Couldn't copy, select the command and copy it by hand"]);
  assertEquals(p.reports(), []);
});

Deno.test("rekordbox: a clipboard that throws says the copy failed", async () => {
  const doc = new FakeDocument();
  const body = doc.createElement("div");
  const draws: (() => void)[] = [];
  const said: string[] = [];
  rekordboxPage(body, {
    doc,
    schedule: (draw) => draws.push(draw),
    say: (text) => said.push(text),
    report: () => {},
    copy: () => Promise.reject(new Error("denied")),
    hostname: "mdma-stage2.local",
  });
  draws.splice(0).forEach((d) => d());
  body.all("button")[0]!.fire("click");
  await settle();
  assertEquals(said, ["Couldn't copy, select the command and copy it by hand"]);
});
