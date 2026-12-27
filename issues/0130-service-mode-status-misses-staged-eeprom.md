---
status: dropped
why: harmless by its own text or has a workaround; untouched.
---

# service-mode status says "not armed" right after enable

Moved from GitHub #130.
Labels: bug

Seen on stage2 with v0.41.0: `mdma admin service-mode enable` says "Service mode armed", but `service-mode status` right after says "not armed". The reboot did come up on the beacon SD, so `enable` worked.

Cause: `status` derives `service_mode_armed` from the active EEPROM config (`projects/mdma-admin/src/service.rs`, around line 100), while `enable` stages `pieeprom.upd` on the bootfs for the next boot.

Done when `status` also looks for a staged `pieeprom.upd` (the same lookup as `rpi_eeprom`: `/boot`, then `/boot/firmware`), ideally parses its BOOT_ORDER, and reports e.g. `ARMED (pending: SD-first boot order staged, applies on next reboot)`. A staged `disable` is reflected the same way.

Closed without doing: harmless by its own text or has a workaround; untouched.
