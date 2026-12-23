---
status: done
---

# Settings > Rekordbox on utsikt

Part of #262 (the console's web UI on utsikt); Joakim chose these four, in this order (Ludwig question 616). `rekordbox.js` (53 lines) becomes `rekordbox.ts`: static guidance and commands from `rekordboxLogic.js`, each with a copy button. It is the last user of the DOM `copyButton` in `clipboard.js`: use the view `copyButton` from `listViews.ts` and remove the DOM one, so the button markup is written once.

On the model of `keyNotation.ts`, `updates.ts` and `about.ts` (state, pure `update`, pure `view`, an effect runner, `reportFault`), with view helpers in `listViews.ts`. Same markup, classes, texts and routes as today. Tests first, in memory (`tests-js/`, on `tests-js/ui/dom.ts` and `fakeNode.ts`). Never edit a copied utsikt file; ask utsikt for what is missing. Raise the JS budget only to the measured size, in the commit that needs it. Checked on stage2 by devops before it is done.

## Done when

- Tests: every command and its copy; a failed copy says so.
- `just check`, `just test`, `just lint` pass; on stage2 the page renders and a copy toasts.

## Checked

On stage2 by devops, 2026-12-23: console 0.67.1 from develop 891fca5e (asset tag be67ad25), headless chromium over DevTools with real mouse events, no console errors. Steps, headings and the seven commands render; a Copy toasts "Copied".
