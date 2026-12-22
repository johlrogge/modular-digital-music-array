---
status: done
---

# Deploys must never go to production by default

All 12 `deploy-*` recipes with a host in the `justfile` used `env_var_or_default("PI_HOST", "mdma-johlyroger.local")`. Without a host, they deployed to the production Pi; it happened twice on 2026-10-24. `.claude/settings.local.json` allowed `Bash(git push:*)` without asking.

Done when:

- `just deploy-<service>` without a host stops with an error that says how to give one. `PI_HOST` still works.
- A deploy to production needs `--production` after the host. Every recipe uses the same check, in one place, before the cross build and again before the copy.
- `git push` is denied for agents in the settings (generated from `devenv.nix`), not only in `CLAUDE.md`.
- `RELEASING.md` and the skill `mdma-devops` say the same.

Not in this issue: `MDMA_NODE` in `devenv.nix` still points at production; a key of its own for stage2; `just pi-ssh` opens a shell on production without a check.

Branch: feature/safe-deploy-host.
