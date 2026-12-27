---
status: dropped
why: d5bd9ac3 made the library source-agnostic, so the spelling coupling is gone.
---

# bandcamp: introduce a canonical source-name constant

Moved from GitHub #4.
Labels: enhancement

The string `"bandcamp"` appears in the status name, the retract source filter, the CLI and protocol tests. It must match exactly between the service, the library's retract filter (`FactOrigin` to source name) and the `MusicValue::Source` facts written at ingest.

Done when one shared constant (for example `pub const SOURCE_NAME: &str = "bandcamp";`) is the only place the name is spelled, and other sources follow the same pattern.

Closed without doing: d5bd9ac3 made the library source-agnostic, so the spelling coupling is gone.
