---
status: open
---

# Consistent empty-cell handling in the view subset path

Moved from GitHub #13.

In the runtime subset render path, an empty `Duration` renders as an empty cell, while `Hash`, `Artist` and `Title` always emit padded cells. Done when one rule applies to every column (`make_cell` in `components/track_formatter/src/lib.rs`).
