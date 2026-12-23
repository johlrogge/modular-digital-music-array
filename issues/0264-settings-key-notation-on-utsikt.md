---
status: done
---

# Settings > Key notation on utsikt

Part of #262 (the console's web UI on utsikt), the small Settings pages Joakim chose (Ludwig question 604). `viewKeyNotation` in `settings.js` becomes `keyNotation.ts`: one segmented control (Musical, Camelot, Open Key) that stores the choice (`getKeyNotation`/`setKeyNotation`) and shows which is pressed.

On the model of `speakers.ts` and `updates.ts` (state, pure `update`, pure `view`, an effect runner with `report`), with view helpers in `listViews.ts`. Same markup, classes, texts and routes as today. Tests first, in memory (`tests-js/`, on `tests-js/ui/dom.ts` and `fakeNode.ts`). Never edit a copied utsikt file; ask utsikt for what is missing. Raise the JS budget only to the measured size, in the commit that needs it.

The segmented control (`segmented` in `lists.js`, a `div.seg role=group` of buttons with `aria-pressed`) gets a view version in `listViews.ts`, for Theme (#265) too. Storing the choice is an effect. The DOM `segmented` stays while other callers use it.

## Done when

- Tests: the current choice is pressed; a press stores it and moves the pressed state; focus stays on the pressed button.
- `just check`, `just test`, `just lint` pass; the page works on stage2 (devops), and a key shown elsewhere follows the choice.

## Checked

On stage2 by devops, 2026-12-23: console 0.67.1 from feature/theme-utsikt (asset tag 8b8313ef), headless chromium over DevTools, no console errors. Camelot pressed with real mouse events: it is pressed, focus stays, the library list shows Camelot keys; set back to Musical. Not checked: the Up next panel's Key column, since the queue was empty (covered by `queueCount.test.js` and `notation.test.js`).
