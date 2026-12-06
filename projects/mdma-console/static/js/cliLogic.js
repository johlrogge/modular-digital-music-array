// Pure logic of Settings > System > Command line: which computer this is, the install command, the asset links.
// Tested by tests-js/cli.test.js.
//
// The two GitHub address prefixes below are scrubbed by name in assets.rs's no-external-requests test:
// they are text to copy and links to click, never fetched. Keep their exact spelling or update that test.

const REPO = "johlrogge/modular-digital-music-array";
const RAW = `https://raw.githubusercontent.com/${REPO}/`;
const RELEASES = `https://github.com/${REPO}/releases`;

/** The two places to install, in the order shown. `password`: whether the computer asks for its password. */
export const SCOPES = [
  { id: "user", title: "Just for me", recommended: true, password: false, where: "~/.local/bin" },
  { id: "all", title: "For all users", recommended: false, password: true, where: "/usr/local/bin" },
];

/** The sentence about the password, in the words of the computer it is for. */
export function scopeNote(scope, platformId) {
  if (!scope.password) return "No password needed.";
  return platformId === "macos" ? "Asks for your Mac password." : "Asks for your password (sudo).";
}

/** Which computer the browser runs on. `ua` is navigator.userAgent (or the platform string from userAgentData). */
export function platform(ua) {
  const s = String(ua || "");
  if (/iPhone|iPad|iPod|Android/i.test(s)) return { id: "other", available: false, note: "The command line is not available yet for phones and tablets." };
  if (/Macintosh|Mac OS X|macOS/i.test(s)) return { id: "macos", available: true, note: "Apple Silicon Macs only (M1 or newer). Intel Macs are not supported yet." };
  if (/Linux|X11/i.test(s)) return { id: "linux", available: true, note: "Linux on x86_64." };
  if (/Windows|Win64|Win32/i.test(s)) return { id: "windows", available: false, note: "The command line is not available yet for Windows." };
  return { id: "other", available: false, note: "The command line is not available yet for this computer." };
}

const tagOf = (version) => {
  const v = String(version || "").replace(/^v/, "");
  if (!/^[0-9]+(\.[0-9]+)*([-+][0-9A-Za-z.-]+)?$/.test(v)) throw new Error("not a release version: " + version);
  return "v" + v;
};

// Names that are safe to paste into a shell unquoted; anything else is left for `mdma node select` to ask about.
const SAFE_NODE = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;

const flags = (node, scope) => {
  const parts = [];
  if (scope === "user") parts.push('--prefix "$HOME/.local/bin"');
  if (node && SAFE_NODE.test(node)) parts.push(`--node ${node}`);
  return parts;
};

/**
 * The one command to paste into a terminal, pinned to the console's own version.
 * scope: "user" (~/.local/bin, no password) or "all" (/usr/local/bin, sudo).
 */
export function installCommand({ version, node, scope }) {
  const tag = tagOf(version);
  return [`curl -fsSL ${RAW}${tag}/scripts/install-mdma.sh`, `| bash -s -- ${tag}`, ...flags(node, scope)].join(" ");
}

/** The same command for the latest release (the installer on master), for a console whose version is not a release. */
export function unpinnedCommand({ node, scope }) {
  const f = flags(node, scope);
  return [`curl -fsSL ${RAW}master/scripts/install-mdma.sh`, "| bash", ...(f.length ? ["-s --", ...f] : [])].join(" ");
}

/** Download links of one release, for people who prefer to do it by hand. */
export function assetUrls(version) {
  const base = `${RELEASES}/download/${tagOf(version)}/`;
  return {
    macos: base + "mdma-macos-arm64.tar.gz",
    linux: base + "mdma-linux-x86_64.tar.gz",
    sums: base + "SHA256SUMS",
  };
}

/**
 * Everything the page shows that depends on the console's version: a command per scope and the links.
 * A version that is not a release (a dev build) gets the unpinned commands and the releases page,
 * and `pinned: false`, instead of an error.
 */
export function pageModel({ version, node }) {
  try {
    return {
      pinned: true,
      commands: { user: installCommand({ version, node, scope: "user" }), all: installCommand({ version, node, scope: "all" }) },
      urls: assetUrls(version),
      releasesPage: RELEASES,
    };
  } catch (e) {
    return {
      pinned: false,
      commands: { user: unpinnedCommand({ node, scope: "user" }), all: unpinnedCommand({ node, scope: "all" }) },
      urls: null,
      releasesPage: RELEASES,
    };
  }
}
