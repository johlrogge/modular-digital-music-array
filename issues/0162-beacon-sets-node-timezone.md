---
status: open
roadmap: onboarding
---

# Beacon doesn't set the node timezone (/etc/localtime)

Moved from GitHub #162.
Labels: enhancement

Nothing in provisioning sets `/etc/localtime` or a TZ, so nodes most likely run in UTC. Recordings from the Tascam DR-40X store local wall-clock time without a zone, and turning them into instants (display, the future `RecordedAt` fact) needs the node's zone. Joakim's recorder is on Swedish time.

Done when:

- the beacon asks for or derives a timezone (default Europe/Stockholm?) and sets `/etc/localtime` in stage5;
- the node timezone is a node setting services can read, rather than relying on `chrono::Local`;
- stage2 and prod are migrated through a package step, not by hand;
- `readlink /etc/localtime` on stage2 shows it.
