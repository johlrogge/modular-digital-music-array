---
status: done
---

# The confirm dialog on utsikt's overlay stack

Part of #262 (the console's web UI on utsikt), slice S3a of ADR-068 §7. Designed by the architect (2026-12-23).

One small utsikt App, the overlay layer, in a new `static/js/overlays.ts`, mounted on a `<div id="overlays">` at the end of `templates/app.html`'s body, outside `#app, #player, #fsheet` (the editor makes those inert). It replaces the static `#confirm`. `core.js`'s `confirmDlg(title, text, ok, fn, opts)` keeps its signature and dispatches into the App, so every caller (pages, `destructive.js`, `host.js`'s plugin API, utsikt pages' `world.confirm`) is untouched.

- The drawn dialog keeps `id="confirm"` and `role="alertdialog"`, so `typing()`, the CSS and `editor.js`'s `overlayOnTop` keep working. The beat grid editor is not touched.
- State: `{ confirms: Confirm[], next: number }`, a stack; every close carries the overlay's id, so a stale close does nothing. Callers' callbacks are returned as effects, never called by `update`. A second confirm opens on top of the first and both stay open, each answered on its own (Joakim, Ludwig question 748: "Stack them"; today the second answers the first "no").
- Esc stays the shim's: one capture-phase keydown listener, from a pure `escape(state)`, which closes only the top confirm and stops propagation so nothing behind sees it. Tab trapping is utsikt's, in the top one.
- Focus back to the opener on close is the shim's own effect (`restoreTarget`/`closeFocus` move from `core.js`), since utsikt only returns focus inside its root.
- `inert` on the page behind is left out until S2: the backdrop blocks the mouse and the Tab trap covers the keyboard.

What changes for the user: Tab stays inside the dialog, focus returns to the button that opened it, and a confirm opened over another stacks on it instead of cancelling it. Focus still starts on Cancel; Esc and the backdrop behave as today.

## Done when

- Tests in `tests-js/overlays.test.ts`: Cancel focused on open; OK calls `fn` once and never `onCancel`; Esc calls `onCancel` once; a confirm over a confirm stacks: Esc and the top one's buttons answer only it, then the one under it has the focus; Tab wraps; focus back to the opener; `escape(state)`. `host.test.js` keeps its promise test.
- `just check`, `just test`, `just lint` pass; the JS budget raised to the measured size (about +1 KiB).
- On stage2 (devops): Queue > Clear (more than 5 songs) with Cancel, Esc and OK; Updates' Update all Cancel; Bin delete-forever Cancel; Add music remove of a test file; Tab cycles; Esc returns focus to the button; `#overlays > #confirm` exists and no static `#confirm` is left.

The Esc tests through the DOM need `stopPropagation` in utsikt's `tests/dom.ts`: utsikt#22. Joakim said go before it (question 748): build now with `escape(state)` tested pure; the issue is done once the DOM test is added on that release. Both are in: utsikt v0.11.0 has utsikt#22, and `overlays.test.ts` presses Esc through the DOM.

## Checked

On stage2 by devops, 2026-12-23: console 0.67.1 from feature/confirm-overlay (asset tag e28d1779), headless chromium, real events, no console errors.

- No static `#confirm` is left.
- Bin, Purge and Empty bin: Cancel is focused on open; Cancel and Esc close the confirm and return the focus to the button; Tab and Shift+Tab stay inside.
- Add music, remove: Esc keeps the file, OK removes it.
- The beat grid editor opens from the track menu and by E, its keys work, and Esc returns to the row.

Queue > Clear, checked afterwards on the same deploy with six tracks queued (nothing played): the dialog "Clear Up next? This removes 6 songs from Up next." opens with Cancel focused; Cancel and Esc keep the 6 and return focus to Clear; its Clear button empties the queue and focus lands on Clear; playback stayed paused on the same track.

Not checked on stage2: Update all (no update was offered), and a stacked confirm (it can't be triggered through the UI; the tests cover it).
