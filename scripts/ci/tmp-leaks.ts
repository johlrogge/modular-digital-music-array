// Pure helpers for the temp-file leak check of test-baseline.ts (#209), kept free
// of I/O so Deno tests can cover them (tmp-leaks_test.ts).
//
// Tests that leave files or sockets in TMPDIR fill the tmpfs (inodes) until builds
// break. The check runs the tests with a private TMPDIR and fails if it is not empty.

import type { Findings } from "./baseline-merge.ts";

export const MAX_LISTED_LEAKS = 50;

export type CheckFindings = Findings & {
  // Entries left in the private TMPDIR after the tests (always fatal).
  leaks: string[];
};

// Findings for the entries (relative paths) left behind; `total` counts every entry
// under the scratch dir, `entries` is what the listing is built from.
// The socket root (`mdma-ts-<uid>`, ADR-056) is a predictable home for test sockets: the
// directory itself is not a leak, what is inside it is.
const SOCKET_ROOT = /^mdma-ts-\d+$/;

export function leakFindings(allEntries: string[], allTotal: number): string[] {
  const roots = allEntries.filter((e) => SOCKET_ROOT.test(e));
  const entries = allEntries.filter((e) => !SOCKET_ROOT.test(e));
  const total = allTotal - roots.length;
  if (total === 0) return [];
  const sorted = [...entries].sort();
  const listed = sorted.slice(0, MAX_LISTED_LEAKS).map((e) => `  ${e}`);
  const more = total - listed.length;
  return [
    `tests left ${total} entries in TMPDIR (#209); use tempfile::TempDir so tests clean up after themselves:`,
    ...listed,
    ...(more > 0 ? [`  ... and ${more} more`] : []),
  ];
}

// The findings that fail the check: missing crates and leaks always, coverage only in CI.
export function fatalFindings(found: CheckFindings, inCi: boolean): string[] {
  return [...found.missing, ...(inCi ? found.coverage : []), ...found.leaks];
}
