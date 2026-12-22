---
status: done
---

# mdma-bandcamp crash-loops every second when no cookie file exists

Moved from GitHub #70.
Labels: bug

On a fresh node (mdma-stage, 0.27.1) mdma-bandcamp exits with `Cookie file not found: /etc/mdma/bandcamp-cookies.json` and runit restarts it every second. Measured on 2026-11-02: the log grows about 0.9 KB/s and the NVMe takes about 5 writes/s (32 KB/s), so the drive never idles. The message also points at a stale host (`http://mdma-909.local`).

A fresh install without Bandcamp credentials is a normal state. Done when the service stays up without the file, in a "not configured" state reported to the gateway and console (or waits for the file with a long backoff), and the message names no stale host.

Also check who writes `/etc/mdma/bandcamp.conf` first: a WipeAll install logged "already exists, skipping seed", and `xbps-query -o` finds no owning package.

Done: 5502f666 (fix(bandcamp): stay up in not-configured state when cookie file is missing (#70)) / projects/mdma-bandcamp/src/service.rs
