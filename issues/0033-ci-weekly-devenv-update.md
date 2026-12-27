---
status: dropped
why: one transient failure in 0.20.2, no recurrence logged.
---

# CI: weekly automated devenv update to prevent stale-lock flakes

Moved from GitHub #33.
Labels: enhancement

CI on the 0.20.2 master push failed because `devenv.lock` pointed at a Nix store path (`...-CVE-2025-5244.diff`) that the binary cache no longer served (see #35). Staying current with `devenv-nixpkgs/rolling` keeps the lock on paths the cache still has.

Done when a weekly scheduled workflow runs `devenv update` and opens a change against `develop` with the lock diff and the nixpkgs revision in its title or body, and its CI is the validation. Merging stays human-gated at first; cadence is Joakim's call. Out of scope: moving to a stable channel, dropping the lock, self-hosting Cachix.

Closed without doing: one transient failure in 0.20.2, no recurrence logged.
