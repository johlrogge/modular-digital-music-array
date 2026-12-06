// Tests for scripts/install-mdma.sh: argument parsing, the ~/.zprofile line and a whole install
// from local stub binaries. No network. Run with `just installer-test`.

const SCRIPT = new URL("./install-mdma.sh", import.meta.url).pathname;

function eq(actual: unknown, expected: unknown) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

interface Out {
  code: number;
  stdout: string;
  stderr: string;
}

async function bash(code: string, env: Record<string, string> = {}): Promise<Out> {
  const r = await new Deno.Command("bash", {
    args: ["-c", code],
    env: { PATH: Deno.env.get("PATH") ?? "/usr/bin:/bin", ...env },
    clearEnv: true,
    stdin: "null",
  }).output();
  const dec = new TextDecoder();
  return { code: r.code, stdout: dec.decode(r.stdout), stderr: dec.decode(r.stderr) };
}

/** Run `body` after sourcing the script's functions (main not run). */
const withFunctions = (body: string, env: Record<string, string> = {}) =>
  bash(`source "${SCRIPT}"\n${body}`, { MDMA_INSTALL_NO_MAIN: "1", ...env });

Deno.test("syntax is valid bash", async () => {
  eq((await bash(`bash -n "${SCRIPT}"`)).code, 0);
});

Deno.test("parse_args: version, --prefix and --node, in any order", async () => {
  const r = await withFunctions(`parse_args v0.55.0 --prefix /tmp/x --node dude; echo "$VERSION_ARG|$PREFIX|$NODE"`);
  eq([r.code, r.stdout.trim()], [0, "v0.55.0|/tmp/x|dude"]);
  const r2 = await withFunctions(`parse_args --node=dude --prefix=/tmp/y; echo "$VERSION_ARG|$PREFIX|$NODE"`);
  eq(r2.stdout.trim(), "|/tmp/y|dude");
});

Deno.test("parse_args: the prefix defaults to /usr/local/bin, MDMA_INSTALL_DIR still works, the flag wins", async () => {
  eq((await withFunctions(`parse_args v1.0.0; echo "$PREFIX"`)).stdout.trim(), "/usr/local/bin");
  eq((await withFunctions(`parse_args; echo "$PREFIX"`, { MDMA_INSTALL_DIR: "/opt/b" })).stdout.trim(), "/opt/b");
  eq((await withFunctions(`parse_args --prefix /p; echo "$PREFIX"`, { MDMA_INSTALL_DIR: "/opt/b" })).stdout.trim(), "/p");
});

Deno.test("parse_args: bad input is an error", async () => {
  for (const args of ["--bogus", "--prefix", "--node", "v1.0.0 v2.0.0"]) {
    const r = await withFunctions(`parse_args ${args}`);
    eq(r.code === 0, false);
    eq(r.stderr.startsWith("error:"), true);
  }
});

Deno.test("ensure_path_line: adds the marked line once, never twice", async () => {
  const home = await Deno.makeTempDir();
  try {
    const run = () => withFunctions(`ensure_path_line "${home}" "${home}/.local/bin" "/usr/bin" && echo added || echo kept`);
    eq((await run()).stdout.trim(), "added");
    eq((await run()).stdout.trim(), "kept");
    const text = await Deno.readTextFile(`${home}/.zprofile`);
    eq(text.split("# added by mdma installer").length - 1, 1);
    eq(text.includes('export PATH="$HOME/.local/bin:$PATH"'), true);
  } finally {
    await Deno.remove(home, { recursive: true });
  }
});

Deno.test("ensure_path_line: keeps an existing .zprofile and leaves it alone when not needed", async () => {
  const home = await Deno.makeTempDir();
  try {
    await Deno.writeTextFile(`${home}/.zprofile`, "echo hi"); // no trailing newline
    await withFunctions(`ensure_path_line "${home}" "${home}/.local/bin" "/usr/bin"`);
    const text = await Deno.readTextFile(`${home}/.zprofile`);
    eq(text.startsWith("echo hi\n"), true);
    await Deno.remove(`${home}/.zprofile`);
    // already on PATH
    const on = await withFunctions(`ensure_path_line "${home}" "${home}/.local/bin" "/usr/bin:${home}/.local/bin" && echo added || echo kept`);
    eq(on.stdout.trim(), "kept");
    // outside HOME
    const out = await withFunctions(`ensure_path_line "${home}" "/usr/local/bin" "/usr/bin" && echo added || echo kept`);
    eq(out.stdout.trim(), "kept");
    eq(await Deno.stat(`${home}/.zprofile`).then(() => true, () => false), false);
  } finally {
    await Deno.remove(home, { recursive: true });
  }
});

Deno.test("parse_args: a leading ~/ in --prefix is the home directory", async () => {
  const r = await withFunctions(`parse_args --prefix '~/bin'; echo "$PREFIX"`, { HOME: "/home/x" });
  eq(r.stdout.trim(), "/home/x/bin");
  eq((await withFunctions(`parse_args --prefix '~'; echo "$PREFIX"`, { HOME: "/home/x" })).stdout.trim(), "/home/x");
});

Deno.test("ensure_path_line: a directory name with quote, dollar, backtick or backslash is refused, and the line is printed", async () => {
  const home = await Deno.makeTempDir();
  try {
    for (const bad of ['a"b', "a$b", "a`b", "a\\\\b"]) {
      const r = await withFunctions(`ensure_path_line "${home}" "${home}/$(printf '%s' '${bad}')" "/usr/bin" || echo "rc=$?"`);
      eq(r.stdout.includes("rc=2"), true);
      eq(r.stdout.includes("Add this line to your shell profile by hand"), true);
    }
    eq(await Deno.stat(`${home}/.zprofile`).then(() => true, () => false), false);
  } finally {
    await Deno.remove(home, { recursive: true });
  }
});

Deno.test("ensure_path_line: an earlier run's marker is reported as such (3)", async () => {
  const home = await Deno.makeTempDir();
  try {
    await withFunctions(`ensure_path_line "${home}" "${home}/.local/bin" "/usr/bin"`);
    const r = await withFunctions(`ensure_path_line "${home}" "${home}/.local/bin" "/usr/bin" || echo "rc=$?"`);
    eq(r.stdout.trim(), "rc=3");
  } finally {
    await Deno.remove(home, { recursive: true });
  }
});

Deno.test("MDMA_INSTALL_NO_MAIN on a program run says nothing was installed", async () => {
  const r = await bash(`bash "${SCRIPT}" v1.0.0`, { MDMA_INSTALL_NO_MAIN: "1" });
  eq(r.code, 0);
  eq(r.stderr.includes("nothing was installed"), true);
  // sourcing it stays quiet
  eq((await withFunctions(`true`)).stderr, "");
});

Deno.test("an Intel Mac gets a clear error", async () => {
  const r = await bash(`bash "${SCRIPT}" v1.0.0`, { MDMA_INSTALL_TEST_OS: "Darwin", MDMA_INSTALL_TEST_ARCH: "x86_64" });
  eq(r.code === 0, false);
  eq(r.stderr.includes("only Apple Silicon builds today"), true);
});

async function fixture(nodeSelectFails: boolean) {
  const dir = await Deno.makeTempDir();
  await Deno.mkdir(`${dir}/bins`);
  await Deno.mkdir(`${dir}/home`);
  const mdma = `#!/bin/sh
case "$1" in
  --version) echo "Version: 9.9.9" ;;
  node) echo "$@" >> "${dir}/calls"; ${nodeSelectFails ? "exit 1" : "exit 0"} ;;
esac
`;
  await Deno.writeTextFile(`${dir}/bins/mdma`, mdma);
  await Deno.writeTextFile(`${dir}/bins/mdma-tui`, '#!/bin/sh\necho "Version: 9.9.9"\n');
  return dir;
}

const install = (dir: string, args: string) =>
  bash(`bash "${SCRIPT}" ${args}`, {
    HOME: `${dir}/home`,
    SHELL: "/bin/zsh",
    MDMA_INSTALL_TEST_LOCAL_BINS: `${dir}/bins`,
    MDMA_INSTALL_TEST_OS: "Darwin",
    MDMA_INSTALL_TEST_ARCH: "arm64",
  });

Deno.test("a whole install: creates the prefix, installs both binaries, selects the node, adds the PATH line", async () => {
  const dir = await fixture(false);
  try {
    const r = await install(dir, `v0.55.0 --prefix "${dir}/home/.local/bin" --node dudemusic`);
    eq(r.code, 0);
    for (const b of ["mdma", "mdma-tui"]) eq((await Deno.stat(`${dir}/home/.local/bin/${b}`)).isFile, true);
    eq((await Deno.readTextFile(`${dir}/calls`)).trim(), "node select dudemusic");
    eq((await Deno.readTextFile(`${dir}/home/.zprofile`)).includes("# added by mdma installer"), true);
    eq(r.stdout.includes("source ~/.zprofile"), true);
    // a second run changes nothing in .zprofile
    const again = await install(dir, `v0.55.0 --prefix "${dir}/home/.local/bin" --node dudemusic`);
    eq(again.code, 0);
    eq((await Deno.readTextFile(`${dir}/home/.zprofile`)).split("# added by mdma installer").length - 1, 1);
    // ... and says the line is already there, instead of asking to add it
    eq(again.stdout.includes("already added to ~/.zprofile"), true);
    eq(again.stdout.includes("is not on your PATH"), false);
    // the test hook says the checksum was not verified
    eq(r.stderr.includes("checksum verification skipped"), true);
  } finally {
    await Deno.remove(dir, { recursive: true });
  }
});

Deno.test("a failing node select only warns", async () => {
  const dir = await fixture(true);
  try {
    const r = await install(dir, `v0.55.0 --prefix "${dir}/home/.local/bin" --node nowhere`);
    eq(r.code, 0);
    eq(r.stderr.includes("could not select node nowhere"), true);
    eq(r.stdout.includes("node select    #"), true);
  } finally {
    await Deno.remove(dir, { recursive: true });
  }
});
