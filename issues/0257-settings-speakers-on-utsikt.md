---
status: done
needs: [ludwig#30]
---

# Settings > Speakers on utsikt

Written by the utsikt session; Joakim approved it as the next task (Ludwig question 129). Branch: feature/speakers-utsikt.

utsikt is our small typed view layer (ADR-068 §2), now in its own repo at `../utsikt`. Read its `README.md` first. A page is `state`, a pure `update(state, action) → { state, effects }`, and a pure `view(state)`. `start` runs the loop. **Needs utsikt tag v0.2.0.** Don't touch the beat grid editor.

## 1. Install

From the repo root:

```sh
just --justfile ../utsikt/justfile install v0.2.0 projects/mdma-console static/js/ui tests-js/ui
```

From a worktree, use the real path to utsikt. Commit it on its own. Never edit the copies. Put this command in `CLAUDE.md`, with a pointer to `../utsikt/UPDATING.md`. Don't copy utsikt's compiler options: its files check under our `deno.json`, but our JS fails under its stricter ones.

## 2. `static/js/speakers.ts`

It replaces `viewSpeakers` in `settings.js`; remove `inUse` and unused imports there. Same markup, classes and texts as today.

```ts
type State =
  | { kind: "loading" }
  | { kind: "failed"; why: string }
  | { kind: "ready"; speakers: readonly Speaker[]; current: string | null; switching: Speaker | null };
type Action =
  | { type: "loaded"; speakers: readonly Speaker[]; current: string | null }
  | { type: "loadFailed"; why: string }
  | { type: "retried" }
  | { type: "chosen"; speaker: Speaker }
  | { type: "switched" }
  | { type: "refused"; why: string };
type Effect =
  | { type: "load" }
  | { type: "switch"; speaker: Speaker }
  | { type: "say"; text: string }; // a toast
```

- `Speaker` is `{ name, label }`. Load both GETs as today and keep using `speakerRows`; `current` is the name of its current row, or null.
- `chosen` does nothing during a switch or for the current speaker. Otherwise it sets `switching` and gives the `switch` effect.
- Only `switched` changes `current`. `refused` clears `switching` and toasts `failure("switch to <label>", e)`. A load failure shows `reason(e)` and "Try again".
- Don't disable the buttons: that can drop focus. Put `aria-busy` on the list. Key each button by speaker name, so its node and focus stay.
- Icons: `h("svg", { class: "i sm" }, h("use", { href: "#i-check" }))`.
- `viewSpeakers(root)` calls `settingsPage(root, "Speakers", [body])` with a `div.section`, then `start` with `renderer(body, document, dispatch)` and `requestAnimationFrame`. It returns nothing: after leaving, late answers only change detached nodes, and a switch still toasts its outcome.

## 3. Tests

`tests-js/speakers.test.ts`, with `FakeDocument` from `./ui/dom.ts`, a stubbed `fetch` and a hand-run `schedule`:

- loading; empty; failed, then Try again
- a switch sends one POST however often it is pressed
- a refusal leaves the old speaker pressed, focus on the pressed button, and a toast
- success moves the mark
- an answer after leaving throws nothing

Add `speakers`, `ui/app`, `ui/reconcile` and `ui/view` to `MODULES` in `imports.test.js`. Add `projects/mdma-console/tests-js/*.ts` to `console-js-check`: the test recipe uses `--no-check`, and `static/js/*.ts` reaches `ui/` only through imports.

## 4. JS budget

201 bytes are free. Expect about +2.3 KB (utsikt 1.6, page 1.4, removed 0.7), so about 154,650 B. Measure, then raise `JS_BUDGET_GZ` from 149 to the measured size in whole KiB, probably 152, with the usual comment.

## 5. ADR-068

- D1-D5 are accepted: the operator said so on 2026-12-21. D6-D9 stay proposed.
- §2: the view layer lives in utsikt, and the console has a marked copy in `static/js/ui/`. `start(app, host)` replaces `mount(el, app, init, run)`. `focusAfter`, the overlay stack, canvas hooks and memoised parts are not built; each waits for a page that needs it.
- §7: S1 is done, with Speakers as first consumer; Settings > Updates is next.
- Consequences: pages on utsikt need `Map.groupBy` (Safari 17.4, Chrome 117); older browsers are not supported.

## Done when

`just console-js-check`, `just console-js-test` and the console's Rust tests pass, and this is seen in a browser:

- icons show in both themes and on a narrow screen
- Enter and Space switch, and focus stays on the button after success and refusal
- a screen reader says which speaker is pressed
- leaving during a switch gives the toast and no console error

## Notes

- Installed utsikt v0.2.1, which is v0.2.0 plus a reconcile fix, giving an option its empty value on the first draw.
- `refused` carries the error, `{ type: "refused"; error: Failure }`, not `why: string`. That lets `update` build the toast with `failure(...)`, as the text above asks; the type above contradicted it.
- The buttons have `type="button"`, which utsikt's `view.ts` types require. It does nothing outside a form.
- Seen in a browser on mdma-stage2.local on 2026-12-22: Joakim answered "works" (Ludwig question 230). Stage2 has one output, so a real switch and leaving during one weren't tried on hardware; the tests in `tests-js/speakers.test.ts` cover both.
