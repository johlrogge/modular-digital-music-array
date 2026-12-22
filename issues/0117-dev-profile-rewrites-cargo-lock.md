---
status: open
---

# Dev-profile builds rewrite Cargo.lock from fact-store-file to fact-store

Moved from GitHub #117.
Labels: bug

Every cargo run through the polylith dev profile rewrites two lines of the committed Cargo.lock, `"fact-store-file"` to `"fact-store"` and `name = "fact-store-file"` to `name = "fact-store"`. Cause (2026-11-18): the dev profile maps the `fact-store` interface to `fact_store_memory`, so the generated workspace resolves another package name than the lock, which follows the production profile. It happens in every worktree and the main checkout; on 2026-11-18 it was reverted by hand more than 15 times and nearly got into commits.

Options: give both implementations the same package name, as build-time polymorphism intends, so the lock is the same in every profile; a lockfile per profile; or `cargo polylith cargo --profile dev` restores the lock afterwards. Done when a build in any profile leaves Cargo.lock unchanged. Note at the move (2026-12-22): ADR-056 §2.2, amended 2026-12-14, has dev select the real implementation of a shipped interface, and CLAUDE.md now warns that a production-profile check renames components in Cargo.lock; the direction may have flipped, so check the current state first.
