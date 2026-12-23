---
status: done
needs: [utsikt#25, utsikt#26, utsikt#27, utsikt#28, utsikt#29]
---

# The Bin on utsikt

Part of #262 (the console's web UI on utsikt); Joakim chose Bin and Queue next (Ludwig question 761). `binView.js` (the Bin page, ADR-055: tracks, playlists and recordings sections, Restore, Purge, Empty bin) and `bin.js` (`binSection`, the playlist rows, "Restore as…" with `askName` on a 409) become TypeScript on utsikt. Everything decided or said stays in `binLogic.js`; reuse it. `playlist.js` uses `restoreBinned`: keep that working. The Recordings section shows only when the node has a recordings source.

On the model of the Settings pages and `overlays.ts` (state, pure `update`, pure `view`, an effect runner, `reportFault`, view helpers in `listViews.ts`, confirms through `confirmDlg` as an effect). Same markup, classes, texts and routes. Tests first, in memory. Never edit a copied utsikt file; ask utsikt for what is missing. JS budget only to the measured size, with its history line. Checked on stage2 by devops; nothing purged, cleared or deleted there except test data it made itself.

"Restore as…" today puts an inline input in the row (`askText`): on utsikt it is a field in the row's state, with Enter to send and Esc to cancel.

## Done when

- Tests: the three sections, empty and failed; Restore, Restore as… after a 409 (and a refused name), Purge through the confirm, Empty bin through the confirm, Cancel; held while one runs; no Recordings section without the source.
- `just check`, `just test`, `just lint` pass; on stage2 the page renders, and a playlist devops makes, deletes, restores and purges goes through.

## Waits for utsikt

Found when building (2026-12-23): v0.11.0 has no `placeholder` (utsikt#25), no `aria-expanded` on button (#26), no focus on a newly drawn field with its text selected (#27), no `blur` on inputs (#28), and no cover placeholder for the Recordings rows (`style` or class, `aria-hidden` on div, `error` on img: #29). Handled here without utsikt: Empty bin left out of the view instead of `hidden`, the bar's inline margin as a class, Enter through a form, Esc on keydown. `playlist.js` imports `restoreRequest` and `PLAYLIST_RESTORE_OWN` from `bin.js`: keep them exported.

## Checked

On stage2 by devops, 2026-12-23: the branch at 0b689815. No JS errors.

- The sections show Tracks 3, Playlists 1, and Recordings 0 with the recordings source present.
- A test playlist was deleted and restored. Then "Restore as…" after a 409: the field has its placeholder and the focus, Restore has `aria-expanded`, Esc gives the focus back to Restore, and Enter restored it as `-2`.
- Both test playlists were purged: Cancel first, then OK.
- Empty bin's confirm: Cancel only.
- Sleeves elsewhere are unchanged, in light and dark.
- Stage2's state was byte-identical afterwards.

Not checked on stage2: the recording rows (none in the bin there), and where the focus goes after a Purge or Restore on the review fixes (0fb56b13): the h1 refocus when a disabled button lost the focus is checked only in tests.
