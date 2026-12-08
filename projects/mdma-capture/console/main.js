// @ts-check
// The mdma-capture console extension (ADR-049, E6): the Record panel at the top of the Recordings page.
// Nothing runs at import time; the console calls `init(host)` and gets the parts back, keyed by
// contribution id.
import { capturePanel } from "./capturePanel.js";

/** @typedef {import("../../mdma-console/types/host.d.ts").Host} Host */
/** @typedef {import("../../mdma-console/types/host.d.ts").RecordingsPanelContext} Ctx */

/** @param {Host} host */
export function init(host) {
  return {
    panels: {
      // the panel ends with `ctx.life`, which the console ends when it takes the panel off the page
      record: (/** @type {HTMLElement} */ el, /** @type {Ctx} */ ctx) => capturePanel(host, el, ctx),
    },
  };
}
