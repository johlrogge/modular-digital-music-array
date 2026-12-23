---
status: done
---

# Settings > Advanced on utsikt

Part of #262 (the console's web UI on utsikt); Joakim chose these four, in this order (Ludwig question 616). `viewAdvanced` in `settings.js` becomes `advanced.ts`: one note and a link to `/admin`, the page with service mode and reboot. After it, `settings.js` holds only the index and the route.

On the model of `keyNotation.ts`, `updates.ts` and `about.ts` (state, pure `update`, pure `view`, an effect runner, `reportFault`), with view helpers in `listViews.ts`. Same markup, classes, texts and routes as today. Tests first, in memory (`tests-js/`, on `tests-js/ui/dom.ts` and `fakeNode.ts`). Never edit a copied utsikt file; ask utsikt for what is missing. Raise the JS budget only to the measured size, in the commit that needs it. Checked on stage2 by devops before it is done.

## Done when

- Tests: the note and the link.
- `just check`, `just test`, `just lint` pass; on stage2 the page renders and the link opens `/admin` (nothing on it is pressed).

## Checked

On stage2 by devops, 2026-12-23: console 0.67.1 from develop 891fca5e (asset tag be67ad25), headless chromium over DevTools with real mouse events, no console errors. The note and "Open the admin page" with its icon render; the link is `/admin`, which loads (nothing pressed on it).
