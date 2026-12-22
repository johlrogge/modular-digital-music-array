---
status: done
---

# mdma search --duration filter seems to be ignored

Moved from GitHub #61.
Labels: bug

Seen in gapless hardware testing on 2026-10-24: `mdma search --no-stdin --duration '<2m30s'` returned tracks of 5 to 18 minutes. Done when the duration filter filters, with a test.

Seen at the same time: `mdma search` has no `--limit`, and `mdma playback now` exits 1 when nothing plays; printing "Nothing playing" with exit 0 may suit scripts better.

Done: d6930ff2 (fix(cli): make search --key and --duration filter and reject bad values) / projects/mdma-cli/src/search.rs
