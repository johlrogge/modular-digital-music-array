---
status: dropped
why: a small refactor, untouched.
---

# Three /proc/mounts parsers: extract one shared component

Moved from GitHub #163.
Labels: enhancement

`/proc/mounts` is parsed in three places: `components/removable_media` (`mounts`, the only one that handles `\040` octal escapes), `boot_health` and `rpi_eeprom`.

Done when a small `proc_mounts` component, with escape handling and tests, is used by all three, and boot_health and rpi_eeprom don't depend on removable_media.

Closed without doing: a small refactor, untouched.
