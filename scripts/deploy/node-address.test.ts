// Tests for scripts/deploy/node-address.sh against a stub ssh on PATH (no ssh config, no network).
// Run with `just node-address-test`.

const SCRIPT = new URL("./node-address.sh", import.meta.url).pathname;

function eq(actual: unknown, expected: unknown) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

/** Run the script for `node` with a stub ssh that prints `printed` and exits `code`; the stub's arguments are kept. */
async function resolve(node: string, printed: string, code = 0) {
  const dir = await Deno.makeTempDir();
  try {
    await Deno.writeTextFile(dir + "/printed", printed);
    await Deno.writeTextFile(
      dir + "/ssh",
      `#!/usr/bin/env bash\nprintf '%s\\n' "$@" > "${dir}/args"\ncat "${dir}/printed"\nexit ${code}\n`,
    );
    await Deno.chmod(dir + "/ssh", 0o755);
    const r = await new Deno.Command("bash", {
      args: [SCRIPT, node],
      env: { PATH: dir + ":" + (Deno.env.get("PATH") ?? "/usr/bin:/bin") },
      clearEnv: true,
      stdin: "null",
    }).output();
    const dec = new TextDecoder();
    const args = await Deno.readTextFile(dir + "/args").catch(() => "");
    return { code: r.code, stdout: dec.decode(r.stdout), stderr: dec.decode(r.stderr), args: args.trim().split("\n") };
  } finally {
    await Deno.remove(dir, { recursive: true });
  }
}

Deno.test("the address is ssh -G's hostname line, asked offline with the node after --", async () => {
  const r = await resolve("mdma-stage2.local", "user admin\nhostbasedauthentication no\nhostname 192.0.2.7\nport 22\n");
  eq([r.code, r.stdout, r.args], [0, "192.0.2.7\n", ["-G", "--", "mdma-stage2.local"]]);
});

Deno.test("a config with no address for the node gives the name back, as ssh does", async () => {
  const r = await resolve("node.example", "hostname node.example\n");
  eq([r.code, r.stdout], [0, "node.example\n"]);
});

Deno.test("an ssh -G that prints no hostname fails, saying so", async () => {
  const r = await resolve("n", "user admin\n");
  eq([r.code, r.stdout, r.stderr], [1, "", "error: ssh -G gives no hostname for n\n"]);
});

Deno.test("an ssh -G that fails fails the script, with nothing printed", async () => {
  const r = await resolve("n", "hostname 192.0.2.7\n", 255);
  eq([r.code === 0, r.stdout], [false, ""]);
});
