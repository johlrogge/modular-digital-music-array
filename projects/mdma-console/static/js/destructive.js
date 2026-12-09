// @ts-check
// Destructive flows, said once: a delete into the bin with Undo, and an irreversible one behind a
// confirm. Pure: the toast, the confirm and the requests come in as arguments (core.js's toast and
// confirmDlg in the page), so nothing here touches the page. What a refusal says is the caller's:
// `reasons(e)` returns the text for a failure it knows (see `refusalsFrom`) or null, so playlists
// and recordings each bring their own words.
import { failure, isConflict } from "./errors.js";

/**
 * @typedef {(msg: string, act?: (() => unknown) | null, label?: string) => unknown} Toast core.js toast
 * @typedef {(title: string, text: string, ok: string, fn: () => unknown) => unknown} Confirm core.js confirmDlg
 * @typedef {(e: any) => string | null} Reasons
 * @typedef {import("./errors.js").Failure} Failure what a request throws (core.js's ApiError)
 */

/**
 * The confirm text of every irreversible delete; `what` is what goes ("the playlist", "3 playlists").
 * @param {string} what
 */
export const confirmText = (what) => "This permanently deletes " + what + ". It can't be undone.";

/**
 * A reason mapping from a table: the `reason` a failure's body carries (ADR-033 refusals such as
 * "purged_needs_card" or "job_running", the snake_case serde tags) to a function of that body giving the sentence. A failure with
 * no listed reason is no refusal (null).
 * @param {Record<string, (body: any) => string>} table
 * @returns {Reasons}
 */
export const refusalsFrom = (table) => (e) => {
  const body = e && e.body;
  const key = body && typeof body.reason === "string" ? body.reason : null;
  return key && Object.hasOwn(table, key) ? table[key](body) : null;
};

/**
 * Run a restore request. `{ kind: "restored", value }` with what it answered; "taken" (a 409 no
 * refusal explains: the name is taken); "refused" with the text `reasons` gives; or "failed" with
 * the standard failure text (`own` has the sentences of the call's own, by status).
 * @param {() => Promise<any>} restore
 * @param {{ reasons?: Reasons, own?: Record<number, string> }} [opts]
 * @returns {Promise<{ kind: "restored", value: any } | { kind: "taken" } | { kind: "refused" | "failed", text: string }>}
 */
export async function runRestore(restore, { reasons = () => null, own = {} } = {}) {
  try {
    return { kind: "restored", value: await restore() };
  } catch (caught) {
    const e = /** @type {Failure} */ (caught);
    const text = reasons(e);
    if (text) return { kind: "refused", text };
    if (isConflict(e)) return { kind: "taken" };
    return { kind: "failed", text: failure("restore", e, own) };
  }
}

/**
 * Bin something at once (no confirm: the toast's Undo restores it). `bin()` resolves what the
 * server answers (it names the binned thing), and throws when it fails: the toast then says why
 * and there is no Undo. On success `onBinned(binned)` runs, then the toast `binnedText` with Undo,
 * which restores with `restore(binned)` and tells the outcome: `restoredText(value)` (and
 * `onRestored(value)`); `takenText` with `onTaken` as its action (labelled `takenLabel`); or the
 * text of a refusal or failure (`reasons`, `restoreOwn`). Resolves true when it was binned.
 * @param {{ toast: Toast, bin: () => Promise<any>, restore: (binned: any) => Promise<any>, failWhat: string, binnedText: string, restoredText: (value: any) => string, takenText: string, takenLabel?: string, onTaken?: () => unknown, onBinned?: (binned: any) => unknown, onRestored?: (value: any) => unknown, reasons?: Reasons, own?: Record<number, string>, restoreOwn?: Record<number, string> }} opts
 * @returns {Promise<boolean>}
 */
export async function binWithUndo({ toast, bin, restore, failWhat, binnedText, restoredText, takenText, takenLabel, onTaken, onBinned, onRestored, reasons = () => null, own = {}, restoreOwn = {} }) {
  let binned;
  try {
    binned = await bin();
  } catch (caught) {
    const e = /** @type {Failure} */ (caught);
    toast(reasons(e) || failure(failWhat, e, own));
    return false;
  }
  if (onBinned) await onBinned(binned);
  toast(binnedText, async () => {
    const out = await runRestore(() => restore(binned), { reasons, own: restoreOwn });
    if (out.kind === "restored") {
      toast(restoredText(out.value));
      if (onRestored) await onRestored(out.value);
    } else if (out.kind === "taken") toast(takenText, onTaken, takenLabel);
    else toast(out.text);
  });
  return true;
}

/**
 * Perform an action and report it: `done(result)` is the toast of success (none: silence); a
 * failure toasts `reasons(e)` or "Couldn't <failWhat>: why", unless `ignore(e)` says it does not
 * matter. `before` runs first and `after` last, whatever happened.
 * @param {{ toast: Toast, perform: () => Promise<any>, failWhat: string, done?: (result: any) => string, reasons?: Reasons, own?: Record<number, string>, ignore?: (e: any) => boolean, before?: () => unknown, after?: () => unknown }} opts
 */
export async function attempt({ toast, perform, failWhat, done, reasons = () => null, own = {}, ignore = () => false, before, after }) {
  if (before) before();
  try {
    const result = await perform();
    if (done) toast(done(result));
  } catch (caught) {
    const e = /** @type {Failure} */ (caught);
    if (!ignore(e)) toast(reasons(e) || failure(failWhat, e, own));
  }
  if (after) await after();
}

/**
 * Ask before an irreversible action (`confirmText(what)` is the dialog's text, unless `text` gives
 * the whole of it); only an accepted confirm performs it, with `attempt`'s reporting. `title` and
 * `okLabel` are the dialog's.
 * @param {{ confirm: Confirm, title: string, what?: string, text?: string, okLabel: string } & Parameters<typeof attempt>[0]} opts
 */
export function confirmIrreversible({ confirm, title, what = "", text, okLabel, ...rest }) {
  confirm(title, text ?? confirmText(what), okLabel, () => attempt(rest));
}

/**
 * What a restore says when the node refused it with no reason we know (a 409 nothing explains).
 * @param {string} noun "recording", "track"
 */
export const restoreRefused = (noun) => "The node could not restore that " + noun + " right now.";
