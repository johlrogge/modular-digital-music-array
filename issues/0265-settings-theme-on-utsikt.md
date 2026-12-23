---
status: done
needs: [264]
---

# Settings > Theme on utsikt

Part of #262 (the console's web UI on utsikt), the small Settings pages Joakim chose (Ludwig question 604). `viewTheme` in `settings.js` becomes `theme.ts`, on the segmented view from #264: Dark or light, stored with `themePref`, applied with `setTheme` (an effect).

On the model of `speakers.ts` and `updates.ts` (state, pure `update`, pure `view`, an effect runner with `report`), with view helpers in `listViews.ts`. Same markup, classes, texts and routes as today. Tests first, in memory (`tests-js/`, on `tests-js/ui/dom.ts` and `fakeNode.ts`). Never edit a copied utsikt file; ask utsikt for what is missing. Raise the JS budget only to the measured size, in the commit that needs it.

## Done when

- Tests: the current theme is pressed; a press applies and stores it.
- `just check`, `just test`, `just lint` pass; on stage2 (devops) the theme changes and survives a reload.

## Checked

On stage2 by devops, 2026-12-23: console 0.67.1 from feature/theme-utsikt (asset tag 8b8313ef), headless chromium over DevTools, no console errors. Light sets `data-theme=light`, focus stays on the button, and it survives a reload; Dark removes it again.
