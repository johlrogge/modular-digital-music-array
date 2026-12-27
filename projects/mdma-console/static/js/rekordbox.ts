// Settings > Rekordbox, on utsikt (ADR-068): how to bring a rekordbox library into MDMA and back out.
// Static guidance, no node calls: the work happens with the `mdma` CLI on the user's Mac. The words and
// commands come from rekordboxLogic.js. A state, a pure update, a pure view; the copy and its toast
// are effects, as data (copying.ts), and `rekordboxPage` runs them.
import { start, type Step } from "./ui/app.js";
import { type HostDocument, type HostElement, renderer } from "./ui/reconcile.js";
import { type Frames } from "./ui/frame.js";
import { pageFrames } from "./pageFrames.js";
import { type View, viewsOf } from "./ui/view.js";
import { reportFault, toast } from "./core.js";
import { copyText } from "./clipboard.js";
import { type Copier, type CopyAction, copyEffects, type CopyEffect, runCopy } from "./copying.js";
import { settingsPage } from "./lists.js";
import { copyButton, sectionHead } from "./listViews.js";
import {
  CLI_PAGE,
  exportCommand,
  exportUnanalysedCommand,
  importCommand,
  inboxAddress,
  nodeName,
  pingCommand,
  selectCommand,
} from "./rekordboxLogic.js";

export interface State {
  /** The node's name as `mdma node select` takes it; "" when the page was not opened by a name. */
  readonly node: string;
}

export type Action = CopyAction;
export type Effect = CopyEffect;

export function init(hostname: string): Step<State, Effect> {
  return { state: { node: nodeName(hostname) }, effects: [] };
}

export function update(state: State, action: Action): Step<State, Effect> {
  return { state, effects: copyEffects(action) };
}

const v = viewsOf<Action>();

/** A command to copy: the text, and a Copy button. */
const command = (text: string) => v("div", { class: "cmd" }, v("code", {}, text), copyButton<Action>(text, { type: "copyPressed", text }));
const para = (text: string) => v("p", { class: "sub" }, text);
const step = (title: string, ...kids: View<Action>[]) => v("div", { class: "section" }, sectionHead(title), ...kids);

export function view({ node }: State): View<Action>[] {
  return [
    para("Menu names are from rekordbox 6 and 7. The import and export run with the mdma command on your Mac."),
    step(
      "1. Get your music into MDMA first",
      para(
        "The import only matches tracks that are already in MDMA. Add them under Settings, Add music, or copy them to the inbox network drive, then press Ingest all.",
      ),
      command(inboxAddress(node)),
    ),
    step(
      "2. Install the CLI on your Mac",
      v(
        "p",
        { class: "sub" },
        "Install mdma on your Mac: see ",
        v("a", { href: CLI_PAGE }, "Settings, Command line"),
        ". Then point it at this node and check that it answers.",
      ),
      command(selectCommand(node)),
      command(pingCommand()),
    ),
    step("3. Export from rekordbox", para("In rekordbox choose File, Export Collection in xml format. Save it as rekordbox.xml in your home folder.")),
    step(
      "4. Import into MDMA",
      para(
        "Matching only: the audio must already be in MDMA. Tracks are matched by artist, title and length (within 2 seconds). Nothing is copied from rekordbox.",
      ),
      para(
        "What comes across: playlists, BPM, key, beat grids, memory cues and the star rating (as energy). If a rating changed on both sides, MDMA's energy is kept and the conflict is reported.",
      ),
      para("First a dry run. It changes nothing and lists the tracks it could not match in a file on your Desktop. Check it."),
      command(importCommand({ dryRun: true })),
      para("Then the same without the dry run."),
      command(importCommand()),
    ),
    step(
      "5. Export from MDMA to rekordbox",
      para("Import first. Ratings changed in rekordbox are overwritten by an export that comes before the import."),
      para(
        "This downloads the playlist's audio as AIFF to ~/Music/mdma_rekordbox and writes rekordbox.xml there, with cues, beat grids and energy as stars. Run it again later to add what is new.",
      ),
      command(exportCommand()),
      para(
        "To have rekordbox analyse key and beat grid, export the tracks that have no beat grid in MDMA yet. They are added to the rekordbox collection without playlists, up to the size given; run it again for the next batch after you have analysed these and imported them (step 4).",
      ),
      command(exportUnanalysedCommand()),
    ),
    step(
      "6. Read it in rekordbox",
      para(
        "Open Preferences, Advanced, Database. Under rekordbox xml, set Imported Library to ~/Music/mdma_rekordbox/rekordbox.xml. The tracks appear under rekordbox xml in the sidebar.",
      ),
    ),
    step("Known limits", para("A track with no tags that you export to rekordbox is not recognised when you import it back (issue 121).")),
  ];
}

/** What the page needs from around it, so that tests can supply it. */
export interface World extends Copier {
  readonly doc: HostDocument;
  /** The page's frame queue (pageFrames.ts): the renderer's frames, and when the app draws. */
  readonly frames: Frames;
  /** Gets what an update, view or draw threw. */
  readonly report: (error: unknown) => void;
  /** The host name the page was opened by. */
  readonly hostname: string;
}

/**
 * Runs the page on `body`. Nothing is returned to clean up: after leaving, a copy still toasts how it
 * went.
 */
export function rekordboxPage(body: HostElement, world: World): void {
  start({ init: init(world.hostname), update, view }, {
    mount: (dispatch) => renderer(body, world.doc, dispatch, { frames: world.frames }),
    schedule: world.frames.draw,
    report: world.report,
    run: (effect, dispatch) => runCopy(effect, dispatch, world),
  });
}

/** The page at #/settings/rekordbox. The host name is read from the browser once, as the page's input. */
export function viewRekordbox(root: HTMLElement): void {
  rekordboxPage(settingsPage(root, "Rekordbox", []), {
    doc: document,
    frames: pageFrames,
    say: toast,
    report: reportFault,
    copy: copyText,
    hostname: location.hostname,
  });
}
