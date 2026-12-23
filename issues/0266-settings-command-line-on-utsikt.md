---
status: done
---

# Settings > Command line on utsikt

Part of #262 (the console's web UI on utsikt), the small Settings pages Joakim chose (Ludwig question 604). `viewCli` in `cli.js` becomes `cli.ts`: install commands per scope for the browser's platform, after-install hints and manual download links. `cliLogic.js` (`SCOPES`, `pageModel`, `platform`, `scopeNote`) is already pure; reuse it.

On the model of `speakers.ts` and `updates.ts` (state, pure `update`, pure `view`, an effect runner with `report`), with view helpers in `listViews.ts`. Same markup, classes, texts and routes as today. Tests first, in memory (`tests-js/`, on `tests-js/ui/dom.ts` and `fakeNode.ts`). Never edit a copied utsikt file; ask utsikt for what is missing. Raise the JS budget only to the measured size, in the commit that needs it.

- The `pre`'s inline style becomes a CSS class.
- `copyButton` (`clipboard.js`) builds DOM: the page needs a view version, with the copy and its toast as effects. The DOM one stays while other callers use it.
- The platform comes from `navigator` once, as the page's input, so tests can give it.

## Done when

- Tests: macOS, Linux and an unsupported platform; pinned and unpinned builds; a copy press copies and toasts, and a failed copy says so.
- `just check`, `just test`, `just lint` pass; the page renders on stage2 (devops).

## Checked

On stage2 by devops, 2026-12-23: console 0.67.1 from feature/theme-utsikt (asset tag 8b8313ef), headless chromium over DevTools, no console errors. Linux x86_64 commands pinned to v0.67.1 with `--node mdma-stage2`, copy shows "Command copied", manual download links point at the v0.67.1 release.
