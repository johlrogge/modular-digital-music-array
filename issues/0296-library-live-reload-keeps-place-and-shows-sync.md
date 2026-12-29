---
status: open
needs: [285]
roadmap: listening
---

# Library: a live reload keeps the reader's place, and a sync shows its progress

Split from #192 (library refreshes live) when #285 (the console never hears Facts events) made the page reload its catalogue 2 s after a burst of Facts events.

What #192 asks beyond that reload:

- Scroll position, filters and selection are kept across the reload. By design they should be: rowPane.ts `catalogueRefresh` asks the bar again with `{ keep: true }` (narrow.js: keeps rows and scroll) and leaves the bar alone while it is typed in. No test shows it for a reload that a Facts event started, on the Library page with a scrolled, filtered list and a selected row.
- A "Syncing from Bandcamp: N new" indicator while a sync ingests (#192 says "consider"). It needs a count of new tracks during a sync, which the page does not have today: from the source's sync status, or from the catalogue's growth between reloads.

Done when a page test shows a Facts-driven reload keeps scroll, filters and selection (fixing what it finds), and the indicator is either built or dropped with Joakim's word.
