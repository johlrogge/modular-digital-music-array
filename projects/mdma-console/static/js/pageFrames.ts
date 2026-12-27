// The page's one frame queue (utsikt's ui/frame.ts): every utsikt root on the page, the pages, the track
// lists and the overlay layer, measures, autoscrolls and draws through it, so that an action a measure or
// an autoscroll step gives is drawn in the frame that made it, before the browser paints. Each root gives
// it to its renderer (`frames`) and to its app (`schedule: frames.draw`). Tests give their own.
import { frames } from "./ui/frame.js";
import type { RootWorld } from "./pageRoots.js";
import { reportFault } from "./core.js";

export const pageFrames = frames();

/** The page's world for its roots: the document, the page's frame queue and the fault report. */
export const pageWorld = (): RootWorld => ({ doc: document, frames: pageFrames, report: reportFault });
