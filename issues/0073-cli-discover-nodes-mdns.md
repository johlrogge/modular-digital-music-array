---
status: done
---

# CLI: discover MDMA nodes over mDNS/DNS-SD and remember the chosen one

Moved from GitHub #73.
Labels: enhancement

The CLI should work right after download, without `MDMA_NODE`: find nodes on the LAN, let the user pick, remember it. Design agreed 2026-11-02:

- Nodes publish `_mdma._tcp` on 5555 through an avahi service file the gateway's run script writes, with TXT `id`, `name` (both the hostname from `/etc/hostname`, not avahi's name, which can become `mdma-stage-3`), `ver`, `kind=node`, `proto=1`.
- A gateway-protocol request returns `{id, name, version}`, so the CLI can confirm a cached IP is still the same node (stage and prod swap switch ports).
- A new `node_discovery` component on `mdns-sd` (pure Rust, works on macOS) resolves in order: `--node`, then `MDMA_NODE` (neither changes the cache); local IPC; the cache in `<config_dir>/mdma/node.json` (cached IP with id check, then a fresh `.local` lookup without stale fallback, then browse by id, else an error or a pick list on a TTY, never another node on its own); with no cache, one node found is used, several give a pick list or an error.
- Commands: `mdma node list`, `mdma node select [name]`, `mdma node forget`, optionally `mdma node show`.
- `nng_transport::resolve_hostname_to_ipv4` silently falls back to a cached IP; the lookup step needs a variant without it.

Phases: A, the avahi file and identity request; B, `node_discovery` and the CLI; C, the beacon also publishes `_mdma-beacon._tcp` on port 80 with TXT `kind=beacon` and `id=<installed hostname>` when #72's read-only root is available, keeping the hostname `welcome-to-mdma` (several beacons on one network are not supported, so no renaming); D, the TUI uses `node_discovery`.

Joakim verifies on macOS (expect the Local Network prompt). Phase A needed packaging to ship the gateway's `REMOVE` and `depends="avahi"` (#75).

Done: 1205aa20 (node_discovery, _mdma._tcp in the gateway run script).
