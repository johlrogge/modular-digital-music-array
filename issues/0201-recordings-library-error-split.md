---
status: dropped
why: untouched; comes back with recordings feedback.
---

# Recordings Library error: split "refused" from "unreachable"

Moved from GitHub #201.

From the ADR-049 refusal-contract review (2026-12-07). `RecordingsError::Library` covers both "the library refused" and "the library could not be reached". It maps to `RefusalKind::Unavailable`, HTTP 503 with `Retry-After: 5`, which invites automatic retries: right for unreachable, wrong for refused.

Done when recordings_protocol has e.g. `LibraryUnreachable` and `LibraryRefused { reason }`, unreachable maps to unavailable and refused to the refusal's own kind (or failed), and the classifier and table test in source_protocol are updated.

Closed without doing: untouched; comes back with recordings feedback.
