---
status: dropped
why: polish or refactor, untouched since November.
---

# bandcamp: warn only about expired cookies that authentication needs

Moved from GitHub #93.
Labels: enhancement

At startup mdma-bandcamp warns about every expired cookie it skips. On prod after 0.36.1 (2026-11-04) that was `cookie_preferences`, `_fbp`, `session`, `_rdt_uuid` and `__stripe_sid`, tracking or short-lived cookies, and the login still worked. The warning read as an expired login and sent us after a re-login nobody needed.

Done when a `warn` comes only for a missing or expired cookie that authentication depends on (such as `identity`), saying a re-login is needed; other expired cookies go to `debug` or nowhere; and only names are ever logged, never values. Nice to have: a startup check, or one in `mdma source bandcamp status`, that verifies the session against Bandcamp.

Closed without doing: polish or refactor, untouched since November.
