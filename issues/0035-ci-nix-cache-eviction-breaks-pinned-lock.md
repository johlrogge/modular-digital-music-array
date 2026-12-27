---
status: dropped
why: one transient failure in 0.20.2, no recurrence logged.
needs: [33]
---

# CI: binary-cache eviction breaks evaluation of the pinned lock

Moved from GitHub #35.
Labels: bug

The `v0.20.2` master push (run `26693535377`) failed in "Setup cross-compilation sysroot" with `error: path '/nix/store/bd12hf82k0sqka3rwis91fi7vfhgqy2l-CVE-2025-5244.diff' is not valid`. A rerun on a fresh runner passed: the pin is fine, the cache briefly couldn't serve that path.

When it fires: rerun the failed jobs; if that fails twice, commit a `devenv update` and trigger again.

Done when #33 (weekly devenv update) has landed and about four weekly update cycles pass without a recurrence. If that isn't enough, slim the CI devenv shell so fewer derivations depend on such patches.

Closed without doing: one transient failure in 0.20.2, no recurrence logged.
