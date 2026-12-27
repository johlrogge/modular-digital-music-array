---
status: open
needs: [260, 261, utsikt#12]
roadmap: console-utsikt
---

# The console's web UI on utsikt

The whole migration of `projects/mdma-console/static/js/` onto utsikt, our view layer (`../utsikt`), in the slices of ADR-068 §7. Task from Ludwig's coordinator (message 569): Joakim wants this repo busy on it now. Each slice is an issue of its own, built, reviewed and merged into develop, and usable on stage2.

- **S1:** utsikt v0.6.0 (#260), then Settings > Updates (#261). Then the other Settings pages, one issue each.
- **S3:** menus and dialogs onto utsikt's overlay stack, behind a shim for today's callers. Waits for utsikt#12 (an overlay stack for menus and dialogs), which waits for Joakim on utsikt's VISION.
- **S2:** the beat grid editor as an App. It stays a mode (D6). After its first usable release, and after S3 if focus loss hurts (D7).
- **S4:** plugin pages (#243), a keymap registry with user rebinding stored on the node (D9), host v2 `host.ui` (D8).
- **S5:** the remaining files, as they are touched.

Done when no page builds its DOM with `core.js` `h()`, and `core.js` has no view code left.
