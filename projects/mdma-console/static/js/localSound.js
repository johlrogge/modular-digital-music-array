// @ts-check
// One sound on this device at a time: listening along (listen.js) or a recording played locally
// (recordings.js). Whoever starts sounding claims the device; whatever sounded before is told to stop.
// When the owner lets go, those waiting for the device (listen along, paused by a recording) hear of it.
// Importing it does nothing.

/** @type {(() => void) | null} */
let owner = null;
/** @type {Set<() => void>} */
const waiting = new Set();

/** `stop` now sounds on this device: whatever sounded before it is stopped. @param {() => void} stop */
export function claimLocal(stop) {
  const before = owner;
  owner = stop;
  if (before && before !== stop) before();
}

/** `stop` no longer sounds on this device; the device is free. @param {() => void} stop */
export function releaseLocal(stop) {
  if (owner !== stop) return;
  owner = null;
  for (const fn of Array.from(waiting)) fn();
}

/** Call `fn` each time the device becomes free. Returns the function that stops it. @param {() => void} fn */
export function onLocalFree(fn) {
  waiting.add(fn);
  return () => waiting.delete(fn);
}
