---
status: open
---

# Agents use the sandbox, not metadev MCPs

Sessions now run under bubblewrap with a secrets manager, and Ludwig gives them an ssh agent for stage2 (ludwig#30). Metadev's MCP servers wrap what the sandbox already allows, and they don't share its setup: on 2026-12-22, `mcp__ssh__ssh_run` failed for #257 (Settings > Speakers on utsikt) because it looks for `~/.metadev/projects/modular-digital-music-array/.ssh`, while plain `ssh admin@mdma-stage2.local` worked. Joakim agreed (Ludwig question 219) to replace the MCPs with plain commands in the sandbox.

Done when:

- The ssh, git, just, rust-codebase and other metadev MCP servers are dropped from this project. Agents run `ssh`, `git`, `just` and `cargo polylith` themselves, inside the sandbox.
- Secrets come from the secrets manager, never from files an agent can read.
- CLAUDE.md's "Tool Usage Policy" and "Coordinator Rules" say so. The rule "no Bash fallback for a failing MCP tool" goes away with the MCPs.
- The agent definitions in `devenv.nix` (devops, code-minion, commit, test and the rest) list the tools they now need instead of the MCP tools.
- The rules that still hold stay: agents never push, production needs Joakim's OK, and `hostname` comes before any command on a Pi.
