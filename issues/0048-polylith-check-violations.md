---
status: dropped
why: polylith_check is in no recipe or CI.
---

# polylith_check: pre-existing violations

Moved from GitHub #48.
Labels: bug

`polylith_check` reported violations older than the dj-workspace branch (2026-07-07):

1. `fact-store-file` is not in the root workspace's members.
2. `mdma-beacon`'s `axum` lacks the `multipart` feature the workspace declares.
3. `mdma-bdd` hardwires `library-service-stub` with `package = "library-service-stub"` instead of a profile swap; needs an architect's call.
4. All 46 bricks lack `version.workspace = true`; one mechanical commit.

Done when `polylith_check` reports none of them.

Closed without doing: polylith_check is in no recipe or CI.
