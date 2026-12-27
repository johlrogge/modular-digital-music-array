---
status: open
roadmap: onboarding
---

# Beacon update page hangs at "Update started" when already current or on failure

Moved from GitHub #67.
Labels: bug

`templates/update.html` stops waiting only on "Beacon updated successfully" or "Page will reload automatically". When the beacon is already up to date, or the update fails, neither comes, and the page waits forever. `routes/update.rs` also logs "Beacon update completed successfully" for the already-current case.

Done when `update_beacon_from_repo` returns the outcome (`Updated`, `AlreadyCurrent` or an error) and the route ends each case with a fixed message the page recognises, such as "Update finished: already at latest version" or "Update failed: ...".
