---
status: dropped
why: cosmetic, and needs a cdj-media API.
---

# Stick import: show the rekordbox export date in the plan

Moved from GitHub #221.
Labels: enhancement

The node's stick plan has `RekordboxPlanSummary.exported`, but it is always `None`, because the `StickCollection` that `pioneer_import` reads doesn't expose the export date. Found in the S10 review (ADR-057 node path).

Done when the export date is read through cdj-media's Stick API (asking cdj-media if it isn't exposed; MDMA doesn't parse the pdb itself), carried in `StickCollection`, and filled into `exported`, so the Drives page shows e.g. "exported 2026-12-01".

Closed without doing: cosmetic, and needs a cdj-media API.
