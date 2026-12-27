// Copied from utsikt v0.27.0. Change it there, not here. To update, read UPDATING.md there.
// One queue for a page's frames, for its renderers and its app: measuring and autoscroll
// go in the next frame, and a draw at the end of the frame that runs, if one does, so
// that what a measure dispatches is drawn before the browser paints.

export interface Frames {
  /** Runs the callback in the next frame; one frame is asked for, however many. */
  next(callback: () => void): void;
  /** Runs the callback after the callbacks of the frame that queues it, or else next. */
  draw(callback: () => void): void;
  /** Tells every listener that a draw changed the page, so its layout may have moved. */
  changed(): void;
  /** Hears `changed` until the function it returns is called. */
  onChanged(listener: () => void): () => void;
}

/** A queue whose frames `request` runs; without it, requestAnimationFrame. */
export function frames(
  request: (frame: () => void) => void = (frame) =>
    void requestAnimationFrame(frame),
): Frames {
  let queued: (() => void)[] = [];
  // The draws that this frame's callbacks queue; a draw queued by a draw, or outside
  // a frame, goes to the next one, so nothing loops in a frame.
  let ending: (() => void)[] | null = null;
  const next = (callback: () => void) => {
    queued.push(callback);
    if (queued.length === 1) request(frame);
  };
  // One callback that throws stops none of the others: the frame throws it after them.
  function frame(): void {
    const errors: unknown[] = [];
    const run = (callbacks: (() => void)[]) => {
      for (const callback of callbacks) {
        try {
          callback();
        } catch (error) {
          errors.push(error);
        }
      }
    };
    const now = queued;
    queued = [];
    ending = [];
    run(now);
    const draws = ending;
    ending = null;
    run(draws);
    if (errors.length > 1) throw new AggregateError(errors);
    if (errors.length === 1) throw errors[0];
  }
  // A draw that waits for the next frame runs there in its turn, as a draw.
  const drawing = (callback: () => void) => () => {
    const ends = ending;
    ending = null;
    try {
      callback();
    } finally {
      ending = ends;
    }
  };
  const listeners = new Set<() => void>();
  return {
    next,
    changed: () => listeners.forEach((listener) => listener()),
    // Each subscription is its own, even of the same function.
    onChanged: (listener) => {
      const own = () => listener();
      listeners.add(own);
      return () => void listeners.delete(own);
    },
    draw: (callback) =>
      void (ending ? ending.push(callback) : next(drawing(callback))),
  };
}
