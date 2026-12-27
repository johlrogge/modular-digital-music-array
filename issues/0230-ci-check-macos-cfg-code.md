---
status: dropped
why: not planned or not urgent by its own text; the decided text stays in this file.
---

# CI: macOS-only cfg code is not compiled before a release

Moved from GitHub #230.
Labels: enhancement

#226 added a `cfg(target_os = "macos")` block (storage_primitives `volume_of`, `diskutil info -plist`). Only its plist parser is tested on Linux; the macOS code is compiled only by the release-tag macOS job, so a compile error would first show on a release.

Done when, without a macOS runner, `devenv.nix` adds the `aarch64-apple-darwin` target, a `just check-macos` recipe runs `cargo polylith cargo --profile dev check --target aarch64-apple-darwin -p storage_primitives` (widened to `-p mdma-cli` if it checks without an SDK; `cargo check` doesn't link), and it runs as one step in the existing Linux test job.

Closed without doing: not planned or not urgent by its own text; the decided text stays in this file.
