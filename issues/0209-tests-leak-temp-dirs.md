---
status: done
---

# Tests leak temp dirs in /tmp until it runs out of inodes

Moved from GitHub #209.
Labels: bug

On 2026-12-08 the developer machine's tmpfs `/tmp` ran out of inodes (1,048,572 of 1,048,576, with 11 GB free), and builds and tests failed with "No space left on device". Leftovers: about 181k `mdma-*` entries, mostly gateway tests (`mdma-gw-slow-fast-*`, `mdma-gw-parallel-*`, `mdma-gw-restart-*` and others, 500-1100 copies each), about 77k `test_*` and tens of thousands of `.tmp*`.

Direction (Joakim, 2026-12-08): test as much as possible without touching disk, with in-memory components swapped in through polylith (as `fact_store_memory` versus `fact_store_file`), not traits added for tests. Two steps:

1. Short term: RAII temp dirs (`tempfile::TempDir`) everywhere disk is still used, the `test_*` producer found, perhaps a shared helper and a check that counts leftovers.
2. Longer term: an inventory of disk-touching tests (gateway sockets, inbox, blob store, scan cache, …) and a plan to move them in memory (ADR-056 has since made in-memory tests the rule).

Done when a test run leaves nothing behind in `/tmp`.

Done: 5ce02063 (ci(quality): fail the test run when tests leave files in TMPDIR) / scripts/ci/test-baseline.ts
