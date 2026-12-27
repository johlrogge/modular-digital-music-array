/// <reference lib="deno.ns" />
// Deno.test's types; deno.json leaves deno.ns out so browser code can't use Deno
// Settings > System > Command line on utsikt: the page's loop, run against an in-memory DOM, a clipboard
// that says what the test wants and a schedule that draws when the test says so.
import { FakeDocument, type FakeElement } from "./ui/dom.ts";
import { assertEquals, settle } from "./fakeNode.ts";
import { cliPage } from "../static/js/cli.ts";
import { handFrames } from "./handFrames.ts";

const MAC = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15";
const LINUX = "Mozilla/5.0 (X11; Linux x86_64; rv:120.0) Gecko/20100101 Firefox/120.0";
const WINDOWS = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/120.0 Safari/537.36";

const RAW = "https://raw.githubusercontent.com/johlrogge/modular-digital-music-array/";
const RELEASES = "https://github.com/johlrogge/modular-digital-music-array/releases";
const PINNED_USER = `curl -fsSL ${RAW}v0.55.0/scripts/install-mdma.sh | bash -s -- v0.55.0 --prefix "$HOME/.local/bin" --node dudemusic`;
const PINNED_ALL = `curl -fsSL ${RAW}v0.55.0/scripts/install-mdma.sh | bash -s -- v0.55.0 --node dudemusic`;

interface Given {
  ua: string;
  version?: string;
  /** What the clipboard says: whether the copy worked. */
  copies?: boolean;
}

function page({ ua, version = "0.55.0", copies = true }: Given) {
  const doc = new FakeDocument();
  const root = doc.createElement("div");
  const body = doc.createElement("div");
  root.insertBefore(body, null);
  const draws: (() => void)[] = [];
  const said: string[] = [];
  const copied: string[] = [];
  const reported: unknown[] = [];
  cliPage(body, {
    doc,
    frames: handFrames(doc, (draw) => draws.push(draw)),
    say: (text) => said.push(text),
    report: (error) => reported.push(error),
    copy: (text) => (copied.push(text), Promise.resolve(copies)),
    version,
    node: "dudemusic",
    ua,
  });
  const draw = () => draws.splice(0).forEach((d) => d());
  draw();
  const sections = (): FakeElement[] => body.all("div").filter((d) => d.getAttribute("class") === "section");
  const heads = () => body.all("h2").map((h) => h.text);
  const commands = () => body.all("pre").filter((p) => p.getAttribute("data-scope") !== null).map((p) => [p.getAttribute("data-scope"), p.text]);
  const links = () => body.all("a").map((a) => [a.text, a.getAttribute("href")]);
  const subs = () => body.all("p").filter((p) => p.getAttribute("class") === "sub").map((p) => p.text);
  const copyButtons = () => body.all("button").filter((b) => b.text === "Copy command");
  /** What the loop caught being thrown, as text. A page that works reports nothing. */
  const reports = () => reported.map(String);
  return { body, draw, said, copied, reports, sections, heads, commands, links, subs, copyButtons };
}

Deno.test("cli: macOS gets both pinned commands, the zprofile hint, the after-install section and the release's links", () => {
  const p = page({ ua: MAC });
  assertEquals(p.heads(), ["Just for me (recommended)", "For all users", "After installing", "Manual downloads"]);
  assertEquals(p.commands(), [["user", PINNED_USER], ["all", PINNED_ALL]]);
  assertEquals(p.body.all("pre").map((pre) => pre.getAttribute("class")), ["command", "command", null]);
  assertEquals(p.body.all("pre")[2]!.text, "mdma ping\nmdma-tui");
  assertEquals(p.subs(), [
    "Install mdma and mdma-tui on your computer. Apple Silicon Macs only (M1 or newer). Intel Macs are not supported yet.",
    "Open Terminal, paste one of the commands below and press Enter. Pick where to install it first.",
    "Installs to ~/.local/bin. No password needed.",
    "Installs to /usr/local/bin. Asks for your Mac password.",
    "Just for me adds one line to ~/.zprofile so Terminal finds the commands. Open a new Terminal window afterwards.",
    "(or the full path the installer printed, if Terminal doesn't find them yet)",
    "Update later with `mdma self-update`.",
    "macOS (Apple Silicon) · Linux (x86_64) · SHA256SUMS",
    "If macOS refuses to open a file you downloaded in the browser, run: xattr -d com.apple.quarantine mdma mdma-tui",
  ]);
  const base = RELEASES + "/download/v0.55.0/";
  assertEquals(p.links(), [
    ["macOS (Apple Silicon)", base + "mdma-macos-arm64.tar.gz"],
    ["Linux (x86_64)", base + "mdma-linux-x86_64.tar.gz"],
    ["SHA256SUMS", base + "SHA256SUMS"],
  ]);
  assertEquals(p.copyButtons().map((b) => b.getAttribute("aria-label")), ["Copy command: " + PINNED_USER, "Copy command: " + PINNED_ALL]);
  assertEquals(p.reports(), []);
});

Deno.test("cli: Linux says sudo and has no zprofile hint", () => {
  const p = page({ ua: LINUX });
  assertEquals(p.commands(), [["user", PINNED_USER], ["all", PINNED_ALL]]);
  const subs = p.subs();
  assertEquals(subs[0], "Install mdma and mdma-tui on your computer. Linux on x86_64.");
  assertEquals(subs[3], "Installs to /usr/local/bin. Asks for your password (sudo).");
  assertEquals(subs.some((s) => s.includes("zprofile")), false);
  assertEquals(p.heads(), ["Just for me (recommended)", "For all users", "After installing", "Manual downloads"]);
  assertEquals(p.reports(), []);
});

Deno.test("cli: an unsupported computer gets the note and the manual downloads only", () => {
  const p = page({ ua: WINDOWS });
  assertEquals(p.heads(), ["Manual downloads"]);
  assertEquals(p.commands(), []);
  assertEquals(p.copyButtons().length, 0);
  assertEquals(p.subs()[0], "Install mdma and mdma-tui on your computer. The command line is not available yet for Windows.");
  assertEquals(p.links().length, 3);
  assertEquals(p.sections().length, 2);
  assertEquals(p.reports(), []);
});

Deno.test("cli: a console that is not a release build installs the latest release and links all releases", () => {
  const p = page({ ua: LINUX, version: "dev" });
  assertEquals(p.commands(), [
    ["user", `curl -fsSL ${RAW}master/scripts/install-mdma.sh | bash -s -- --prefix "$HOME/.local/bin" --node dudemusic`],
    ["all", `curl -fsSL ${RAW}master/scripts/install-mdma.sh | bash -s -- --node dudemusic`],
  ]);
  assertEquals(
    p.subs()[1],
    "Open Terminal, paste one of the commands below and press Enter. Pick where to install it first. This console is not a release build, so the commands install the latest release.",
  );
  assertEquals(p.links(), [["All releases on GitHub", RELEASES]]);
  assertEquals(p.reports(), []);
});

Deno.test("cli: a copy press copies that command and toasts", async () => {
  const p = page({ ua: MAC });
  p.copyButtons()[1]!.fire("click");
  await settle();
  p.draw();
  assertEquals(p.copied, [PINNED_ALL]);
  assertEquals(p.said, ["Command copied"]);
  assertEquals(p.reports(), []);
});

Deno.test("cli: a failed copy says so", async () => {
  const p = page({ ua: LINUX, copies: false });
  p.copyButtons()[0]!.fire("click");
  await settle();
  assertEquals(p.copied, [PINNED_USER]);
  assertEquals(p.said, ["Couldn't copy, select the command and copy it by hand"]);
  assertEquals(p.reports(), []);
});
