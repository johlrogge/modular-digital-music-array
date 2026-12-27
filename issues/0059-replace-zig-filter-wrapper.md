---
status: dropped
why: the wrapper works.
---

# Replace the zig-filter.sh wrapper with a cargo-zigbuild that handles --fix-cortex-a53-843419

Moved from GitHub #59.
Labels: enhancement

rustc 1.99.1 (from the devenv.lock bump in c50d54a) passes `-Wl,--fix-cortex-a53-843419` for `aarch64-unknown-linux-gnu`, and every aarch64 link failed with `unsupported linker arg`; neither cargo-zigbuild 0.20.1 nor zig 0.15.2 handles it. The 0.25.2 stopgap: `scripts/ci/zig-filter.sh` strips the flag, selected by `export CARGO_ZIGBUILD_ZIG_PATH` in the `justfile`. That's safe, since the erratum is Cortex-A53's and the Pi 5 has A76 cores.

Done when a cargo-zigbuild that filters the flag (check 0.23.4's changelog, in nixos-unstable) comes from `nix/ci-base.nix` / `devenv.nix`, the wrapper and the export are gone, and `just ci-build-all` passes.

Closed without doing: the wrapper works.
