---
status: dropped
why: an idea waiting for a design; not scheduled.
---

# Opt-in fact layer stored on the USB device itself

Moved from GitHub #167.
Labels: enhancement

Joakim's idea (2026-12-02), to plan later, not part of the recordings slices: a registered USB device carries its own fact layer in a `.mdma/` directory (its identity marker and its fact log), so its content is searchable and active when plugged in, and what is known about it survives across nodes and reconnects.

- Opt-in: writing facts to a device needs explicit consent; the default stays read-only.
- On connect, reconcile stored facts with the files (deleted, added, changed; re-hash only what size and mtime say changed) and write corrections before the layer goes active.

Design questions: a separate log per device merged as a layer (ADR-035) and which side is authoritative; robustness on exFAT/FAT (append-only, checksummed records tolerating a torn tail); writes from several nodes (latest-wins per key and source); a recorder formatting the card (new identity, or re-adopt by content); space on small sticks and whether firmware such as the DR-40X tolerates the directory; and how it relates to label-associated stick sync and the recordings join.

Done when there is a plan (and ADR) answering these.

Closed without doing: an idea waiting for a design; not scheduled.
