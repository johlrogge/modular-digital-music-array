---
status: dropped
why: not planned or not urgent by its own text; the decided text stays in this file.
---

# Offline edits: map client time to node time when an outbox is pushed

Moved from GitHub #219.
Labels: enhancement

ACID stamps every fact from the node's clock (ADR-001; monotonic per log since #218). Offline edits (ADR-016) must keep their own order and rough time when the outbox is pushed. Joakim (2026-12-11): the node is the clock master and reconciles, probably through an offset and the client tracking wall-clock changes mid-batch.

Sketch: per edit the client records wall time, a monotonic reading and a boot or session id; a wall-versus-monotonic mismatch splits the outbox into segments; on connect an NTP-style handshake measures the offset and uncertainty; segments are translated, older ones anchored by wall time and flagged uncertain. ACID still owns `at`; the mapped time is carried as an `edited_at`.

Decided (Joakim, 2026-12-11): every sync goes through the node, and conflicts are resolved by the user, not by any automatic rule.

- Mapped time keeps one client's edits in order and shows when each conflicting edit was made; it is not a tiebreaker.
- A conflict is an outbox edit to a value (same entity and claim family) that changed on the node since the client's last sync: ADR-027-style compare-and-swap with the base recorded per edit.
- A conflict is held pending, showing both sides with time and origin, and the user picks or merges; non-conflicting edits apply directly.
- ADR-063 precedence still decides between claimants; between two User edits the user decides.

Belongs in an ADR-016 amendment when offline edits are scheduled. Related: ADR-001 amendment 2026-12-11 (b), ADR-063.

Closed without doing: not planned or not urgent by its own text; the decided text stays in this file.
