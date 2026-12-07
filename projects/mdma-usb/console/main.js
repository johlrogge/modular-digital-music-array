// @ts-check
// The mdma-usb console extension (ADR-049): the "Drives" entry in the menu and its page. Nothing runs
// at import time; the console calls `init(host)` and gets the parts back, keyed by contribution id.
import { createDrives } from "./drivesApi.js";
import { drivesPage } from "./drivesPage.js";

/** @typedef {import("../../mdma-console/types/host.d.ts").Host} Host */

/** @param {Host} host */
export function init(host) {
  const drives = createDrives(host);
  return {
    pages: {
      drives: (/** @type {HTMLElement} */ root) => drivesPage(host, drives, root),
    },
    nav: {
      drives: {
        status: () => drives.navStatus(),
        action: (/** @type {string} */ actionId, /** @type {string} */ lineKey) => drives.navAction(actionId, lineKey),
      },
    },
  };
}
