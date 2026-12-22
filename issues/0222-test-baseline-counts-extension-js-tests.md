---
status: done
---

# Test baseline: also count console extension JS tests

Moved from GitHub #222.
Labels: enhancement

`scripts/ci/test-baseline.ts` counts JS tests only under `projects/mdma-console/tests-js/` (`CONSOLE_JS_DIR`). The extensions' own tests (`projects/<pkg>/console/tests/`, ADR-049 §9, e.g. the usb extension's 111) run in `just console-js-test` but aren't in the baseline, so deleting them wouldn't fail the gate.

Done when the plugin test directories are counted too, per extension or as one total, and the no-regression baseline covers them.

Done: 667f91f1 (build(console): compile static scripts with esbuild in build.rs) / scripts/ci/test-baseline.ts
