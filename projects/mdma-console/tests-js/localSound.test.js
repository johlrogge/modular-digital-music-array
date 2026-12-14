// One sound on this device at a time (localSound.js): who is stopped when, and when the device is free.
// Each test lets go of what it claimed, so the module's one owner is free between tests.
import { claimLocal, releaseLocal, onLocalFree } from "../static/js/localSound.js";

function eq(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

/** Record what happens, in order. */
function recorder() {
  const log = [];
  const off = onLocalFree(() => log.push("free"));
  return { log, off, stop: (name) => () => log.push("stop " + name) };
}

Deno.test("a claim stops whatever sounded before, once", () => {
  const { log, off, stop } = recorder();
  const a = stop("a");
  const b = stop("b");
  claimLocal(a);
  claimLocal(b);
  claimLocal(b); // the same owner again: nothing stopped
  releaseLocal(b);
  off();
  eq(log, ["stop a", "free"]);
});

Deno.test("releasing frees the device; a release by a non-owner changes nothing", () => {
  const { log, off, stop } = recorder();
  const a = stop("a");
  const hold = stop("hold");
  claimLocal(a);
  releaseLocal(hold); // not the owner
  eq(log, []);
  releaseLocal(a);
  releaseLocal(a); // already free: no second "free"
  off();
  eq(log, ["free"]);
});

Deno.test("re-entrant release: a stopped owner letting go during the claim does not free the device", () => {
  const { log, off } = recorder();
  const a = () => {
    log.push("stop a");
    releaseLocal(a); // what a recording's stop does
  };
  const b = () => log.push("stop b");
  claimLocal(a);
  claimLocal(b);
  eq(log, ["stop a"]); // no "free": b owns it
  releaseLocal(b);
  off();
  eq(log, ["stop a", "free"]);
});

Deno.test("claim before stopping: a new recording takes the device from the old one with no free moment", () => {
  const { log, off, stop } = recorder();
  const old = () => {
    log.push("stop old");
    releaseLocal(old);
  };
  const waiting = stop("waiting");
  claimLocal(old);
  claimLocal(waiting); // the new press holds the device first ...
  old(); // ... then the old one stops (recordings.js calls its stop again): still no free moment
  eq(log, ["stop old", "stop old"]);
  releaseLocal(waiting);
  off();
  eq(log, ["stop old", "stop old", "free"]);
});

Deno.test("a free listener that claims again (listen along resuming) owns the device", () => {
  const log = [];
  const hold = () => log.push("hold");
  const rec = () => log.push("rec stopped");
  const off = onLocalFree(() => claimLocal(hold));
  claimLocal(rec);
  releaseLocal(rec); // listen along takes the device back
  claimLocal(() => {}); // the next recording stops listen along
  off();
  eq(log, ["hold"]);
});
