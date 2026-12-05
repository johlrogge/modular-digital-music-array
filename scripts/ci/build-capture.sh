#!/usr/bin/env bash
# Build mdma-capture for ARM64 (Raspberry Pi 5), with the PipeWire capture input
#
# The production profile picks the PipeWire `capture-input` (the dev profile has the fake).
# Requires aarch64 PipeWire sysroot at .cross/aarch64-sysroot/
# (see scripts/ci/setup-cross-sysroot.sh to create it)

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
SYSROOT="$PROJECT_ROOT/.cross/aarch64-sysroot"

if [ ! -d "$SYSROOT/usr/lib" ]; then
    echo "Error: aarch64 sysroot not found at $SYSROOT"
    echo "Run: scripts/ci/setup-cross-sysroot.sh"
    exit 1
fi

echo "Building mdma-capture for aarch64 (production profile)..."
echo "  Sysroot: $SYSROOT"

# Cross-compilation environment for PipeWire
export PKG_CONFIG_PATH_aarch64_unknown_linux_gnu="$SYSROOT/usr/lib/pkgconfig"
export PKG_CONFIG_ALLOW_CROSS=1
export BINDGEN_EXTRA_CLANG_ARGS_aarch64_unknown_linux_gnu="--sysroot=$SYSROOT -I$SYSROOT/usr/include/pipewire-0.3 -I$SYSROOT/usr/include/spa-0.2"

# Nix-provided zig bakes in a build-time cache path that doesn't exist at runtime
export ZIG_GLOBAL_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/zig"
mkdir -p "$ZIG_GLOBAL_CACHE_DIR"

# Target glibc 2.38 to match Void Linux's PipeWire build
if command -v cargo-zigbuild &> /dev/null; then
    cargo polylith cargo --profile production zigbuild --release --target aarch64-unknown-linux-gnu.2.38 \
        --bin mdma-capture
else
    cargo polylith cargo --profile production build --release --target aarch64-unknown-linux-gnu \
        --bin mdma-capture
fi

echo ""
echo "Build complete"
file target/aarch64-unknown-linux-gnu/release/mdma-capture
ls -lh target/aarch64-unknown-linux-gnu/release/mdma-capture
