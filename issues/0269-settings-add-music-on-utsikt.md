---
status: done
needs: [268, utsikt#19]
---

# Settings > Add music on utsikt

Part of #262 (the console's web UI on utsikt); Joakim chose these four, in this order (Ludwig question 616). `addmusic.js` (143 lines) becomes `addmusic.ts`: upload tracks to the inbox, the inbox list polled while files convert, ingest one or all, and removing a file with `confirmIrreversible`. Reuse the pure helpers in `logic.js` (`inboxFiles`, `uploadRow`, `ingestSummary`, `tooLarge` and the rest) and `destructive.js`. The confirms stay effects until S3 moves dialogs onto the overlay stack. The file input and its upload progress are the new parts: if utsikt lacks `input type=file` or its `change` event, ask utsikt.

On the model of `keyNotation.ts`, `updates.ts` and `about.ts` (state, pure `update`, pure `view`, an effect runner, `reportFault`), with view helpers in `listViews.ts`. Same markup, classes, texts and routes as today. Tests first, in memory (`tests-js/`, on `tests-js/ui/dom.ts` and `fakeNode.ts`). Never edit a copied utsikt file; ask utsikt for what is missing. Raise the JS budget only to the measured size, in the commit that needs it. Checked on stage2 by devops before it is done.

## Done when

- Tests: an upload, too large, a failed upload; the inbox list, converting rows, done rows; ingest one and all, held while one runs; remove through the confirm, and a cancel; leaving stops the poll.
- `just check`, `just test`, `just lint` pass; on stage2 (devops) a small test file uploads, shows in the inbox and is removed again, without ingesting into the library unless Joakim says so.

## Waits for utsikt

The file input (`type="file"`, `accept`, `multiple`, `change` with the files, clearing the choice) is utsikt#18.

Found when building (2026-12-23): v0.9.0 has the file input (utsikt#18), but no `disabled` on it, which the page sets while a batch uploads: utsikt#19. `aria-live` on the results becomes `role="status"`, and the Ingest all row's inline margin becomes `btn-row spaced`. `tests-js/fakeNode.ts` `sentBody` must learn to record a PUT of a file.

## Checked

On stage2 by devops, 2026-12-23: console 0.67.1 from this branch before 05f5683e (asset tag c50cc63f), headless chromium over DevTools with real mouse events, no console errors. A 1 s silent WAV uploaded ("Uploading 1 of 1", the input disabled meanwhile), showed in the inbox, and was removed through the confirm; nothing ingested, nothing under /music. Bandcamp, Updates, Speakers and About still render on utsikt v0.10.0.

Departs from the text above: Remove uses `confirmText` from `destructive.js` and its own `remove` effect, not `confirmIrreversible`, which sends the request itself and let a delete bypass `update` (review of 8d3abde1). Not checked on hardware: that fix, covered by `tests-js/addmusic.test.ts`.
