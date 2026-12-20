// @ts-check
// A request and what it says when it fails, said once. Pure: the toast comes in as an argument
// (core.js binds it as `call`), so nothing here touches the page.
import { failure } from "./errors.js";

/**
 * @typedef {import("./errors.js").Failure} Failure what a request throws (core.js's ApiError)
 */

/**
 * Run `perform()` and report it. On success `done(value)` is the toast (none: silence) and the value
 * resolves. A failure toasts `reasons(e)` (the text of a refusal the caller knows, or null) or "Couldn't
 * <what>: why" (`own` has the call's own sentences, by status), unless `ignore(e)` says it does not
 * matter. It resolves `{ ok: true, value }` or `{ ok: false, error }` (the failure, for a caller that reads its body), so a success that answers nothing (a
 * 204, null) is not mistaken for a failure.
 * @param {(msg: string) => unknown} toast
 * @param {string} what
 * @param {() => Promise<any> | any} perform
 * @param {{ own?: Record<number, string>, reasons?: (e: any) => string | null, ignore?: (e: any) => boolean, done?: (value: any) => string }} [opts]
 * @returns {Promise<{ ok: true, value: any } | { ok: false, error: any }>}
 */
export async function callOr(toast, what, perform, { own = {}, reasons = () => null, ignore = () => false, done } = {}) {
  try {
    const value = await perform();
    if (done) toast(done(value));
    return { ok: true, value };
  } catch (e) {
    if (!ignore(e)) toast(reasons(e) || failure(what, /** @type {Failure} */ (e), own));
    return { ok: false, error: e };
  }
}
