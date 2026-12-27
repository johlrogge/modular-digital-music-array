---
status: dropped
why: a small refactor, untouched.
---

# nng_transport: take the DNS cache directory as a parameter

Moved from GitHub #180.

nng_transport finds its DNS cache with `dirs::cache_dir()` (`src/lib.rs`, around 205), inside `write_cached_ip` and `read_cached_ip`, while every other client path comes from `mdma_client::ClientEnv` / `Locations`. It duplicates `Locations.cache`, and a test dialling a hostname would write to the developer's real `~/.cache/mdma/dns-cache` (none does today). Follow-up from feature/client-env.

Scoping found it is reached from the whole connect family (`connect`, `connect_with_timeout`, `connect_with_request_timeout`, `dial`), `resolve_tcp_hostname`, `SharedSocket::connect*` and `ReqSlot::new` with its redials: about 23 files (nng_transport, the client wrappers, every service main).

Options: A, thread a `DnsCache` value through every resolve and connect constructor; B, a set-once process-wide `OnceLock` (global state, which ADR-043 moved away from); C, only resolvers take `&DnsCache` and connects default to none (services lose the cache until threaded). Leaning A, as its own planned slice; not urgent.

Done when the transport takes its cache directory from the caller, services pass their own, and mdma_client passes `Locations.cache`.

Closed without doing: a small refactor, untouched.
