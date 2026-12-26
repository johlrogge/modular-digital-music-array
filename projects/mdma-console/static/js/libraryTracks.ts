// The library's Tracks tab on utsikt (#274 S3.3, ADR-072): `#/library/tracks`, which is also the search
// (Home's search opens it narrowed). A pane of rowPane.ts under the library's own bar (views.js): the
// whole catalogue in the store's sort, windowed in the page that scrolls, with a header whose labels sort
// it, and the bulk bar above the rows while narrowed. What is the page's stays views.js's DOM: the tabs,
// the narrowing bar (narrow.js), the bulk bar and the grid tabs. Here: what the tab is, and its notes.
import { listNote, type Notes, type Shown } from "./rowPane.js";
import { type ListKind, pageKind } from "./trackListView.js";

/** The list's preset (trackListLogic.js) and the key its column widths are kept under. */
export const LIBRARY_ID = "library";

/** What the library shows with no catalogue: none yet, or still loading. */
export const NO_MUSIC_NOTE: readonly [string, string] = ["No music yet", "Your library is empty or still loading."];
/** What a tab shows when the words match none of its kind. */
export const NO_MATCHES_NOTE: readonly [string, string] = ["No matches", "Check the spelling, or try another tab: the counts show where your words were found."];

/** The library's notes: no music yet, and no matches. */
export const LIBRARY_NOTES: Notes = Object.freeze({ missing: NO_MUSIC_NOTE, none: NO_MATCHES_NOTE });

/** The library as a list in its page (pageKind): sorted, so it can't be reordered. */
export const LIBRARY_KIND: ListKind = pageKind(LIBRARY_ID, "artist", "none", { kind: "sorted" });

/**
 * The note a library tab (the Tracks tab's rows, or views.js's grids) shows in the place of what it shows
 * none of, as [title, text]; null while it shows some: rowPane.ts listNote with the library's notes.
 */
export const libraryNote = (t: Shown) => listNote(t, LIBRARY_NOTES);
