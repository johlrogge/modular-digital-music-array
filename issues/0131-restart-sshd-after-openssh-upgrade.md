---
status: dropped
why: harmless by its own text or has a workaround; untouched.
---

# Restart sshd after an openssh upgrade in the update path

Moved from GitHub #131.
Labels: bug

After the 0.41.0 deploy (2026-11-19/20), ssh to stage2 broke: first `kex_exchange_identification: read: Connection reset by peer`, then, after a power cycle, no SSH banner at all. Services kept working. Host keys, config and libs were fine, and the NVMe's own sshd ran normally in a chroot. A full `xbps-install -Su` had upgraded openssh 10.6p1_2 to 10.6p2_1 (and zlib to 1.4) without restarting sshd; the old listener re-executing the new `sshd-session` plausibly caused the resets (inferred, not proven). The power-cycled boot started with a 1970 clock, stepped by chrony about 70 s later.

Done when:

- the update path restarts sshd (`sv restart sshd`) after any update that touches openssh, or after every `-Su`;
- after the stage2 reinstall, sshd runs with `LogLevel DEBUG3` for the first connections, to catch the banner hang if it recurs;
- whether the 1970 boot clock (no RTC battery?) affects sshd is checked.

See #187 for the later finding that an OpenSSL downgrade alone doesn't break sshd.

Closed without doing: harmless by its own text or has a workaround; untouched.
