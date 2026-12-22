---
status: done
---

# just-ci MCP allowlist lacks pkg-verify-static (release step 4)

Moved from GitHub #125.
Labels: enhancement

RELEASING.md step 4 runs `just pkg-verify-static` after bumping the template versions, but the project's `just-ci` MCP server refused it as not allowed, so the coordinator fell back to Bash and the code-minion couldn't run it at all. The proposed fix was to add it to the just-ci allowlist in devenv.nix.

Note at the move (2026-12-22): #258 (agents use the sandbox, not metadev MCPs) drops these MCP servers and agents now run `just` themselves, so this is likely obsolete; check that `just pkg-verify-static` runs in the sandbox and close it.

Obsolete: the just-ci MCP is gone (4d98e7cd chore(devenv): drop metadev, #258); agents run `just pkg-verify-static` directly, and it passes in the sandbox.
