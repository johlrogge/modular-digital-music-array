---
status: done
---

# CI: build-macos job sometimes cancelled after about 15 min on develop

Moved from GitHub #179.
Labels: bug

At least twice on 2026-12-03 (runs 47122648552 and 47161398286), `build-macos` on a develop push ended cancelled after about 15 minutes with no failing step; a rerun passed. No `timeout-minutes` is set, and the concurrency group `pages-${{ github.ref }}` only cancels on the same ref; in 47161398286 no newer develop push happened, though the v0.50.1 tag and master runs started at the same time. The develop run then shows as failed, hiding real failures; the tag run's `release` job needs build-macos.

To investigate: the cancelled job's runner logs or annotations (preemption, macOS minutes or concurrency limits on the account) and the correlation with parallel tag and master runs.

Possible fixes: an explicit `timeout-minutes` to tell a timeout from a cancel; skipping build-macos on plain develop pushes (it only matters for tags); a retry wrapper. Done when develop runs no longer end cancelled for this reason.

Done: 0e1cc55c (ci: build release binaries only on tags, run cucumber tests once) / .github/workflows/build-and-package.yml
