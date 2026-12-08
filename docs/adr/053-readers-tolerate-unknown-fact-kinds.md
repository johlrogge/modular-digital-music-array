# ADR-053: Readers tolerate fact kinds they don't know

## Status

Accepted, 2026-12-07 (Joakim). Amends ADR-004 (lockstep on `MusicValue` changes), ADR-035 (service facts), ADR-050 §6 and ADR-052 §2 / Release B.

## Context

- Joakim (2026-12-07): instead of a generic `MusicValue::Service` bag, services write their own fact kinds, and every reader/aggregator skips kinds it doesn't understand, as stainless-facts allows.
- MDMA pins stainless-facts 0.2.0 (2aa820a), which has only `UnknownAttribute` and no-op hooks. The mechanism (`Attr<V>`, `OpenFact`, `aggregate_open_facts_into`, `apply_unknown`) arrived in 0.3.0; HEAD is 0.5.x.
- Today:
  - **Fact-log folds** (node, replica, CLI, TUI) already skip an unknown line, counted as unparseable.
  - **Typed IPC fails the whole message:** the gateway's request and response decode, `LibraryRequest::IngestFile.facts`, `WriteFact.fact`, `RetractFact.fact`, `LeftoverFact.value`.
  - **Lifecycle skips silently:** `dedup::live_facts` ignores unknown facts, so a merge or hard replace neither retracts nor carries them. A newer reader can then see the loser as live again.
  - `MusicValue` has no `#[serde(other)]`, and couldn't use one: `other` only fits a unit variant and drops the payload.

## Decision

1. **Bump stainless-facts to 0.5.x** (the `io` feature opt-in, iterators yielding `Result`, batch writes returning a position, no entry for retract-only entities).
2. **`Attr<MusicValue>` at every boundary that decodes facts from outside its own build:** fact-log lines, replicas, and IPC fields carrying a fact value (`OpenMusicValue = Attr<MusicValue>`, `OpenMusicFact = OpenFact<ContentHash, MusicValue, FactSource>`). `MusicValue` itself stays closed: no in-process writer can construct an unknown value. Known values serialize to exactly the same bytes, so the wire doesn't change.
3. **The tag decides what an unknown fact is:**
   - **A dotted tag** (`<namespace>.<name>`, the `ServiceKey` grammar of ADR-035 §2.1) is a **service-owned kind**. No `MusicValue` tag contains a dot, so the rule can't collide.
   - **An undotted unknown tag** is **library vocabulary from a newer build** (this also covers a known tag whose payload doesn't decode).
   - **A dotted tag that is not a valid `ServiceKey`**, and a `Service` wrapper whose key is not one, are **malformed writer output**: they count as unparseable (corrupt), never as a newer kind, since no library tag contains a dot and an upgrade can't fix them.
4. **Aggregators** (projections, folds, lineage, `entity_facts`) ignore unknown facts. Three counters: unparseable lines (corrupt), newer kinds (which keep the "upgrade mdma" note), and service kinds (silent, normal). `entity_facts` lists unknown facts as `(t, compact JSON v)`, so `mdma library fact` shows them.
5. **Preservers** (ACID, the fact stores, the replica, the gateway) keep and forward unknown facts as equivalent JSON.
6. **The library's write path** stores service kinds (ServiceKey-validated, at most 64 KiB) and refuses newer library kinds with a typed `UnknownFactKind` error (mapped to a 4xx in the console, never a 200).
7. **Lifecycle:** merge, replace and purge retract unknown live facts with their own source; a merge carries service kinds with `Union` (lifecycle, not meaning, as in ADR-035). A merge or replace whose loser holds a live newer library kind is refused with `FactKindTooNew`.
8. **Ordering instead of lockstep.** Release N ships the tolerant readers and adds no kinds. Once every node and every client CLI/TUI (Joakim's laptop, the beta tester's) is on N or later, new `MusicValue` variants (ADR-050 `OriginalPath`, ADR-052 `FileTag`) and service kinds ship freely. Removing a variant or changing a variant's meaning still needs a migration and a coordinated release.
9. **Playback writes ACID directly** (`mdma-playback`): its kinds must never be newer than the node's library (an xbps `depends` on `mdma-library>=`, or route the write through the library).

## Consequences

- ADR-004's "all services embedding `library_ipc_protocol` must be redeployed together: the `MusicValue` enum changed" no longer applies to *added* variants once every reader is at or past release N.
- ADR-050 §6 and ADR-052's "Release B lockstep" become an ordering constraint.
- ADR-052 §2's `MusicValue::Service` proposal is rejected (Joakim, 2026-12-07): services write dotted kinds.
- ADR-035 has two shapes until settled: the `ServiceValue` wrapper (`{"t":"Service",…}`) in layer logs, dotted tags in the owned log. Readers decode both until the layers migrate.
- Retracting a service fact matches by JSON equality, so writers emit canonical JSON (`1` ≠ `1.0`).
- New `LibraryRequest`/`LibraryResponse` *variants* are out of scope; clients keep detecting them with `is_unsupported_request`.

## Slices

- **S0:** the stainless-facts bump, no behaviour change (ADR-004's three-path equivalence test, the `fold_cost` baseline).
- **S1:** the open parse in folds, the counters (`ServiceStatus.newer_kinds`, serde default), the replica note, `entity_facts` showing unknown facts.
- **S2:** lifecycle (keep, retract and carry unknown facts; `FactKindTooNew`).
- **S3:** IPC fields as `OpenMusicValue`, the write rules and typed refusals, the console status mapping; the gateway round-trips an unknown fact unchanged.
- **Release N** = S0–S3 on every node and client.
