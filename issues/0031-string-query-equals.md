---
status: dropped
why: it is the means to fix #51; tracked there.
---

# StringQuery::Equals for programmatic identity probes

Moved from GitHub #31.
Labels: enhancement

`StringQuery` has only `Contains`, `Initialism` and `Regex`, all meant for user search. The bandcamp re-download dedup needed exact matching, so it searches with `Contains` and then checks `normalize(track.x) == normalize(item.x)` itself in `should_skip_by_work_identity`. Every new identity probe would repeat that.

Done when `StringQuery::Equals(String)` exists, `library_search::eval::matches_string` normalises both sides and compares them exactly, the bandcamp post-filter is gone, and existing variants behave as before. A short ADR may record it ("exact equals for programmatic identity probes, not for search UX"). Likely further users: #26 (remove a single track), #51 (rekordbox substring match).

Closed without doing: it is the means to fix #51; tracked there.
