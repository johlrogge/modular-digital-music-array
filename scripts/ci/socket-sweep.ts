// Sweeps the test-socket root of leftovers from dead test runs (ADR-056).
//
// Tests that keep ipc sockets on disk take their directory from
// `nng_transport::test_support::socket_dir`: `<TMPDIR>/mdma-ts-<uid>/<pid>-<tag>-<random>/`,
// removed on drop. A run that is killed leaves its dirs behind; this removes the ones whose
// pid is no longer running and never touches a live run (parallel worktrees share the root).
// The logic lives here only: the Rust helper just creates the dirs.
//
// Run standalone (`just test-sockets-sweep`) or through withScratchTmp in test-baseline.ts.

// Short: a unix socket path holds about 107 bytes.
export const ROOT_PREFIX = "mdma-ts-";

// Where non-Linux hosts, which have no /proc to ask, draw the line for a dead run.
export const MAX_AGE_MS = 60 * 60 * 1000;

// The root for `tmpdir` (the TMPDIR of the run, /tmp without one) and `uid`.
export function socketRoot(tmpdir: string | undefined, uid: number | string): string {
  const base = (tmpdir ?? "") === "" ? "/tmp" : tmpdir!.replace(/\/+$/, "");
  return `${base}/${ROOT_PREFIX}${uid}`;
}

// The pid a test dir name starts with (`<pid>-<tag>-<random>`), if it does.
export function pidOf(name: string): number | null {
  const m = /^(\d+)-/.exec(name);
  return m === null ? null : Number(m[1]);
}

// Whether the entry `name`, last modified at `mtimeMs`, is a leftover of a dead run.
// `isAlive` answers for a pid; null means it cannot be asked (no /proc): then age decides.
// Names that are not ours (no pid prefix) are never swept.
export function isLeftover(
  name: string,
  mtimeMs: number,
  nowMs: number,
  isAlive: ((pid: number) => boolean) | null,
): boolean {
  const pid = pidOf(name);
  if (pid === null) return false;
  if (isAlive === null) return nowMs - mtimeMs > MAX_AGE_MS;
  return !isAlive(pid);
}

function procIsAlive(pid: number): boolean {
  try {
    Deno.statSync(`/proc/${pid}`);
    return true;
  } catch {
    return false;
  }
}

// Removes the leftovers under `root` and returns their names. A root that is not there is
// fine (nothing ran). `isAlive` is the pid check, injectable for tests; the default asks
// /proc on Linux and falls back to age elsewhere.
export async function sweepSocketRoot(
  root: string,
  isAlive: ((pid: number) => boolean) | null = Deno.build.os === "linux" ? procIsAlive : null,
  nowMs: number = Date.now(),
): Promise<string[]> {
  const swept: string[] = [];
  try {
    for await (const entry of Deno.readDir(root)) {
      const path = `${root}/${entry.name}`;
      const mtime = (await Deno.stat(path)).mtime?.getTime() ?? nowMs;
      if (!isLeftover(entry.name, mtime, nowMs, isAlive)) continue;
      await Deno.remove(path, { recursive: true });
      swept.push(entry.name);
    }
  } catch (e) {
    if (!(e instanceof Deno.errors.NotFound)) throw e;
  }
  return swept;
}

async function uid(): Promise<string> {
  const out = await new Deno.Command("id", { args: ["-u"], stdout: "piped" }).output();
  return new TextDecoder().decode(out.stdout).trim();
}

// The root under the current TMPDIR, swept. Reports what it removed.
export async function sweepCurrentRoot(): Promise<string[]> {
  const root = socketRoot(Deno.env.get("TMPDIR"), await uid());
  const swept = await sweepSocketRoot(root);
  if (swept.length > 0) {
    console.log(`Swept ${swept.length} test socket dir(s) of dead runs from ${root}`);
  }
  return swept;
}

if (import.meta.main) {
  await sweepCurrentRoot();
}
