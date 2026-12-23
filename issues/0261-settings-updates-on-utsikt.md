---
status: done
needs: [260, utsikt#13]
---

# Settings > Updates on utsikt

ADR-068 §7, S1: the second page on utsikt, after Settings > Speakers (#257). `static/js/updates.js` (162 lines) becomes `static/js/updates.ts`, on the pattern of `speakers.ts`: a state, a pure `update(state, action) → { state, effects }`, a pure `view(state)`, and an effect runner. Same markup, classes, texts and routes as today. Don't touch the beat grid editor.

It is harder than Speakers in three ways, which is why it is next:

- **A long job.** Update all and plugin installs start a detached job and poll `/api/packages` and `/api/update-status` (`followJob`, `poll.js`) until it is done, failed, lost or too long. The console restarts during an update, so asks fail and that is not an error. Done reloads the page; a plugin install reloads only if it updated the console (`consoleChanged`), else it refreshes the extensions.
- **One action at a time.** While one runs, every button is held, so nothing is sent twice. In the state, not in DOM attributes.
- **Leaving the page.** Polling stops when the page goes (today `lifetime()`); a late answer must not act. `start` has no stop, so the runner owns the lifetime.

Kept as effects until S3 (the overlay stack): `confirmDlg` for "Update all?", `location.reload`, `refreshExtensions`. The pure parts stay in `logic.js` (`packageRows`, `pluginRows`, `updateProgress`, `pendingFor`, `jobBusy`, `jobName`, `updatesSummary`, `packageBadge`, `consoleChanged`); reuse them, don't copy them.

Today's focus workaround (`summary.focus()` when the pressed button is about to go) may be covered by utsikt v0.5.0's focus-to-neighbour. Decide from a test, not by assumption; if the neighbour is wrong for a screen reader, keep focusing the summary.

## Done when

- Tests in memory (`tests-js/updates.test.ts`, on `tests-js/ui/dom.ts`), for the pure `update` and for the page through the runner with fake `api`:
  - load, both lists, empty and failed lists with retry;
  - check for updates; Update all through the confirm; a plugin install;
  - a job resumed on load (`state: "running"`), a failed last job with its log tail;
  - polling through a restart (asks fail), done, failed, given up;
  - buttons held while busy, and a second press sends nothing;
  - leaving the page stops polling.
- `just check`, `just test`, `just lint` pass.
- On stage2, by `devops`: the page loads, Check for updates works, and a real Update all or plugin install runs through to the reload. Deploying the console doesn't stop the music, but Update all may: check what is playing first.
- No copied file is edited; anything utsikt should change goes to utsikt with `ludwig ask --to utsikt`.

## Waits for utsikt#13

Found when building (2026-12-23): utsikt v0.6.0 has no `role="list"`/`"listitem"` and no `small` tag, which this page's markup uses. utsikt#13 adds them. Without `tabindex` and `hidden` (not asked for): leave Update all out of the view when nothing has an update, and test whether v0.5.0's focus-to-neighbour replaces the summary-focus workaround; if not, ask utsikt for `tabindex`. The inline `style` on the button row becomes a CSS class. The `lists.js` helpers build DOM, so the page needs view versions of `titleCell`, `emptyNote`, `failedNote` and `sectionHead`, in one shared module with `speakers.ts`'s `note`.

## Checked

- On stage2 (by devops): console 0.67.1 from `feature/updates-utsikt` on mdma-stage2. The packages list of 11 rendered. Check for updates found 11 updates (0.67.0_1 → 0.67.1_1). With nothing playing, Update all went through the confirm and "Updating…", the page was blank for about 1.5 s during the restart, then it reloaded by itself to "No updates found". No JS errors: only the favicon 404 and `/player/events` cut by the restart.
- Not checked on stage2: a plugin install, since none was offered. It is covered by the in-memory tests in `tests-js/updates.test.ts`.
