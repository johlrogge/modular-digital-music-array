---
status: doing
roadmap: grid-editor
---

# Beat grid editor: open points after slices 1-2

Moved from GitHub #250.
Labels: enhancement

The beat grid editor (ADR-067, ADR-069) has slice 1 (view) and most of slice 2 (grid editing) on develop. Still open:

- Navigation and view: mouse and trackpad scrolling doesn't move the waveform and grid; cue points in the overview strip; a colour legend and profile switch (e.g. Xone:92-style); `''` also returns to the cursor's place after a pause-in-place moved it.
- Cues and loops: loop mode `v` (C3b: start at the cursor, extend with moves, `v`/Enter sets, Esc leaves; `mm` saves a memory loop, `mA`-`mH` a hot loop); jumping to a saved loop activates it and playing loops (needs node-side looping in the audio engine); `d` as a prefix (`dd`, `dm`, `dA`-`dH`); hot cues D-H export as memory cues until cdj-media writes PCO2 (johlrogge/cdj-media#12).
- Grid editing: ×2 and ÷2 buttons (V6) after slice 4; grid comparison must include absolute bar phase (lattices a bar apart compare equal but shift positions by a bar); 28 tracks where rekordbox copies really disagree need a manual pick.
- Later slices: 3, structure blocks (Intro, Buildup, Breakdown, Drop, Main, Break, Outro); 4, cues from structure and export flags (`--auto-hot-cues`, `--auto-memory-cues`); 5, a metronome on the node.
- Storage: every edit is a fact, so compaction will be wanted (ADR-063); ACID can't mix retract and assert in one WriteFacts, so a user grid is two writes and the worst case is a lost edit.

Related: #205, #203, #247, #242. Done when each point is built or split into its own issue.

## The first usable release (Joakim, Ludwig 1503, 2026-12-28)

Must-have before the release (gates #262 S2):
- mouse and trackpad scrolling moves the waveform and grid;
- the overview strip: cue points, a colour legend, a profile switch (Xone:92-style), and `''` back to the cursor after pause-in-place;
- loop mode `v` and saving loops (`mm` memory loop, `mA`-`mH` hot loops), set and save only;
- `d` as a prefix (`dd`, `dm`, `dA`-`dH`).

Later (own issues): playing loops on the node (needs engine looping); compaction and the two-write user grid (ADR-063).
After the release: slices 3 (structure), 4 (cues from structure, export flags), 5 (metronome).
Dropped: the ×2 and ÷2 buttons ("it is rare").
Open: whether grid comparison must include absolute bar phase (asked, Ludwig, explained after 1503). Nothing else is needed (part 8: "no").

Where it stands (2026-12-28): L0, L1 (loops and selection) and the L2 bar-phase report are in develop. Waiting for Joakim's hand checks of L0 and the loops on stage2, and for a bar-phase run on the JOHLYROGER stick (MDMA_TEST's export had one track); then the release, then #262 S2.

Hand check (Joakim, Ludwig 1684, 1688, 1696; 2026-12-28): hot cue slots are capitals after `m`, `'` and `d`, and `ml` likes. In the deck, back always goes to the previous bar or phrase. The deck keeps the focus across a track change (merged 48b75216). One keymap for the deck and the editor. Rekordbox's cues become the user's (C4, `docs/design/250-c4-adopt-cues.md`). Imported phrase lines are one bar late (`docs/design/250-phrase-anchor.md`). The JOHLYROGER bar-phase run found 0 of 572 same-grid tracks shifted, so grid comparison needs no bar-phase rule. All of it gates v0.69.0 (1688).
