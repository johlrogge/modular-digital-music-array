// The routes of Home (home.ts), the library (library.ts) and Marked (marked.ts), and home as the fallback.
import { route, routeFallback } from "./router.js";
import { viewHome } from "./home.js";
import { viewLibrary } from "./library.js";
import { viewMarked } from "./marked.js";

/** Register home, Library and Marked, and home as the fallback. app.js calls it. */
export function init() {
  route("home", viewHome, { nav: "home" });
  route("library/:tab?", viewLibrary, { nav: "library" });
  route("marked/:mark?", viewMarked, { nav: "library" });
  routeFallback(viewHome, { nav: "home" });
}
