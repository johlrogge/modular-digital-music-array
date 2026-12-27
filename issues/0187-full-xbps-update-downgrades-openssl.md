---
status: dropped
why: sshd was shown to survive the downgrade.
---

# Full xbps update would downgrade OpenSSL under sshd on the Pis

Moved from GitHub #187.

On stage2 (2026-12-05), openssh 10.6p2_1 ran against OpenSSL 3.6.5, but `xbps-install -nu` listed libcrypto3, libssl3 and openssl 3.5.10_1 as updates: older, so the configured mirror lags wherever 3.6.5 came from. Prod is likely the same, with about 55 pending updates.

Tested on stage2 with the serial console: a full `xbps-install -Syu` (46 updates) did downgrade them with no warning, but sshd survived (`sshd -t` passes, logins work before and after reboot, `ssh -V` reports 3.5.10). The kernel went 6.12.114 to 6.12.119 cleanly and the node rebooted with every service up. New finding: the old kernel's modules were removed, so there is no module fallback if a new kernel misbehaves.

Still open, lower priority now: why the provisioned image had 3.6.5 (check each Pi's repo list and mirror, `xbps-query -R`), making the repos consistent, and whether the console's Updates flow should warn on or refuse a library downgrade. Done when those are answered.

Closed without doing: sshd was shown to survive the downgrade.
