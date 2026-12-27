---
status: open
roadmap: development-workflow
---

# A build in any profile leaves Cargo.lock unchanged

Moved from GitHub #117.
Labels: bug

Every cargo run through the polylith dev profile rewrites two lines of the committed Cargo.lock, `"fact-store-file"` to `"fact-store"` and `name = "fact-store-file"` to `name = "fact-store"`. Cause (2026-11-18): the dev profile maps the `fact-store` interface to `fact_store_memory`, so the generated workspace resolves another package name than the lock, which follows the production profile. It happens in every worktree and the main checkout; on 2026-11-18 it was reverted by hand more than 15 times and nearly got into commits.

Options: give both implementations the same package name, as build-time polymorphism intends, so the lock is the same in every profile; a lockfile per profile; or `cargo polylith cargo --profile dev` restores the lock afterwards. Done when a build in any profile leaves Cargo.lock unchanged. Note at the move (2026-12-22): ADR-056 §2.2, amended 2026-12-14, has dev select the real implementation of a shipped interface, and CLAUDE.md now warns that a production-profile check renames components in Cargo.lock; the direction may have flipped, so check the current state first.

State checked 2026-12-27 (from the manifests, without a build): the direction has flipped. The committed Cargo.lock now follows the dev profile, which maps `fact-store` to `components/fact_store_memory` (package `fact-store`) and `capture-input` to `components/capture_input_fake` (package `capture-input`). The production profile maps them to `fact_store_file` (package `fact-store-file`) and `capture_input_pipewire` (package `capture-input-pipewire`), so every production-profile build renames those two packages in the lock: `just test-file-store`, the mdma-acid and mdma-capture package and cross builds, and so `just pkg-build-all` (#283). This fits ADR-056 §2.2 as amended: mdma-acid and mdma-capture, the projects that link these interfaces, are built with the production profile. The options above still apply, with the profiles swapped. Done also when `pkg-build-all` leaves `Cargo.lock` as it found it (moved here from #283).
