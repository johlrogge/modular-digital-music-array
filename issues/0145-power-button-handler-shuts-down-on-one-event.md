---
status: open
roadmap: reliability
---

# Power-button handler shuts MDMA nodes down on one spurious event

Moved from GitHub #145.
Labels: bug

On stage2 (2026-11-30), plugging in a Tascam DR-40X shut it down twice: acpid logged `button/power PBTN`, and `/etc/acpi/handler.sh` ran `shutdown -P now`. There was no undervoltage (EXT5V 5.135 V, `get_throttled` 0x0). Later confirmed: both happened only with a Chromecast cable, probably power-only; with a data cable the recorder enumerated (058f:6335) and stage2 stayed up through a 2.1 GB read. So the trigger was that cable, not a Pi fault. Prod has had unexplained PBTN shutdowns too; whether they had a similar cause is open.

The hardening still stands: an appliance that people plug USB devices into must not power off on one edge.

Done when:

- an MDMA-owned acpid handler or rule, shipped in a package, needs a long press (or a second press) to shut down, and logs every PBTN event, ignored ones included;
- how the Pi 5 reports press and release (`/dev/input/event*`, `pwr_button`) is checked, so the hold can be measured;
- console and admin shutdown still work;
- a repeat with the Chromecast cable on stage2 keeps the node up and logs the ignored event.
