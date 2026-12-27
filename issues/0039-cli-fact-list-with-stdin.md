---
status: dropped
why: the stdin half exists (mdma facts -); the rename belongs to #207.
---

# CLI: rename `mdma facts <hash>` to `mdma fact list`, and read stdin

Moved from GitHub #39.
Labels: enhancement

`mdma facts <hash>` is a top-level verb, while the rest of the CLI groups verbs under a noun (`mdma library search`, `mdma source resync`, `mdma fact add`). It also doesn't read stdin, so `mdma library search venus | mdma facts` doesn't work, unlike `mdma view`.

Done when:

- `mdma fact list <hash>` does what `mdma facts <hash>` does today;
- `mdma library search ... | mdma fact list` resolves each line to a hash, as `mdma view` does, and lists the facts of each;
- the old `mdma facts <hash>` is an alias for a while, or fails saying to use `mdma fact list`;
- the tests against `mdma facts` are updated, and a new one covers stdin.

Related: #8 (mdma view end to end test).

Closed without doing: the stdin half exists (mdma facts -); the rename belongs to #207.
