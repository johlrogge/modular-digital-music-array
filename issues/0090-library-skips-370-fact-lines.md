---
status: dropped
why: tolerant facts (c329ba7d) count unparseable_lines and newer_kinds; the rest can come back.
---

# Library skips 370 fact lines on every load

Moved from GitHub #90.
Labels: bug

On stage2 (prod's facts plus the 2026-11-03 Bandcamp downloads), every bootstrap on 0.32.0 and 0.35.0 logs 370 `Failed to parse stream line during load` warnings: 357 `expected value at line 1 column 99`, and 13 `unknown variant Played` / `Skipped` (prod has 7 and 6 such lines). Skipped lines are left out of the projection, so any real data in them is invisible.

Done when:

1. the 357 lines are extracted from a copy (for example prod's backup in `/home/johlrogge/mdma-backups/prod-2026-11-02/`) and it's known what sits at column 99, which fact type, writer, version and dates;
2. it's known who wrote `Played`/`Skipped`, and they get a serde alias, a migration, or are documented as obsolete;
3. load warnings are one summary line per error kind, with a count and the first line number;
4. it's decided whether the CLI's offline replica (`library_projection::project_lines`) reports the same counts.

Related: #86 (play events keyed by short hashes), ADR-011.

Closed without doing: tolerant facts (c329ba7d) count unparseable_lines and newer_kinds; the rest can come back.
