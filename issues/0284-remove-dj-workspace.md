---
status: open
roadmap: development-workflow
---

# Remove the dj-workspace project

VISION says there is no DJ console, yet `projects/dj-workspace` (a Bevy app) is still in the workspace and the dev profile, built and checked with everything else. Joakim chose to remove it when closing #49 (its missing reconnect).

Done when the project, its base or components used only by it, its profile entries and any recipe or CI step for it are gone, and `just check`, `just test` and `just lint` pass. Report the lines removed.
