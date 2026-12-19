{ pkgs, lib, ... }:

# CI base environment — the minimal closure needed to build, test, and
# package MDMA. This file IS the CI shell: when CI=true, devenv.nix adds
# nothing on top of it. The developer shell imports this and layers
# interactive tooling on top (see devenv.nix).
#
# Keeping this small shrinks the Nix closure CI must realize, which in
# turn shrinks the surface exposed to Cachix patch evictions — the cause
# of the recurring "path '…patch' is not valid" CI failures since v0.20.2.
{
  packages = with pkgs; [
    git
    just
    deno              # console JS tests (projects/mdma-console/tests-js), run in CI
    esbuild           # TypeScript to JS for the console, per file (ADR-068 S0)

    # Rust build dependencies (bindgen)
    clang
    llvmPackages.libclang

    # Cross-compilation (zig-based, simpler than gcc cross toolchain)
    zig
    cargo-zigbuild

    # Audio development
    pkg-config
    ffmpeg            # audio_decoder's build.rs generates FLAC test fixtures with it
    flac              # lossless-encoder (ADR-037) shells out to it; its tests need 1.5 or newer
  ] ++ lib.optionals pkgs.stdenv.isLinux [
    # Coverage for the test baseline (scripts/ci/test-baseline.ts); needs llvm-tools
    # below. Linux only: marked broken in nixpkgs on darwin, and the baseline step
    # runs only in the Linux CI job.
    cargo-llvm-cov
    alsa-lib
    pipewire          # link-time dep; pulls ffmpeg transitively — accepted
    xbps              # Void Linux package tools (xbps-create, xbps-rindex)
  ];

  # Rust language support
  languages.rust = {
    enable = true;
    channel = "stable";
    # Overriding components replaces devenv's default list, so the defaults
    # (rustc cargo clippy rustfmt rust-analyzer) are restated; llvm-tools-preview
    # gives cargo-llvm-cov its llvm-cov/llvm-profdata inside the toolchain sysroot.
    components = [ "rustc" "cargo" "clippy" "rustfmt" "rust-analyzer" "llvm-tools-preview" ];
    targets = lib.optionals pkgs.stdenv.isLinux [ "aarch64-unknown-linux-gnu" ];
  };

  # Environment variables for bindgen
  env.LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";

  # Tests
  enterTest = ''
    cargo polylith cargo --profile dev test
  '';
}
