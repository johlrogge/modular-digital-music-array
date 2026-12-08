// A host for testing a console extension's logic without a console (ADR-049 section 11). It records the
// source requests the plugin makes, answers them from a script, and can refuse them with a
// HostRequestError of any kind. A plugin's own tests import this file; it is not served.
import { HostRequestError, hostFailure } from "../../static/js/host.js";
import { formatBytes, formatDuration } from "../../static/js/format.js";
import { createPoller, followJob, lifetime } from "../../static/js/poll.js";

/** The HTTP status each refusal kind has (api::refusal_status). */
const STATUS = {
  invalid: 422,
  not_found: 404,
  conflict: 409,
  busy: 409,
  unavailable: 503,
  forbidden: 403,
  too_large: 413,
  no_space: 507,
  unauthenticated: 401,
  rate_limited: 429,
  failed: 502,
  unknown: 502,
  unreachable: 0,
};

/**
 * A `HostRequestError` of `kind`, as the console would build it: the status of the kind unless given,
 * `detail` the protocol error's JSON ({} for none), `retryAfter` seconds or null.
 */
export function refusal(kind, { status = STATUS[kind] ?? 502, message, detail = {}, retryAfter = null } = {}) {
  return new HostRequestError({ status, kind, message: message ?? (kind === "unreachable" ? "The node did not answer." : "refused: " + kind), detail, retryAfter });
}

/**
 * @param {object} [o]
 * @param {string} [o.pkg]
 * @param {Array | ((request: any, opts: any) => any)} [o.script] what `request` answers: a function of the
 *   request, or a list consumed in order. An `Error` in it is rejected; any other value resolves. Running
 *   out of a list rejects, so a test fails loudly on a request it did not expect.
 * @param {boolean[]} [o.confirms] what each `confirm` answers, in order (default: true)
 * @param {object} [o.env] poll.js's `env` (setTimer, clearTimer, hidden, onVisibility) for the pollers and jobs
 *   the plugin makes, so a test drives them by hand instead of waiting
 * @param {() => number} [o.now] the clock `followJob` reads
 */
export function fakeHost({ pkg = "mdma-test", script = [], confirms = [], env, now } = {}) {
  const queue = Array.isArray(script) ? [...script] : null;
  const answers = [...confirms];
  const host = {
    api: 1,
    pkg,
    /** Every `request` made: `{ request, opts }`, in order. */
    calls: [],
    /** Every toast text, in order. */
    toasts: [],
    /** Every confirm asked: its options, in order. */
    confirmed: [],
    /** Every hash navigated to. */
    navigated: [],
    /** How many times `refreshNav` was called. */
    refreshed: 0,
    async request(request, opts = {}) {
      host.calls.push({ request, opts });
      let answer;
      if (queue) {
        if (!queue.length) throw new Error("fakeHost: unexpected request " + JSON.stringify(request));
        answer = queue.shift();
      } else {
        answer = await script(request, opts);
      }
      if (answer instanceof Error) throw answer;
      return answer;
    },
    // Like the real host: no `html` attribute, a plugin's text goes in as text.
    h: (tag, attrs, kids) => {
      const { html: _dropped, ...safe } = attrs || {};
      return { tag, attrs: safe, kids: kids || [] };
    },
    fill: (el, ...kids) => Object.assign(el, { kids }),
    icon: (id, cls) => ({ icon: id, cls: cls || "" }),
    toast: (text) => void host.toasts.push(String(text)),
    confirm: async (options) => {
      host.confirmed.push(options);
      return answers.length ? answers.shift() : true;
    },
    failure: hostFailure,
    lifetime,
    createPoller: (opts) => createPoller({ env, ...opts }),
    followJob: (opts) => followJob({ env, now, ...opts }),
    formatBytes,
    formatDuration,
    navigate: (hash) => void host.navigated.push(hash),
    refreshNav: () => void host.refreshed++,
  };
  return host;
}
