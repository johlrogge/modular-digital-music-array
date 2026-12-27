// Why a console measurement (#274) must not run on a node: what every harness refuses. Pure.

/** What GET /api/player says, as far as a measurement cares. */
export interface PlayerAnswer {
  state: string;
  queue: string[];
  preview?: unknown;
}

/**
 * Why the node must not be measured as its player stands, or []: while a track plays the node moves
 * through Up next by itself (it would play the harness's tracks, and every track change redraws the
 * rows mid-sample); a preview goes back to a track. Checked before the start and again before each length.
 */
export function playbackRefusals(player: PlayerAnswer): string[] {
  const why: string[] = [];
  if (player.state === "playing") why.push("a track is playing: pause or stop it first (the node would advance through the measured queue)");
  if (player.preview != null) why.push("a preview is running: end it first");
  return why;
}

/**
 * The production names in scripts/deploy/check-host.sh, the one place they are defined: its
 * `PRODUCTION_NAMES=(…)` line. A throw when the text has no such line, or an entry that is not a
 * plain normalised name (`[a-z0-9.-]+`, as check-host.sh compares them: a quoted or uppercase
 * entry would never match), so a changed list is never read as "nothing is production".
 */
export function productionNames(checkHost: string): string[] {
  const m = checkHost.match(/^PRODUCTION_NAMES=\(([^)]*)\)/m);
  const names = m ? m[1].trim().split(/\s+/).filter(Boolean) : [];
  if (!names.length) throw new Error("no PRODUCTION_NAMES=(…) line in check-host.sh: cannot tell production from stage2");
  const odd = names.filter((n) => !/^[a-z0-9.-]+$/.test(n));
  if (odd.length) throw new Error("check-host.sh's PRODUCTION_NAMES holds " + odd.join(", ") + ", not a plain name ([a-z0-9.-]+): cannot tell production from stage2");
  return names;
}

/** A name as check-host.sh compares it: lowercase, without a trailing "." or ".local". */
const normalise = (n: string) => n.toLowerCase().replace(/\.$/, "").replace(/\.local$/, "");

/**
 * Why the harness refuses `node`, reached at `address` (node-address.sh's), or null: either is one
 * of the production `names`, as check-host.sh finds them; `why` says what the harness would do
 * there. No flag lets it through: the library harness writes mark facts to the node's log for good,
 * and the workbench's is a test node's measurement even though it writes nothing.
 */
export function productionRefusal(node: string, address: string, names: readonly string[], why: string): string | null {
  const hit = [node, address].find((n) => names.includes(normalise(n)));
  return hit === undefined ? null : node + " is production (" + hit + "): " + why;
}
