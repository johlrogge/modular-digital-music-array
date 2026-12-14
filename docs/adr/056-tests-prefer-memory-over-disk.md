# ADR-056: Tests prefer memory over disk

## Status

Accepted, 2026-12-09 (Joakim). Builds on ADR-001. Links #209 (tests leaked temp files and sockets into /tmp).

## Context

- #209: tests left files and sockets in `/tmp`. The leaks were fixed one by one; the cause is that most tests reach for the disk when memory would do.
- Joakim (2026-12-09): test as much as possible without touching the disk; use polylith; add no traits only for tests.
- NNG's inproc transport lives in the process, needs no socket file, listens synchronously and is already used in some tests. About 385 `library_service` tests go through an in-process ACID server whose sockets were files in a TempDir.

## Decision

1. **inproc is the default test transport.** Names come from `nng_transport::unique_inproc(tag)` (`inproc://<tag>-<n>`, a process-wide counter), behind the `test-support` Cargo feature of `nng_transport`, enabled as a dev-dependency spelled in each crate's own manifest. inproc names are global to the process, so every test takes its own. Addresses stay strings; there is no new address type.
   - ipc is for cross-process tests, and for one real-transport smoke test per crate that has ipc code. Those always live in a TempDir.
   - Pub/sub keeps its slow-joiner behaviour: a subscriber needs a readiness handshake, never a sleep.
2. **The order of ways to avoid I/O:**
   1. extract the pure part (a plan, a parse, a decision) and test that;
   2. a same-interface memory component swapped at build time (polylith), never a trait on top;
      *Amended 2026-12-14:* a per-profile swap is allowed only when every project linking the interface is built with the profile that selects the real implementation. Today dev builds the CLI and most node services, so their interfaces must select the real implementation in dev.
   3. a value or a function as the seam;
   4. `std::io` `Read`/`Write` (a `Cursor`).

   No trait is added only for tests.
3. **"I/O is the thing" suites** (the file store, blob moves, the inbox) stay on disk, in an RAII `TempDir`, never in a raw `/tmp` path.
4. **`fact-store` owns log identity** (the epoch and whether a log exists). The memory implementation is diskless; the file and memory implementations pass one shared contract-test list.
5. **Source discovery stays a directory of sockets in production.** Addressing becomes a separate function, so tests can use inproc.
6. **Loopback TCP on port 0 is allowed** in tests. Tests that need the real network or avahi are `#[ignore]` by default, with an explicit opt-in recipe.
7. **The coverage ratchet applies to every slice.**
8. **On-disk test sockets live under one MDMA-owned root.** Every test dir that holds ipc sockets (a fake source in the CLI, an ipc smoke test, source-discovery marker dirs) comes from `nng_transport::test_support::socket_dir(tag)` (same `test-support` feature): `$TMPDIR/mdma-ts-<uid>/<pid>-<tag>-<random>/`, an RAII `TempDir`. The root is short (unix socket paths stay under about 107 bytes), only MDMA tests write to it, and the pid in the name tells a live run from a dead one. At the start of a test run, `scripts/ci/socket-sweep.ts` (run by `test-baseline.ts` and by `just test-sockets-sweep`) removes the dirs of dead pids from the real `$TMPDIR` and never touches a live run's (parallel worktrees share the root); on hosts without `/proc`, dirs older than an hour go. The sweep is only in the script; the Rust helper just creates dirs. The TMPDIR guard of the leak check moves `$TMPDIR`, and with it the root, to a fresh dir per run, so a leak inside the root is still caught.

Production behaviour does not change: the same ACID server and client code runs, only the address differs.

## Decided defaults (Joakim, 2026-12-09)

1. `unique_inproc()` lives in `nng_transport` behind a `test-support` feature (the pattern `retry` and `playlist-edit` use).
2. No new address type.
3. An in-memory blob/cover store is postponed; pure plans are extracted first.
4. In tests ACID's epoch stays in memory (behind `fact-store`).
5. A small CI job with the production profile.
6. avahi/real-DNS tests become `#[ignore]` with an opt-in recipe.

## Slices

1. `library_service` ACID helper on inproc.
2. CLI FakeServices, library stub, bandcamp.
3. Remaining hardcoded `/tmp` sockets.
4. Gateway.
5. Replace sleeps with readiness.
6. `fact-store` epoch and log identity. **Done, 2026-12-09.**
   - Both `fact_store_memory` and `fact_store_file` expose `LogStore` (`new`, `create_log`, `log_exists`, `open_log`, and with the `test-support` feature `temporary`) and `FactStorage::epoch`. The memory store holds epochs and the set of logs in memory (no disk, epoch from the std random hasher); the file store reproduces the old ACID files byte for byte (same `facts.epoch`, tmp+rename, `/dev/urandom`, `layers/<name>/`), proven by tests that read the old on-disk shapes.
   - `acid_service` has no `std::fs` left; `start_with_store` takes the store, `start` builds one over the metadata dir (the binary's path). Tests use `LogStore::temporary()` (diskless in dev, a self-removing directory under the file store).
   - One contract-test list, `fact_store_contract::fact_store_contract_tests!`, is expanded by both implementations and by the contract crate's own tests (so its lines are covered where they are defined).
   - `create_log` and `seed_log(&LogName, &Path)` exist only with `test-support`, so production code cannot create a log (ADR-038 §1.2 is a compile-time guarantee). `open_owned` makes the owned log mandatory. `replay_from_file` is gone: tests seed a log through `seed_log` (memory: push the lines; file: append to that log's `facts.jsonl`). A memory batch write is parsed whole before anything is stored, as in the file store.
   - `library_service` and `acid_client` test servers no longer make an ACID metadata TempDir. The scratch directory of the services started over a test server is made on first use rather than at server start. Seeded fixtures (`make_service_with_facts`) seed a `LogStore::temporary()`; their TempDir holds only the service's own files.
7. `playback_engine` config as a value.
8. Pure plans in `library_service`.
9. Sysfs parsing from `&str`.
10. `Cursor` I/O.

## Consequences

- Tests that only needed sockets stop creating directories; the remaining TempDirs hold data the service really writes.
- Production code that is ipc-specific (`ensure_ipc_dir`, `create_sockets`, `secure_ipc_socket`, `local_ipc_for`) is covered by the per-crate ipc smoke tests, not by the bulk of the tests. `local_ipc_for` treats a non-existing path as remote, so a test passing inproc sets `sockets_given`.
