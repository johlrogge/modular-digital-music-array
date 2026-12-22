---
status: done
---

# Import rekordbox analysis from a Pioneer USB stick

Moved from GitHub #200.

Joakim (2026-12-07): a stick exported by rekordbox (`PIONEER/rekordbox/export.pdb` plus ANLZ `.DAT`/`.EXT`) is another way to get rekordbox's analysis into MDMA, beside the XML import (ADR-005/034), with no rekordbox running and for sticks other DJs hand you. Eventually MDMA could own the USB data.

Sketch:

- mdma-usb detects `export.pdb` on a read-only mount (ADR-048) and offers "Import rekordbox analysis".
- Read with cdj-media (`Database::from_pdb`; ANLZ grids PQTZ, cues PCOB/PCO2 and key to confirm or add there, as a cdj-media issue).
- Match through the ADR-047 track matcher, stronger when the stick's audio is hashed (ADR-046).
- Write with the XML import's enrich semantics (BPM, key, grid, memory and hot cues, rating to energy, playlists), three-way where ADR-034 applies, source "rekordbox stick"; Pioneer facts are mapped, never stored.
- Audio not in the library is offered to the USB import in the same session.
- Later: read play history (ADR-045 Phase C) and regenerate the stick from MDMA (ties to #167).

Depends on ADR-048 and cdj-media's ANLZ support. Done when a stick's analysis can be imported on the node.

Done: 2674b24c (feat(usb): import a rekordbox stick plugged into the node) / components/rekordbox_import/src/host.rs
