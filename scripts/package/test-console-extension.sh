#!/usr/bin/env bash
# Test the console extension packaging helpers of lib-srcpkg.sh (ADR-049 section 9) on a fixture
# directory: which files are shipped, their modes, and that tests/ and stray files stay out.
#
# Usage: bash scripts/package/test-console-extension.sh

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/package/lib-srcpkg.sh
source "$SCRIPT_DIR/lib-srcpkg.sh"

ROOT="$(mktemp -d)"
trap 'rm -rf "$ROOT"' EXIT
FAILS=0

check() { # NAME EXPECTED ACTUAL
    if [[ "$2" = "$3" ]]; then
        echo "ok   - $1"
    else
        echo "FAIL - $1: expected [$2] got [$3]"
        FAILS=$((FAILS + 1))
    fi
}

SRC="$ROOT/console"
mkdir -p "$SRC/tests" "$SRC/sub"
echo '{}' >"$SRC/extension.json"
echo 'export const a = 1;' >"$SRC/main.js"
echo 'export const b = 1;' >"$SRC/usbLogic.js"
echo 'test' >"$SRC/tests/usbLogic.test.js"
echo 'x' >"$SRC/sub/inner.js"
echo 'notes' >"$SRC/README.md"
echo 'x' >"$SRC/main.mjs"
chmod 600 "$SRC/main.js"
chmod 755 "$SRC/usbLogic.js"

DEST="$ROOT/pkg/usr/share/mdma/console/extensions/mdma-test"
umask 077
install_console_extension "$SRC" "$DEST"

check "only the manifest and top-level js are shipped" \
    "extension.json main.js usbLogic.js" \
    "$(cd "$DEST" && find . -type f -printf '%P\n' | sort | tr '\n' ' ' | sed 's/ $//')"
check "files are 0644" "644 644 644" \
    "$(cd "$DEST" && stat -c %a extension.json main.js usbLogic.js | tr '\n' ' ' | sed 's/ $//')"
check "the directory is 0755" "755" "$(stat -c %a "$DEST")"
check "content is copied" "export const a = 1;" "$(cat "$DEST/main.js")"

mkdir -p "$ROOT/empty"
check "an empty directory ships nothing" "" \
    "$(console_extension_files "$ROOT/empty" | tr '\0' ' ')"

# console_dir_for: projects/<pkg>/console exists only for plugins that ship UI
check "a package without console/ has no extension" "no" \
    "$(console_dir_for mdma-no-such-package >/dev/null && echo yes || echo no)"

if (( FAILS > 0 )); then
    echo "$FAILS failure(s)" >&2
    exit 1
fi
echo "all console extension packaging tests passed"
