---
status: open
roadmap: listening
---

# A quarter of generated sleeves show flat instead of their pattern

Found by the reviewer of #273 (the Bin on utsikt), 2026-12-23; older than that branch. In `projects/mdma-console/static/js/art.js`, one name in four gets `artBg` pattern case 2, `linear-gradient(...) 0 0/14px 14px`. A position and size like that are valid in the `background` shorthand but not in `background-image`, so the browser drops the whole value and those sleeves show flat `--surface-2`. It was so with the inline `backgroundImage` on develop, and still is through `var(--art-bg)`. `#p-tint` (the player's tint) has the same problem.

## Done when

- Every pattern case gives a valid `background-image` (sizes in `background-size`, or a pattern drawn without them).
- A test checks each case's value parses as a `background-image` list (or, if that can't be tested in memory, the stage2 check shows all four cases with a pattern).
- On stage2 (devops), sleeves of all four cases show their pattern, in light and dark theme.
