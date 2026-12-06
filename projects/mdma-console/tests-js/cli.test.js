// Run with `just console-js-test`. Pure logic of Settings > System > Command line.
import { assetUrls, installCommand, pageModel, platform, scopeNote, SCOPES, unpinnedCommand } from "../static/js/cliLogic.js";

function eq(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const MAC = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15";
const LINUX = "Mozilla/5.0 (X11; Linux x86_64; rv:120.0) Gecko/20100101 Firefox/120.0";
const WINDOWS = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/120.0 Safari/537.36";
const IPHONE = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 Safari/604.1";
const ANDROID = "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 Chrome/120.0 Mobile Safari/537.36";

Deno.test("platform: macOS is available with an Apple Silicon note", () => {
  const p = platform(MAC);
  eq([p.id, p.available], ["macos", true]);
  eq(/Apple Silicon/.test(p.note), true);
});

Deno.test("platform: Linux is available as x86_64", () => {
  const p = platform(LINUX);
  eq([p.id, p.available], ["linux", true]);
  eq(/x86_64/.test(p.note), true);
});

Deno.test("platform: Windows, phones and the unknown are not available yet", () => {
  for (const ua of [WINDOWS, IPHONE, ANDROID, "", undefined]) {
    const p = platform(ua);
    eq(p.available, false);
    eq(/not available yet/.test(p.note), true);
  }
  eq(platform(WINDOWS).id, "windows");
  eq(platform(IPHONE).id, "other");
  eq(platform(ANDROID).id, "other");
});

Deno.test("installCommand: just for me pins the version and installs to ~/.local/bin", () => {
  eq(
    installCommand({ version: "0.55.0", node: "dudemusic", scope: "user" }),
    'curl -fsSL https://raw.githubusercontent.com/johlrogge/modular-digital-music-array/v0.55.0/scripts/install-mdma.sh | bash -s -- v0.55.0 --prefix "$HOME/.local/bin" --node dudemusic',
  );
});

Deno.test("installCommand: for all users has no --prefix", () => {
  eq(
    installCommand({ version: "0.55.0", node: "dudemusic", scope: "all" }),
    "curl -fsSL https://raw.githubusercontent.com/johlrogge/modular-digital-music-array/v0.55.0/scripts/install-mdma.sh | bash -s -- v0.55.0 --node dudemusic",
  );
});

Deno.test("installCommand: a leading v on the version is not doubled", () => {
  eq(installCommand({ version: "v0.55.0", node: "n", scope: "all" }).includes("/vv"), false);
});

Deno.test("installCommand: a node name that is not a plain host name is left out, never pasted into a shell", () => {
  for (const node of ["", undefined, "a b", "x;rm -rf ~", "$(id)"]) {
    eq(installCommand({ version: "0.55.0", node, scope: "all" }).includes("--node"), false);
  }
  eq(installCommand({ version: "0.55.0", node: "my-node.local", scope: "all" }).endsWith("--node my-node.local"), true);
});

Deno.test("installCommand: a version that is not a release number is refused", () => {
  let threw = false;
  try {
    installCommand({ version: "0.55.0; id", node: "n", scope: "all" });
  } catch (e) {
    threw = true;
  }
  eq(threw, true);
});

Deno.test("assetUrls: links to the release assets and checksums of that version", () => {
  const base = "https://github.com/johlrogge/modular-digital-music-array/releases/download/v0.55.0/";
  eq(assetUrls("0.55.0"), {
    macos: base + "mdma-macos-arm64.tar.gz",
    linux: base + "mdma-linux-x86_64.tar.gz",
    sums: base + "SHA256SUMS",
  });
});

Deno.test("scopeNote: the password is a Mac password only on a Mac", () => {
  const [user, all] = SCOPES;
  eq(scopeNote(user, "macos"), "No password needed.");
  eq(scopeNote(all, "macos"), "Asks for your Mac password.");
  eq(scopeNote(all, "linux"), "Asks for your password (sudo).");
});

Deno.test("unpinnedCommand: the installer on master, with the same flags", () => {
  const base = "curl -fsSL https://raw.githubusercontent.com/johlrogge/modular-digital-music-array/master/scripts/install-mdma.sh | bash";
  eq(unpinnedCommand({ node: "dudemusic", scope: "user" }), base + ' -s -- --prefix "$HOME/.local/bin" --node dudemusic');
  eq(unpinnedCommand({ node: "dudemusic", scope: "all" }), base + " -s -- --node dudemusic");
  eq(unpinnedCommand({ node: "", scope: "all" }), base);
});

Deno.test("pageModel: a release is pinned, with commands and asset links", () => {
  const m = pageModel({ version: "0.55.0", node: "dudemusic" });
  eq(m.pinned, true);
  eq(m.commands.all, installCommand({ version: "0.55.0", node: "dudemusic", scope: "all" }));
  eq(m.commands.user, installCommand({ version: "0.55.0", node: "dudemusic", scope: "user" }));
  eq(m.urls, assetUrls("0.55.0"));
});

Deno.test("pageModel: a version that is not a release does not throw, and gets the unpinned commands and the releases page", () => {
  for (const version of ["dev", "", undefined, "0.55.0; id"]) {
    const m = pageModel({ version, node: "dudemusic" });
    eq(m.pinned, false);
    eq(m.commands.all, unpinnedCommand({ node: "dudemusic", scope: "all" }));
    eq(m.commands.user, unpinnedCommand({ node: "dudemusic", scope: "user" }));
    eq(m.urls, null);
    eq(m.releasesPage, "https://github.com/johlrogge/modular-digital-music-array/releases");
  }
});

Deno.test("SCOPES: just for me comes first and needs no password; all users does", () => {
  eq(SCOPES.map((s) => [s.id, s.password]), [["user", false], ["all", true]]);
});
