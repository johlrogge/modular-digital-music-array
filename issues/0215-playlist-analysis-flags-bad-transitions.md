---
status: dropped
why: not planned or not urgent by its own text; the decided text stays in this file.
---

# Opt-in playlist analysis: flag transitions that don't mix well

Moved from GitHub #215.
Labels: enhancement

Joakim (2026-12-10): use the relative-filter rules (ADR-062) to flag the parts of a playlist that don't mix well under the user's preferences, as an opt-in.

For each adjacent pair, check BPM within the chosen tolerance and key within the chosen reach (the console's "mixes well"), and flag failures, e.g. "7 → 8: 6.2 BPM apart (±5), 3A → 10B doesn't mix at ±1". Missing BPM or key shows as "unknown", not a failure.

Shape: a pure function in `library_search` over the playlist's tracks reusing `KeyReach` and `BpmTolerance`; a console API call per playlist; an opt-in toggle in the playlist pane marking row boundaries (maybe reusing the insertion-cursor styling); preferences are the user's relative-filter settings. Later: energy flow and set roles (ROADMAP Priority 20 M8). Needs a short ADR or an ADR-062 amendment.

Done when the toggle shows the flagged transitions in the console.

Closed without doing: not planned or not urgent by its own text; the decided text stays in this file.
