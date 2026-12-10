// Prunes stale cargo build artifacts from a target dir (`just target-prune`).
//
// target/debug grows by tens of GB a day: rebuilds leave old hash variants of the same crates
// behind. Removes `debug/incremental` entirely, and within `debug/deps`, `debug/build` and
// `debug/.fingerprint` keeps only the K newest hash units per crate (default 2: the dev and
// production profiles and feature sets legitimately coexist). `--coverage` also removes
// `llvm-cov-target`. Deleting only makes cargo rebuild; nothing outside the target dir is touched.
//
// The planning (planPrune) is pure, over {name, mtime, size} entries; the rest is disk glue.

export interface Entry {
  name: string;
  mtime: number;
  size: number;
}

export interface Plan {
  remove: string[];
  bytes: number;
}

export interface Category {
  name: string;
  removed: string[];
  bytes: number;
}

export interface Options {
  target: string;
  coverage: boolean;
  dryRun: boolean;
  keep: number;
}

const UNIT = /^(.+)-([0-9a-f]{16})(\..*)?$/;

// `libserde-<hash>.rlib` and `serde-<hash>.d` are the same unit of crate `serde`: the extension
// is ignored and so is the `lib` prefix. Names that are not `<stem>-<16 hex>[.ext]` give null.
export function parseUnitName(
  name: string,
): { stem: string; hash: string } | null {
  const m = UNIT.exec(name);
  if (m === null) return null;
  const stem = m[1].startsWith("lib") && m[1].length > 3 ? m[1].slice(3) : m[1];
  return { stem, hash: m[2] };
}

// Which entries go: per crate stem, all but the `keep` newest hash units (a unit is as new as
// its newest file). Unrecognised names are never removed.
export function planPrune(entries: Entry[], keep: number): Plan {
  const stems = new Map<
    string,
    Map<string, { mtime: number; entries: Entry[] }>
  >();
  for (const entry of entries) {
    const unit = parseUnitName(entry.name);
    if (unit === null) continue;
    const units = stems.get(unit.stem) ?? new Map();
    const cur = units.get(unit.hash) ?? { mtime: -Infinity, entries: [] };
    cur.mtime = Math.max(cur.mtime, entry.mtime);
    cur.entries.push(entry);
    units.set(unit.hash, cur);
    stems.set(unit.stem, units);
  }
  const plan: Plan = { remove: [], bytes: 0 };
  for (const units of stems.values()) {
    const oldest = [...units.values()].sort((a, b) => b.mtime - a.mtime).slice(
      Math.max(keep, 0),
    );
    for (const unit of oldest) {
      for (const entry of unit.entries) {
        plan.remove.push(entry.name);
        plan.bytes += entry.size;
      }
    }
  }
  return plan;
}

export function formatBytes(bytes: number): string {
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let value = bytes;
  let i = 0;
  while (value >= 1024 && i < units.length - 1) {
    value /= 1024;
    i++;
  }
  return i === 0 ? `${value} B` : `${value.toFixed(1)} ${units[i]}`;
}

export function parseArgs(args: string[]): Options {
  const opts: Options = {
    target: "target",
    coverage: false,
    dryRun: false,
    keep: 2,
  };
  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === "--coverage") opts.coverage = true;
    else if (a === "--dry-run") opts.dryRun = true;
    else if (a === "--keep") {
      const n = Number(args[++i]);
      if (!Number.isInteger(n) || n < 0) {
        throw new Error("--keep needs a non-negative integer");
      }
      opts.keep = n;
    } else if (a.startsWith("--")) throw new Error(`unknown flag ${a}`);
    else opts.target = a;
  }
  return opts;
}

// Disk usage of a path without following symlinks. A directory's mtime is the newest mtime of the
// files inside it (cargo rewrites those on a rebuild); the directory's own mtime, which also moves
// when entries are merely created, is only the fallback when it holds no files.
async function diskSize(
  path: string,
): Promise<{ size: number; mtime: number }> {
  const r = await scan(path);
  return { size: r.size, mtime: r.fileMtime ?? r.ownMtime };
}

async function scan(
  path: string,
): Promise<{ size: number; ownMtime: number; fileMtime: number | null }> {
  const st = await Deno.lstat(path);
  let size = st.blocks != null ? st.blocks * 512 : st.size;
  const ownMtime = st.mtime?.getTime() ?? 0;
  if (!st.isDirectory) return { size, ownMtime, fileMtime: ownMtime };
  let fileMtime: number | null = null;
  for await (const child of Deno.readDir(path)) {
    const sub = await scan(`${path}/${child.name}`);
    size += sub.size;
    if (sub.fileMtime !== null) {
      fileMtime = Math.max(fileMtime ?? -Infinity, sub.fileMtime);
    }
  }
  return { size, ownMtime, fileMtime };
}

async function listDir(dir: string): Promise<Entry[]> {
  const entries: Entry[] = [];
  try {
    for await (const child of Deno.readDir(dir)) {
      const { size, mtime } = await diskSize(`${dir}/${child.name}`);
      entries.push({ name: child.name, mtime, size });
    }
  } catch (e) {
    if (!(e instanceof Deno.errors.NotFound)) throw e;
  }
  return entries;
}

async function removeAll(paths: string[], dryRun: boolean) {
  if (dryRun) return;
  for (const p of paths) await Deno.remove(p, { recursive: true });
}

async function pruneUnits(
  name: string,
  dir: string,
  o: Options,
): Promise<Category> {
  const plan = planPrune(await listDir(dir), o.keep);
  const paths = plan.remove.map((n) => `${dir}/${n}`);
  await removeAll(paths, o.dryRun);
  return { name, removed: paths, bytes: plan.bytes };
}

async function pruneWhole(
  name: string,
  path: string,
  o: Options,
): Promise<Category> {
  let size: number;
  try {
    size = (await diskSize(path)).size;
  } catch (e) {
    if (e instanceof Deno.errors.NotFound) {
      return { name, removed: [], bytes: 0 };
    }
    throw e;
  }
  await removeAll([path], o.dryRun);
  return { name, removed: [path], bytes: size };
}

export async function prune(o: Options): Promise<Category[]> {
  const t = o.target.replace(/\/+$/, "");
  const cats = [
    await pruneWhole("incremental", `${t}/debug/incremental`, o),
    await pruneUnits("deps", `${t}/debug/deps`, o),
    await pruneUnits("build", `${t}/debug/build`, o),
    await pruneUnits("fingerprint", `${t}/debug/.fingerprint`, o),
  ];
  if (o.coverage) {
    cats.push(await pruneWhole("coverage", `${t}/llvm-cov-target`, o));
  }
  return cats;
}

if (import.meta.main) {
  const opts = parseArgs(Deno.args);
  const cats = await prune(opts);
  const verb = opts.dryRun ? "Would free" : "Freed";
  for (const c of cats) {
    console.log(
      `${c.name.padEnd(12)} ${verb} ${
        formatBytes(c.bytes).padStart(10)
      } (${c.removed.length} paths)`,
    );
  }
  console.log(
    `${"total".padEnd(12)} ${verb} ${
      formatBytes(cats.reduce((s, c) => s + c.bytes, 0)).padStart(10)
    }`,
  );
}
