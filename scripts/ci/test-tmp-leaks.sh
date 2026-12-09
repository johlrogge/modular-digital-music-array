#!/usr/bin/env bash
# Run the workspace tests with a private TMPDIR and fail if any entry is left in it.
#
# Tests that leak files or sockets in /tmp fill the tmpfs (inodes) until builds break
# (#209). Everything a test creates through the temp dir must be removed by the test
# itself, on success and on panic (tempfile::TempDir). Addresses hard-coded under /tmp
# are not caught here; there should be none.
#
# Usage: scripts/ci/test-tmp-leaks.sh [extra cargo test args...]
set -euo pipefail

# Short path, under /tmp: tests put unix sockets in their temp dirs, and a socket
# path is limited to about 107 bytes (a TMPDIR under target/ is too long).
scratch="$(mktemp -d /tmp/mdma-tl.XXXXXX)"
trap 'rm -rf "$scratch"' EXIT

echo "Running tests with TMPDIR=$scratch"
TMPDIR="$scratch" cargo polylith cargo --profile dev test "$@"

leftovers="$(find "$scratch" -mindepth 1 -maxdepth 2)"
if [ -n "$leftovers" ]; then
    echo "FAIL: tests left entries in TMPDIR (clean up with tempfile::TempDir):" >&2
    echo "$leftovers" | head -50 >&2
    echo "($(find "$scratch" -mindepth 1 | wc -l) entries in total)" >&2
    exit 1
fi
echo "OK: tests left nothing in TMPDIR"
