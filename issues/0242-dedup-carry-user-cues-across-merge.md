---
status: open
roadmap: grid-editor
---

# Dedup: carry user cues across a merge by translating beats onto the survivor's grid

Moved from GitHub #242.
Labels: enhancement

From the C1 review (hot cues by hand in the editor). A user `CueOnBeat` stores a beat index on the grid shown on its copy. After a dedup merge the survivor may show another grid (anchor or beat_one), so carrying the index as-is moves the cue in time; and carried copies stamped "now" would beat the survivor's own cue in its slot. C1 sets `CueOnBeat` to `CarryRule::Skip`; nothing is lost, as the retired copy's log keeps the cues.

Done when user cues are carried by translating through ms onto the survivor's shown grid, latest per slot by ACID timestamp with the survivor's own cue winning ties, and the translation lives in `library_projection` (e.g. `IndexedTrackInfo::user_cues_onto(grid)`), not in dedup.
