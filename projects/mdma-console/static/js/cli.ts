// Settings > System > Command line, on utsikt (ADR-068): install mdma and mdma-tui on the computer the
// browser runs on. A state, a pure update, a pure view. The copy and its toast are effects, as data;
// `cliPage` runs them.
import { start, type Step } from "./ui/app.js";
import { type HostDocument, type HostElement, renderer } from "./ui/reconcile.js";
import { type View, viewsOf } from "./ui/view.js";
import { appInfo, h, toast } from "./core.js";
import { copySaid, copyText } from "./clipboard.js";
import { settingsPage } from "./lists.js";
import { copyButton, sectionHead } from "./listViews.js";
import { pageModel, platform, SCOPES, scopeNote } from "./cliLogic.js";

type Platform = ReturnType<typeof platform>;
type Scope = (typeof SCOPES)[number];

export interface State {
  /** The computer the browser runs on. */
  readonly where: Platform;
  /** The commands and links for the console's version. */
  readonly model: ReturnType<typeof pageModel>;
}

export type Action =
  | { type: "copyPressed"; text: string }
  | { type: "copied"; ok: boolean };

export type Effect =
  | { type: "copy"; text: string }
  | { type: "say"; text: string }; // a toast

const COPIED = "Command copied";

/** What the page is given: the console's version and node, and the browser's platform string. */
export interface Given {
  readonly version: string;
  readonly node: string;
  readonly ua: string;
}

export function init({ version, node, ua }: Given): Step<State, Effect> {
  return { state: { where: platform(ua), model: pageModel({ version, node }) }, effects: [] };
}

export function update(state: State, action: Action): Step<State, Effect> {
  switch (action.type) {
    case "copyPressed":
      return { state, effects: [{ type: "copy", text: action.text }] };
    case "copied":
      return { state, effects: [{ type: "say", text: copySaid(action.ok, COPIED) }] };
  }
}

const v = viewsOf<Action>();

const sub = (...text: (View<Action> | View<Action>[])[]) => v("p", { class: "sub" }, ...text);
const section = (...kids: View<Action>[]) => v("div", { class: "section" }, ...kids);

function card(scope: Scope, command: string, platformId: string): View<Action> {
  return section(
    sectionHead(scope.title + (scope.recommended ? " (recommended)" : "")),
    sub("Installs to " + scope.where + ". " + scopeNote(scope, platformId)),
    v("pre", { class: "command", "data-scope": scope.id }, command),
    copyButton<Action>(command, { type: "copyPressed", text: command }, "Copy command"),
  );
}

function install({ where, model }: State): View<Action>[] {
  if (!where.available) return [];
  return [
    section(
      sub(
        "Open Terminal, paste one of the commands below and press Enter. Pick where to install it first." +
          (model.pinned ? "" : " This console is not a release build, so the commands install the latest release."),
      ),
    ),
    ...SCOPES.map((scope) => card(scope, model.commands[scope.id as keyof typeof model.commands], where.id)),
    ...(where.id === "macos"
      ? [sub("Just for me adds one line to ~/.zprofile so Terminal finds the commands. Open a new Terminal window afterwards.")]
      : []),
    section(
      sectionHead("After installing"),
      v("pre", {}, "mdma ping\nmdma-tui"),
      sub("(or the full path the installer printed, if Terminal doesn't find them yet)"),
      sub("Update later with `mdma self-update`."),
    ),
  ];
}

export function view(state: State): View<Action>[] {
  const { where, model } = state;
  const links = model.urls
    ? [
      v("a", { href: model.urls.macos }, "macOS (Apple Silicon)"),
      " · ",
      v("a", { href: model.urls.linux }, "Linux (x86_64)"),
      " · ",
      v("a", { href: model.urls.sums }, "SHA256SUMS"),
    ]
    : [v("a", { href: model.releasesPage }, "All releases on GitHub")];
  return [
    section(sub("Install mdma and mdma-tui on your computer. " + where.note)),
    ...install(state),
    section(
      sectionHead("Manual downloads"),
      sub(links),
      sub("If macOS refuses to open a file you downloaded in the browser, run: xattr -d com.apple.quarantine mdma mdma-tui"),
    ),
  ];
}

/** What the page needs from around it, so that tests can supply it. */
export interface World extends Given {
  readonly doc: HostDocument;
  /** Calls a draw later. */
  readonly schedule: (draw: () => void) => void;
  /** A toast. */
  readonly say: (text: string) => void;
  /** Gets what an update, view or draw threw. */
  readonly report: (error: unknown) => void;
  /** Puts the text on the clipboard; resolves to whether it worked. */
  readonly copy: (text: string) => Promise<boolean>;
}

/**
 * Runs the page on `body`. Nothing is returned to clean up: after leaving, a copy still toasts how it
 * went.
 */
export function cliPage(body: HostElement, world: World): void {
  start({ init: init(world), update, view }, {
    mount: (dispatch) => renderer(body, world.doc, dispatch),
    schedule: world.schedule,
    report: world.report,
    run(effect, dispatch) {
      switch (effect.type) {
        case "copy":
          world.copy(effect.text).then(
            (ok) => dispatch({ type: "copied", ok }),
            () => dispatch({ type: "copied", ok: false }),
          );
          break;
        case "say":
          world.say(effect.text);
          break;
      }
    },
  });
}

/** The page at #/settings/cli. The platform is read from the browser once, as the page's input. */
export function viewCli(root: HTMLElement): void {
  const { node, version } = appInfo();
  const nav = navigator as Navigator & { userAgentData?: { platform?: string } };
  const body = h("div");
  settingsPage(root, "Command line", [body]);
  cliPage(body, {
    doc: document,
    schedule: (draw) => requestAnimationFrame(draw),
    say: toast,
    report: (error) => {
      console.error(error);
      toast("Something went wrong; the page may be out of date.");
    },
    copy: copyText,
    version,
    node,
    ua: nav.userAgentData?.platform || navigator.userAgent,
  });
}
