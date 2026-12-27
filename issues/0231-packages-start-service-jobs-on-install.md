---
status: dropped
why: not planned or not urgent by its own text; the decided text stays in this file.
---

# Packages can start service jobs on install (e.g. a spectrum backfill)

Moved from GitHub #231.
Labels: enhancement

Joakim (2026-12-17): a package update that adds derived data (today spectrum files, ADR-054; later other identity-lane outputs) could queue the job itself, instead of someone running `mdma library identity backfill --spectrum` through the gateway. It matters most for beta nodes like dudemusic, reachable only on their own network.

Open: how a package declares a job (xbps post-install hook, or a marker the service picks up at startup). The job runs on the identity lane with its normal pacing and free-space refusal, never on the install path, and is idempotent.

Not planned yet; until then the CLI backfill is the way (beat grid editor slice 1c-3). Done when an update that adds derived data starts its own backfill.

Closed without doing: not planned or not urgent by its own text; the decided text stays in this file.
