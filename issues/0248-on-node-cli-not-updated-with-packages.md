---
status: dropped
why: duplicate of #169.
---

# The on-node mdma CLI isn't updated with the node packages

Moved from GitHub #248.
Labels: enhancement

Testing 0.67.0 on stage2 (2026-12-20): every mdma package updated to 0.67.0_1 through the Updates page, but `/usr/bin/mdma` stayed at 0.66.0, since it was hand-deployed with `just deploy-cli` and is in no package. On-node features such as `mdma rekordbox import <stick> --grids-only` for a stick in the node were missing after a normal update. (`deploy-cli` then defaulted to prod; #256 since made deploys name the host.)

Same need as #169. Done when the aarch64 `mdma` CLI (and `mdma-tui`) ship as an xbps package, or in an existing one, so Update all keeps them in step with the services.

Closed without doing: duplicate of #169.
