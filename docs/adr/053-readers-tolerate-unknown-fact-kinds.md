# ADR-053: Readers tolerate fact kinds they don't know

## Status

Accepted, 2026-12-07 (Joakim). Amends ADR-004 (lockstep on `MusicValue` changes), ADR-035 (service facts), ADR-050 §6 and ADR-052 §2 / Release B.

Amended by ADR-063 (2026-12-11): S2 retract matching by JSON value only after compaction.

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
- **S2 (done):** lifecycle (keep, retract and carry unknown facts; `FactKindTooNew`). Settled:
  - One replay: `dedup::live_open_facts` yields `LiveFact<OpenMusicValue>` (known and unknown, through one `remove_cancelled`); `live_facts` is the known filter over it. Malformed output and non-fact lines are ignored. A retract cancels by JSON value equality (key order is no difference, `1` is not `1.0`) and source identity. `library_projection::distinct_retractions` is generic in the value, so open values retract by the same rule.
  - The retire is ONE batch: `retract_all_entity_facts_locked` sends the known and the unknown retractions together through `AcidClient::retract_open_facts` (`OpenMusicValue` serializes untagged, so a known value has the bytes it always had). A failure leaves the loser whole and the merge repeatable. ACID stores the `{t, v}` JSON opaquely; readers match a retract to its assertion.
  - One carry plan: `plan_carry` works on open facts with `open_carry_rule` (known: `carry_rule`; service kind: `Union`, compared by JSON value, with its own source; newer library kind and malformed: `Skip`). `write_merge_facts` writes the carry and every `Replaces` in one `write_open_facts` batch. `plan_group_carry` returns open facts.
  - A loser holding a live newer library kind is refused with `ProtocolError::FactKindTooNew { hash, kind }` (`hash` is the loser), checked before anything is written: in `merge_into` under the retire gate (authoritative, from the in-gate read, so scan apply and self-heal log it and leave the group), and early in `DedupMerge`, `TrackReplace` (before the new file is ingested) and each unfinished merge (`finish_unfinished_merges` reports it and goes on with the others). The console maps it to 409 (the node's state conflicts with the request), the CLI shows its text ("upgrade mdma on the node").
  - serde_json's `float_roundtrip` was off in the workspace: a long float in an unknown fact's value might not survive a decode and re-emit bit-exactly, and the retract would then miss its assertion. Service writers were advised to avoid long floats (use integers or strings) in values they retract. **Update 2026-12-11:** stainless-facts 0.7 enables `float_roundtrip` workspace-wide (feature unification), so the caveat no longer holds; `a_service_value_with_long_floats_is_retracted_by_its_assertion` verifies that a retract of a value with long floats (0.1+0.2, 1e-7, 123456.789012345, a non-shortest spelling) cancels its assertion through the real store and replay.
- **S3 (done):** IPC fields as `OpenMusicValue`, the write rules and typed refusals, the console status mapping; the gateway round-trips an unknown fact unchanged. Settled:
  - `IngestFile.facts`, `WriteFact.fact`, `RetractFact.fact` and `LeftoverFact.value` are `OpenMusicValue`. A known value has the bytes it always had (pinned by literal wire tests). `From<MusicValue> for OpenMusicValue` serves the writers inside MDMA; the client methods (`write_fact_as`, `retract_fact_as`, `ingest_file_as`) still take `MusicValue` and convert, so no CLI, importer or console call site changed.
  - The fields decode through `serde_json::Value` (`deserialize_with`): `Attr` reads raw JSON text, which the buffered input of an internally or adjacently tagged enum (`LibraryRequest`, `LibraryResponse`) cannot give. Serializing needs nothing.
  - One write rule, `library_ipc_protocol::admit_open_fact`, shared by the library and its stub, applied before a hash is resolved or anything is written: a known value is admitted; a service kind (dotted `ServiceKey`, or the `Service` wrapper) is admitted at up to 64 KiB of JSON (`OpaqueValue`); an undotted unknown is refused with `ProtocolError::UnknownFactKind { kind }`; malformed output and an oversize value are refused as `ProtocolError::InvalidFact { reason }` (the reason names a malformed key or the size over the limit; `InvalidRequest` keeps its old meaning, an unparseable request). A retract is checked by the same rule and cancels by the one replay (`live_open_facts`, `retract_matches`), known or not. A service kind goes to the log of the named layer as the JSON sent; the owned index holds known values only, so it is not projected.
  - `IngestFile.facts` takes service kinds under the same rule (checked before anything is ingested, so a refusal leaves the file in the inbox and writes nothing). A service kind is written in the SAME ACID batch as the track's other facts, with the writer's source, so a crash leaves the track with all of its facts or none. The open facts travel through the one ingest path: the job context (the sidecar of a queued conversion decodes known values as before), `client_provenance`, `store_extracted` (one `write_open_facts` batch, for a FLAC, a converted AIFF or WAV on its FLAC entity, and an AIFF the encoder refused) and `ingest_duplicate`. A duplicate follows the union rule for a service kind: it is added when no equal JSON value from the same source is live on the entity (known attributes keep the fill-only-missing rule). The stub library still refuses service kinds with `InvalidFact`.
  - The console maps `UnknownFactKind` to 409, like `FactKindTooNew` (both are the node being older than the data: upgrade the node), and `InvalidFact` to 422 (input the library refused, as for an unknown hash). Never a 200, and not a 502.
  - A known tag whose payload this build cannot read is `InvalidFact` ("cannot read this 'Bpm' value (from a newer mdma?)"), not `UnknownFactKind`: the kind is known.
  - The write rule runs before the hash is resolved: a bad kind is `UnknownFactKind`/`InvalidFact` whether the hash is unknown, ambiguous or fine, in the library and its stub.
  - The `Service` wrapper (`{"t":"Service",…}`) is the shape of the layer logs; the owned log holds dotted tags only, so the wrapper in `WriteFact`/`RetractFact`/`IngestFile` on the owned layer is `ServiceFactsToOwnedLayer`.
  - The IPC fields decode a known value by reference as a plain `MusicValue` (one parse; `Attr` re-reads its input as JSON text) and only an undecodable one through `Attr`. No `MusicValue` variant carries a float today. **Update 2026-12-11:** the by-reference decode was first chosen to avoid a long-float shift with `float_roundtrip` off; stainless-facts 0.7 enables `float_roundtrip` workspace-wide, so floats are no longer a reason. It stays for its other reasons (one parse, and only an undecodable value takes the `Attr` path).
  - One write path: `write_fact`, `retract_fact`, the ingest and the merge all go through `append_open_in`/`write_open_and_project_with` (a known value serializes identically), and `acid_client` has one generic `write_values`/`retract_values` (`write_music_facts` and `retract_music_facts` stay as thin wrappers for their many call sites). `music_facts::display_open` is the one rendering of a fact for `entity_facts` and the CLI dedup leftovers; `FactTag::of_unknown` returns `UnknownKind` (no `Library` arm).
  - The stub keeps raw lines in its layer log and stores, reads and retracts a service kind there like the real service; in its owned log (typed index only) a service kind is refused with `Internal`, so BDD tests can model service facts in a layer.
  - The gateway still decodes the typed request and response; a test sends a dotted service fact in `WriteFact`, `RetractFact` and `IngestFile` through it to a fake library and checks the library receives equal JSON (key order may differ). The "stronger fix" (relay `Library { request: Value }` as `Source` does) is not done: it would stop the gateway validating the request. Nothing needs it while the rule above holds.
  - `mdma library dedup` decodes a `LeftoverFact` of an unknown kind and prints its tag and JSON. The library itself still lists known leftovers only (it reads them from the projection).
  - Release note: a CLI or console older than S2/S3 cannot decode the `ProtocolError` variants `FactKindTooNew`, `UnknownFactKind` and `InvalidFact`; the reply fails to parse instead of showing the text. Upgrade clients with the nodes.
- **Release N** = S0–S3 on every node and client. Ready: with S3 the tolerant readers, lifecycle and write rules are all in.
