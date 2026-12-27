---
status: done
---

# Extensible node: optional packages chosen at provisioning, each announcing what it provides

Moved from GitHub #88.
Labels: enhancement

Joakim's idea (2026-11-03): MDMA becomes extendable. At provisioning the user picks optional packages (bandcamp source, console, rekordbox tooling, later sources and clients) instead of every unit getting all of them. Each installed package announces what it provides (service, source, capabilities, version), and the CLI and clients show only what the node has, so there are no `mdma bandcamp ...` commands on a node without mdma-bandcamp.

To build on: the gateway finds sources in `/run/mdma/sources/*.sock`; its `Identify` returns a `NodeIdentity` that could carry capabilities; `SourceError::Unsupported` exists; stage 4 installs the xbps packages.

Design questions: a manifest per package (for example `/usr/share/mdma/capabilities.d/*.toml`), runtime registration with the gateway, or both; what a capability is; how the CLI caches them per node next to its offline replica; versioning against ADR-004's redeploy-together rule; how the beacon offers packages and how upgrades add or remove them; and authentication, eventually.

Done first: an ADR, before any implementation.

Done: ADR-038 §6.5 (mdma-plugin tag, Optional plugins on the Updates page). The profile half is #276.
