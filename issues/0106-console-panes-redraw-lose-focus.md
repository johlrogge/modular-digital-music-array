---
status: dropped
why: covered by #274 and #262 (keyed utsikt rows keep focus).
---

# Console panes redraw on every track change and lose focus

Moved from GitHub #106.

Every narrowedTracks pane in the console redraws with `keep` on each "player" event, such as a track change, and keyboard focus is lost, even mid-edit in the workbench or while walking a list.

Done when a "player" event updates only the now-playing markers without redrawing rows; where a redraw can't be avoided, focus returns to the row with the same identity (hash and position).

Closed without doing: covered by #274 and #262 (keyed utsikt rows keep focus).
