---
status: done
needs: [utsikt#15]
---

# Settings > About on utsikt

Part of #262 (the console's web UI on utsikt), the small Settings pages Joakim chose (Ludwig question 604). `about.js` (34 lines) becomes `about.ts`: node, console version, the Bandcamp line from `/bandcamp/status` (or its error), and one line per broken extension (`brokenExtensionLines`, ADR-049 §1).

On the model of `speakers.ts` and `updates.ts` (state, pure `update`, pure `view`, an effect runner with `report`), with view helpers in `listViews.ts`. Same markup, classes, texts and routes as today. Tests first, in memory (`tests-js/`, on `tests-js/ui/dom.ts` and `fakeNode.ts`). Never edit a copied utsikt file; ask utsikt for what is missing. Raise the JS budget only to the measured size, in the commit that needs it.

utsikt v0.7.1 has no `dl`, `dt` or `dd`, which the page's `dl.kv` uses: utsikt#15 adds them. `aria-live` is dropped where `role="status"` already implies it.

## Done when

- Tests: loading, the Bandcamp line, a failed Bandcamp status, broken extensions, leaving before an answer.
- `just check`, `just test`, `just lint` pass; the page renders on stage2 (devops).

## Checked

On stage2 by devops, 2026-12-23: console 0.67.1 from feature/theme-utsikt (asset tag 8b8313ef), headless chromium over DevTools, no console errors. Node, console version and the Bandcamp line ("Signed in · 0 active · …") render; no broken extensions.
