# ADR-043: Client environment is read once into ClientEnv

## Status

Accepted, 2026-12-04. Implemented on feature/client-env. Follow-ups: #180 (nng_transport takes a cache dir) and johlrogge/hicli#47 (completion callbacks get context).

- **Amends:** ADR-022 §1 (`NodeOptions` gains `env`) and §2 (`MDMA_NODE` is read by `ClientEnv`, not by `Node`).
- **Builds on:** ADR-030 (the lazy node, `NodeError::InvalidEnv`) and ADR-021/ADR-022 (the replica under the user's cache directory).

## Context

- The client stack (`mdma_client`, `client_facts_replica`, `mdma-cli`, `mdma-tui`) read the `MDMA_*` variables and the XDG base directories wherever it needed them: node resolution, the node cache, the replica directory, rekordbox state and completion.
- Tests steered that code by changing the process environment (`std::env::set_var`, `remove_var`, an `offline_env` helper, an `env_lock`, `cfg!(test)` guards). The environment belongs to the whole process, so those tests raced each other. A value set by one test leaked into others, and a test that forgot to redirect a directory wrote into the developer's real cache and config.
- In Rust 2024 `set_var` is `unsafe` for exactly this reason.

## Decision

1. **One reader.** `mdma_client::ClientEnv::from_process()` is the only place in the client stack that reads the process environment and the user's base directories. It reads them once and hands them to a pure `ClientEnv::from_values`. It covers:
   - `MDMA_NODE`, `MDMA_LIBRARY_SOCKET`, `MDMA_PLAYBACK_SOCKET` and `MDMA_SOURCES_DIR`. An empty value counts as not set.
   - `Locations { cache, config, state }`: the XDG cache, config and state directories, with `~/.local/state` as the fallback when the platform has no state directory. Each one is `None` when it is not known.
2. **Everything else is handed a value.** Code below `main` takes a `ClientEnv`, or only its `Locations`. The CLI and the TUI each call `from_process` once in `main` and pass the result down.
   - `NodeOptions` carries `env: ClientEnv`. Its `Default` (built with `ClientEnv::nowhere()`) exists only behind `test-support`, so production code has to say where its environment comes from.
   - A bad `MDMA_NODE` is kept as a value (`node: Result<Option<NodeSpec>, String>`). It becomes `NodeError::InvalidEnv` only when a node is resolved, so a client that never needs the node never fails on it (ADR-030 §4).
3. **Leaf crates own their file layouts** as pure functions of a base directory: `node_discovery::cache::path_in`, `fact_replica::nodes_dir_in`, `client_facts::replicas_dir(&Locations)` and `rekordbox_exchange::state_file(&Locations)`. Nothing below `mdma_client` calls `dirs` for these files. The old `default_path` and `default_nodes_dir` are deleted.
4. **How tests set the environment.**
   - In process, they build the value: `ClientEnv::nowhere()` (no directories, no variables), `ClientEnv::under(dir)` (`cache`, `config` and `state` under a temp dir), or `from_values` for anything else.
   - A test of the real binary gives the child its variables with `Command::env` and `env_remove`. The test process itself never changes its own environment.
   - Parser tests remove the env bindings from the parser before parsing, so the process environment plays no part. A separate test pins each option's variable name by introspecting the parser. What the variables do end to end is tested on the binary (`tests/env_globals.rs` in mdma-cli and mdma-tui).
5. **Enforcement.** The workspace `clippy.toml` lists `std::env::set_var` and `std::env::remove_var` under `disallowed-methods`, with a reason that points to `ClientEnv` and to `Command::env`.

## Trade-offs and exceptions

- **Completion callbacks.** hicli completion functions get no context, so each callback (nodes, origins, local sources, fields) calls `ClientEnv::from_process()` once, at its top, and passes the value to an inner function that takes `&ClientEnv`. The inner functions are what the tests call. This goes away when completion callbacks get context (johlrogge/hicli#47).
- **Parser env bindings stay.** `MDMA_FACTS` (and, until ADR-046 S3 removed scp, `MDMA_SSH_KEY`), and the socket options' fallbacks, are bound by the CLI and TUI parsers, so their value reaches the code inside the parsed globals. `ClientEnv` also holds the socket and sources-directory variables for code that has no parsed globals (completion, finding a replica). Parsers that accept an injected env source (johlrogge/hicli#46) would let the CLI's parser tests do without removing bindings.
- **nng_transport's DNS cache directory** (`dirs::cache_dir`) is a known exception, below `mdma_client`. Follow-up #180: the transport takes a cache directory as a parameter; services pass their own and `mdma_client` passes `Locations.cache`.
- Services (library, playback, gateway and the rest) are out of scope. They read their configuration through their own argument parsers.

## Why

- Reading the environment once makes a client's behaviour a function of a value it was given, which can be inspected and logged. Behaviour no longer depends on whatever the process environment holds at that moment.
- Tests become deterministic and can run in parallel. No test can see another's variables or touch the developer's real cache and config.
- Each leaf crate keeping its own layout as a pure function of a base directory leaves one owner per file location and one reader of the base directories.

## Alternatives considered

- **Keep `set_var` in tests behind a global lock.** Rejected. It serialises tests, needs `unsafe` in Rust 2024, and a lock does not stop a forgotten variable from leaking or a test from writing into the real cache.
- **Pass individual paths and values instead of one `ClientEnv`.** Rejected. Signatures grow with every new variable, and the "read once" rule has no single place to live.
- **Read the environment lazily on first use and cache it in a global (`OnceLock`).** Rejected. Tests could still not give two values in one process, and the global hides the dependency.
- **Move nng_transport's cache directory in this change.** Deferred to #180. It sits below `mdma_client` and is shared with the services, so it needs its own change.

## Consequences

- A new client variable or directory is added in one place: a field on `ClientEnv` or `Locations`, read in `from_process`.
- `EnvVars`, `offline_env`, the `cfg!(test)` guards in the CLI and TUI, and the dependency on `dirs` in the leaf crates are gone. `env_lock` is renamed `spawn_lock`, because it only serialises process spawns and replica file locks now (#107).
- `NodeOptions::default()` is not available outside tests. Every client builds its options from `from_process`.
- Until #180, one `dirs::cache_dir` call remains in the stack (nng_transport). Until hicli#47, the completion callbacks are additional calls to `from_process`.

## Related

- ADR-021 (client fact replica), ADR-022 (shared client; §1 and §2 amended), ADR-030 (local reads and the lazy node).
- #180 (nng_transport DNS cache directory), #107 (inherited flocks in spawned children).
- johlrogge/hicli#46 (parsers take an injected env source) and johlrogge/hicli#47 (completion callbacks take context).
