---
status: done
needs: [267, utsikt#16, utsikt#17, utsikt#18]
---

# Settings > Bandcamp on utsikt

Part of #262 (the console's web UI on utsikt); Joakim chose these four, in this order (Ludwig question 616). `bandcamp.js` (122 lines) becomes `bandcamp.ts`: the status line polled from `/bandcamp/status`, pause and resume, sync, and the account form. Today the page is drawn once and the poll paints the status onto it, so the form keeps what was typed whatever the status says, Bandcamp being down included. On utsikt the typed text lives in the state, and a poll redraw must keep the text, the cursor and the focus in a field (utsikt `UPDATING.md`, "Check"). One action at a time, as on Updates.

On the model of `keyNotation.ts`, `updates.ts` and `about.ts` (state, pure `update`, pure `view`, an effect runner, `reportFault`), with view helpers in `listViews.ts`. Same markup, classes, texts and routes as today. Tests first, in memory (`tests-js/`, on `tests-js/ui/dom.ts` and `fakeNode.ts`). Never edit a copied utsikt file; ask utsikt for what is missing. Raise the JS budget only to the measured size, in the commit that needs it. Checked on stage2 by devops before it is done.

## Done when

- Tests: status states (signed in, cookies expired, not running, offline); pause, resume, sync, held while one runs; the form keeps its text, cursor and focus across a poll redraw; saving the form, and a refused save; leaving stops the poll.
- `just check`, `just test`, `just lint` pass; on stage2 (devops) the status shows, and the text-field check of utsikt `UPDATING.md` passes in headless chromium. No sync or account change on stage2 without Joakim's OK.

## Waits for utsikt

Found when building (2026-12-23): utsikt v0.8.0 has no `form` with `submit` (utsikt#16), no text-input `type`, `required`, `pattern`, `title`, `spellcheck` or `autocomplete="username"` (utsikt#17), and no file input (utsikt#18). Typing across a poll redraw already keeps text and focus: a spike showed no value write. `aria-live` on the status line is dropped, since `role="status"` implies it.

## Checked

On stage2 by devops, 2026-12-23: console 0.67.1 from this branch before 8aff244a (asset tag e4cfdda8), headless chromium over DevTools with real key events, no console errors. Status line, buttons and form render. Typing in the username field and moving the cursor, then two polls: value, selection (19/19) and focus unchanged. Nothing pressed that changes Bandcamp. Not checked on hardware: the username kept through an outage (8aff244a), since stage2's Bandcamp was connected; covered by `tests-js/bandcamp.test.ts`.
