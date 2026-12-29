---
status: doing
roadmap: grid-editor
---

# Your own phrase sections in the grid editor

Joakim OK'd it for v0.70.0, after v0.69.0 (Ludwig 1718). The design is `docs/design/250-user-sections.md`. It needs the phrase anchor fix (#250) and C4 S1 cue adoption (#250) in develop first, since it touches the same replies.

- `r` + letter names a section at the cursor's bar, with MDMA's blocks; `dr` deletes it.
- `>`/`<` push or pull the next phrase's start by bars; a count multiplies. A phrase runs until the next one starts or the track ends: there is no end marker (Joakim, 1718). A push where no start exists makes an unnamed one.
- Lines: from beat 1 (`p`) before the first section, then each section start and every 16 bars inside; `h`/`l` and PgUp/PgDn follow them.

Done when, on Gloria on stage2, `rd` at beat 272 puts the cue at 336 on a line, `l` and PgDn land there, and `u` takes it back.

Joakim (1787, 2026-12-29): "we need to be able to place multiple phrases soon, not just line up the first beat in the first phrase. Gloria seems to be a good example where the phrases do not end up on even 16s." First after v0.69.0.
