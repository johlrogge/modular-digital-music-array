// Settings > System > Command line: install mdma and mdma-tui on the computer the browser runs on.
import { appInfo, h, toast } from "./core.js";
import { SETTINGS_LINK, pageHead } from "./collections.js";
import { SCOPES, pageModel, platform, scopeNote } from "./cliLogic.js";

/** Copy text to the clipboard; falls back to a hidden textarea where the clipboard API is missing (plain http). */
async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch (e) {
    const area = h("textarea", { "aria-hidden": "true", style: "position:fixed;opacity:0" });
    area.value = text;
    document.body.appendChild(area);
    area.select();
    let ok = false;
    try {
      ok = document.execCommand("copy");
    } catch (err) {
      ok = false;
    }
    area.remove();
    return ok;
  }
}

function card(scope, command, platformId) {
  return h("div", { class: "section" }, [
    h("div", { class: "section-head" }, [h("h2", { text: scope.title + (scope.recommended ? " (recommended)" : "") })]),
    h("p", { class: "sub", text: "Installs to " + scope.where + ". " + scopeNote(scope, platformId) }),
    h("pre", { style: "white-space:pre-wrap;word-break:break-all;user-select:all", "data-scope": scope.id, text: command }),
    h("button", {
      class: "btn",
      text: "Copy command",
      onclick: async () => toast((await copyText(command)) ? "Command copied" : "Couldn't copy, select the command and copy it by hand"),
    }),
  ]);
}

export function viewCli(root) {
  pageHead(root, SETTINGS_LINK, "Command line");
  const { node, version } = appInfo();
  const ua = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.userAgent;
  const where = platform(ua);
  const model = pageModel({ version, node });
  const kids = [h("div", { class: "section" }, [h("p", { class: "sub", text: "Install mdma and mdma-tui on your computer. " + where.note })])];

  if (where.available) {
    kids.push(
      h("div", { class: "section" }, [
        h("p", {
          class: "sub",
          text: "Open Terminal, paste one of the commands below and press Enter. Pick where to install it first." + (model.pinned ? "" : " This console is not a release build, so the commands install the latest release."),
        }),
      ]),
    );
    for (const scope of SCOPES) kids.push(card(scope, model.commands[scope.id], where.id));
    if (where.id === "macos") {
      kids.push(h("p", { class: "sub", text: "Just for me adds one line to ~/.zprofile so Terminal finds the commands. Open a new Terminal window afterwards." }));
    }
    kids.push(
      h("div", { class: "section" }, [
        h("div", { class: "section-head" }, [h("h2", { text: "After installing" })]),
        h("pre", { text: "mdma ping\nmdma-tui" }),
        h("p", { class: "sub", text: "(or the full path the installer printed, if Terminal doesn't find them yet)" }),
        h("p", { class: "sub", text: "Update later with `mdma self-update`." }),
      ]),
    );
  }

  const links = model.urls
    ? [h("a", { href: model.urls.macos, text: "macOS (Apple Silicon)" }), " · ", h("a", { href: model.urls.linux, text: "Linux (x86_64)" }), " · ", h("a", { href: model.urls.sums, text: "SHA256SUMS" })]
    : [h("a", { href: model.releasesPage, text: "All releases on GitHub" })];
  kids.push(
    h("div", { class: "section" }, [
      h("div", { class: "section-head" }, [h("h2", { text: "Manual downloads" })]),
      h("p", { class: "sub" }, links),
      h("p", { class: "sub", text: "If macOS refuses to open a file you downloaded in the browser, run: xattr -d com.apple.quarantine mdma mdma-tui" }),
    ]),
  );

  root.appendChild(h("div", { class: "settings-wrap" }, kids));
}
