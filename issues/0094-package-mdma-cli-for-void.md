---
status: dropped
why: duplicate of #169; laptops are covered by self-update and the installer.
---

# Package mdma-cli as a Void package

Moved from GitHub #94.
Labels: enhancement

There is no `void-packages/srcpkgs/mdma-cli`; on Linux `mdma` comes only from `cargo polylith cargo --profile production build -p mdma-cli`. macOS has `scripts/install-mdma-macos.sh`, and desktop integrations such as `scripts/polybar/mdma-now-playing.sh` have nothing to point at.

Done when CI builds and publishes an `mdma-cli` xbps package like the services, with the `mdma` binary and bash, zsh and fish completions generated at build time by `mdma generate-completions <shell>` (they must match the hicli-based CLI, ADR-015), and the polybar script's install hint points at it.

Closed without doing: duplicate of #169; laptops are covered by self-update and the installer.
