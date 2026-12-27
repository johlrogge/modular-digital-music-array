---
status: done
---

# Share the music library and an ingest inbox as network drives for Mac

Moved from GitHub #189.

Joakim (2026-12-05): show Mac users the symlinked music library as a network drive, plus an inbox for new files. Sketch, to plan:

- SMB through Samba, advertised over mDNS (`_smb._tcp` through avahi) so the node appears under Network in Finder.
- Library share, read-only: Samba follows the symlinks into the content-addressed store (`follow symlinks`, maybe `wide links`; weigh the security).
- Inbox share: a drop folder the library's ingest picks up once a file is completely written (settle time or close event), reusing today's trigger and ADR-037 for AIFF.
- Finder compatibility with `vfs_fruit` and `streams_xattr`; `.DS_Store` and `._*` never reach the library or ingest.
- Access: guest read-only for the library on the home LAN, a password or key-holder-approved account for the inbox (compare #188); decide the default.
- Packaging as an optional `mdma-share` plugin (ADR-038) with its own runit service; the console shows the share addresses.
- Samba must not cause playback dropouts on a Pi 5.

Done when both shares work from Finder on a node, installed as a plugin.

Done: 812a79e8 (mdma-share plugin).
