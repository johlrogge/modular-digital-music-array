// The swipe's decisions: lock the axis after ~10 px, never commit a diagonal drag.
import { AXIS_LOCK_PX, lockAxis, shouldCommit } from "../static/js/swipeLogic.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

Deno.test("the axis is undecided until the finger has travelled the lock distance", () => {
  same(lockAxis(null, 0, 0), null);
  same(lockAxis(null, AXIS_LOCK_PX - 1, 3), null);
  same(lockAxis(null, 2, -(AXIS_LOCK_PX - 1)), null);
});

Deno.test("past the lock distance the longer travel decides the axis", () => {
  same(lockAxis(null, AXIS_LOCK_PX, 2), "x");
  same(lockAxis(null, -AXIS_LOCK_PX, 2), "x"); // the wrong way is still across
  same(lockAxis(null, 2, AXIS_LOCK_PX), "y");
  same(lockAxis(null, 4, -AXIS_LOCK_PX), "y");
});

Deno.test("a locked axis never changes", () => {
  same(lockAxis("y", 200, 0), "y");
  same(lockAxis("x", 0, 200), "x");
});

Deno.test("a clean horizontal swipe past the threshold commits", () => {
  same(shouldCommit("x", 100, 0, 96), true);
  same(shouldCommit("x", 100, 50, 96), true); // vertical exactly half is still a swipe
});

Deno.test("a swipe short of the threshold does not commit", () => {
  same(shouldCommit("x", 95, 0, 96), false);
});

Deno.test("vertical travel beyond half the horizontal does not commit", () => {
  same(shouldCommit("x", 100, 51, 96), false);
  same(shouldCommit("x", 100, -80, 96), false);
});

Deno.test("a gesture locked to the vertical never commits, however far it went across", () => {
  same(shouldCommit("y", 150, 0, 96), false);
  same(shouldCommit(null, 150, 0, 96), false);
});

Deno.test("a swipe the wrong way does not commit", () => {
  same(shouldCommit("x", -150, 0, 96), false);
});
