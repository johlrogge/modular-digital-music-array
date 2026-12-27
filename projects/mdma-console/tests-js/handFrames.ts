// A page's frame queue (ui/frame.ts's Frames) for tests that run its draws by hand: a draw goes to
// `queue`, run when the test says, and what the renderer measures goes to the document's frames, run by
// `doc.tick()`. `changed` and `onChanged` are the real queue's. A test of what a frame draws uses the
// real queue: frames((f) => doc.frame(f)).
import { frames, type Frames } from "../static/js/ui/frame.ts";

export const handFrames = (doc: { frame(callback: () => void): void }, queue: (draw: () => void) => unknown): Frames => {
  const { changed, onChanged } = frames((f) => doc.frame(f));
  return {
    next: (callback) => doc.frame(callback),
    draw: (draw) => void queue(draw),
    changed,
    onChanged,
  };
};
