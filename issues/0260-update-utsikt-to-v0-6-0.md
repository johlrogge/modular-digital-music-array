---
status: done
---

# Update the console's utsikt from v0.2.1 to v0.6.0

ADR-068 §7, S1: the console has utsikt v0.2.1 (`static/js/ui/`, `tests-js/ui/`); v0.6.0 is current. Taking it in now means Settings > Updates (#261) is built on the current version, not on one about to be replaced.

What changes for us, from utsikt's `UPDATING.md`:

- **v0.3.0:** tags `h3`-`h6`, `ol`, `pre`, `code`, `em`, `strong`, `blockquote`, `hr`; safe `rel` and `referrerpolicy` on `a`. Nothing to change.
- **v0.4.0:** a throwing `update` or `view` no longer leaves `dispatch`; it goes to the host's optional `report`, else `console.error`. A test with `assert.throws` around a dispatch would now fail.
- **v0.5.0:** when a draw removes the focused element, the focus goes to a neighbour, not to the body. New `ui/keys.ts` with `onKey`. `tests-js/ui/dom.ts` gains `focus()`. A test that expected the focus to be gone after a removal finds it on a neighbour.
- **v0.6.0:** SVG `rect` and `viewBox`. Nothing to change.

## Done when

- Installed by `UPDATING.md`'s steps, with the command in `CLAUDE.md`: the check for local edits first (install v0.2.1, `git diff`, restore), then v0.6.0. The install is its own commit, `chore: update utsikt to v0.6.0`.
- `ui/keys.js` is in the generated asset table and passes `scan_imports`; the JS budget check passes, re-baselined only if it grew.
- `just check`, `just test` and `just lint` pass; `deno check` covers the new files.
- Settings > Speakers works on stage2 as before: list, switch, toast, focus stays on the pressed button.
- The page is checked in a browser as `UPDATING.md` "Check" asks, or the report says it wasn't. Speakers has no text field, so the check is focus on a speaker button across a redraw from outside.
- No copied file is edited. Anything utsikt should change goes to utsikt with `ludwig ask --to utsikt`.

## Checked

- On stage2 (by devops): console v0.67.1 deployed to mdma-stage2 (asset tag 7125981c), HTTP 200; `/player/audio-outputs` and `/player/audio-output` answer. Headless chromium over DevTools rendered #/settings/speakers with the iFi button `aria-pressed=true` and no console errors.
- Not checked on stage2, because it has one audio output: switch, toast, and the focus across a redraw from outside (the page has no text field). They are covered by the in-memory tests in `tests-js/speakers.test.ts`.
- Not checked on hardware: the error report (`console.error` and a toast, a7553286), since the stage2 build is from before it. It only fires on an error; the in-memory test shows the path runs.
