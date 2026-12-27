---
status: open
roadmap: rekordbox
---

# Laptop disk housekeeping for exported audio (rekordbox and CDJ exports)

Moved from GitHub #212.
Labels: enhancement

Exports to rekordbox and CDJ sticks copy audio onto the laptop, and with the "MDMA is the master" flow (ROADMAP Priority 20: export unanalysed tracks, analyse in rekordbox, stick back into MDMA) the copies pile up; most users lack 2 TB of laptop disk (Joakim, 2026-12-10).

Decided (Joakim, 2026-12-10):

- The export records per track when it was exported and where its copy is (today the exchange file has one `last_export` per node).
- Housekeeping keeps the export folder under a size budget by removing copies of analysed tracks (MDMA has a beat grid), oldest export first. Unanalysed tracks are never removed.
- Dry run first; nothing outside MDMA's export folder is touched.
- A removed copy showing as a missing file in rekordbox is fine; no removal list for rekordbox.

Also wanted: a size cap on an export (e.g. `mdma rekordbox export --unanalysed --max-size 20G`) in a stable order, reporting what was left out, and the export folder's usage shown in the CLI, later the console.
