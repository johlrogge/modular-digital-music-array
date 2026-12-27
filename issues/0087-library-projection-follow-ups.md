---
status: done
---

# Library projection follow-ups: refcount index, live cover cache, redundant retracts

Moved from GitHub #87.
Labels: enhancement

Leftovers from the reviews of the read-your-writes projection (ADR-011):

1. `still_asserted` costs O(total facts) per retract line, calling `to_string()` on every provenance entry; a replace (about 30 retracts) or an album resync (about 60) on a 10k library means millions of allocations, now on the request path. Keep a refcount map `HashMap<(FactType, String), usize>` behind `fact_index` and a persistent hash-to-position index. Longer term, one `Projection` with a single `apply(&Fact)` shared by bootstrap and `catch_up`, as an amendment to ADR-011.
2. `album_cover_cache` is built only at startup, so new tracks get the album-cover fallback only after a restart.
3. `retract_all_entity_facts` and `retract_source_facts` retract every historical assert, including ones already retracted; correct, but each resync appends redundant lines. Retract only the live multiset.
4. `catch_up_after_write` swallows read errors, so dedup can miss (doubled facts) and back-to-back replaces can lose ancestors. Propagate the error from ingest and `assert_replaces_facts`.

Done when each point is fixed or split into its own issue.

Done or moot: still_asserted is gone, the cover cache is rebuilt on catch-up, and the catch-up warning is documented as deliberate.
