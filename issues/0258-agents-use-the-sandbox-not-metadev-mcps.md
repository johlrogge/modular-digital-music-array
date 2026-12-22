---
status: done
---

# Agents use the sandbox, not metadev MCPs

Sessions now run under bubblewrap with a secrets manager, and Ludwig gives them an ssh agent for stage2 (ludwig#30). Metadev's MCP servers wrap what the sandbox already allows, and they don't share its setup: on 2026-12-22, `mcp__ssh__ssh_run` failed for #257 (Settings > Speakers on utsikt) because it looks for `~/.metadev/projects/modular-digital-music-array/.ssh`, while plain `ssh admin@mdma-stage2.local` worked. Joakim agreed (Ludwig question 219) to replace the MCPs with plain commands in the sandbox.

Done when:

- The ssh, git, just, rust-codebase and other metadev MCP servers are dropped from this project. Agents run `ssh`, `git`, `just` and `cargo polylith` themselves, inside the sandbox.
- Secrets come from the secrets manager, never from files an agent can read.
- CLAUDE.md's "Tool Usage Policy" and "Coordinator Rules" say so. The rule "no Bash fallback for a failing MCP tool" goes away with the MCPs.
- The agent definitions, plain committed files in `.claude/agents/` (Ludwig's architect, minion, product-owner and reviewer; MDMA's own devops, glenn-c, ci and test), list the tools they now need instead of the MCP tools.
- The rules that still hold stay: agents never push, production needs Joakim's OK, and `hostname` comes before any command on a Pi.

## Joakim's answers (Ludwig question 240, 2026-12-22)

- MDMA gets every key it needs from Bitwarden Secrets Manager. If it lacks a secret, it asks Ludwig for it.
- `voidlinux` is a secret. It is the default and documented, but nodes may get another password, and that goes in the secrets manager.
- Outside the sandbox he picks the node with `mdma node select`. just recipes should always name the node, perhaps through environment variables.
- Retire all of metadev and rebuild from the ground up. Work out the needs and their replacements together with Ludwig.

So the scope grows: not only metadev's MCP servers, but its agents, skills, boundary text and generated settings too. glenn-c's first plan (dropping MCPs slice by slice inside metadev) is replaced by working out the needs with Ludwig first.

## Done (2026-12-22)

Merged into develop as 1b467f2f, reviewed. Checked after the session restart:
- devenv starts without metadev, and every tool is on PATH.
- No `.mcp.json`; the agents are the eight plain files.
- `git push` is denied.
- ssh to stage2 uses the new `restrict` key (mdma-stage2-agent), and `just deploy-console mdma-stage2.local` works with it.
- Production answers `hostname` (read-only).
