---
status: dropped
why: superseded by the laptop serial console on ttyAMA10 (#186, runbook).
---

# Always-on serial console: stage2's GPIO UART logged by prod over USB

Moved from GitHub #138.
Labels: enhancement

A stage2 hang leaves nothing: the logs just stop. Capture its kernel console all the time with a USB serial adapter on prod, wired to stage2's GPIO UART (GPIO14 TX, GPIO15 RX, GND, TX and RX crossed, 3.3 V). Prod stays on Ethernet; stage2 runs on Wi-Fi so the stalls of #69 can recur while recorded.

Done when:

- stage2's `config.txt` enables the GPIO UART console (`enable_uart=1`, `dtparam=uart0_console`), with the right ttyAMA for a Pi 5 (the beacon cmdline writes `console=ttyAMA0,115200`);
- prod runs a runit service logging `/dev/ttyUSB0` at 115200 with timestamps (svlogd), rotated, surviving unplug and replug;
- a full stage2 boot is recorded, and a SysRq or panic test shows the kernel's last messages arrive;
- it is decided whether this becomes a product feature or stays a dev rig.

While in there, revisit the beacon cmdline's Pi 3 leftovers (`smsc95xx.turbo_mode`, `dwc_otg.lpm_enable`, `elevator=noop`) and `kgdboc` on the console UART.

Closed without doing: superseded by the laptop serial console on ttyAMA10 (#186, runbook).
