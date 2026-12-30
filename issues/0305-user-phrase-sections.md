---
status: open
roadmap: grid-editor
---

# Your own phrase sections in the grid editor

Joakim OK'd it for v0.70.0, after v0.69.0 (Ludwig 1718). The design is `docs/design/250-user-sections.md`. It needs the phrase anchor fix (#250) and C4 S1 cue adoption (#250) in develop first, since it touches the same replies.

- `r` + letter names a section at the cursor's bar, with MDMA's blocks; `dr` deletes it.
- `>`/`<` push or pull the next phrase's start by bars; a count multiplies. A phrase runs until the next one starts or the track ends: there is no end marker (Joakim, 1718). A push where no start exists makes an unnamed one.
- Lines: from beat 1 (`p`) before the first section, then each section start and every 16 bars inside; `h`/`l` and PgUp/PgDn follow them.

Done when, on Gloria on stage2, `rd` at beat 272 puts the cue at 336 on a line, `l` and PgDn land there, and `u` takes it back.

Joakim (1787, 2026-12-29): "we need to be able to place multiple phrases soon, not just line up the first beat in the first phrase. Gloria seems to be a good example where the phrases do not end up on even 16s." First after v0.69.0.

Where it stands (2026-12-30): S1 merged into develop (30ae992f), on Joakim's model (1854, 1855, 1858; docs/design/305-s1-phrase-starts.md): `p`+letter places a typed phrase start on the cursor's bar, `dp` removes one, `>`/`<` move the next start by bars; the 16-bar lines are guides from each start; phrases are tinted by type; grid mode's bar 1 is `B`. Reviewed and gated (check, test, lint; JS budget raised to 218 KiB). Not yet on stage2: the Pis are off the network (1875). Next: deploy library, gateway and console to stage2, and Joakim's check on Gloria.

Paused (2026-12-30, Ludwig 1923: the CPU is needed elsewhere): S1 and #311 are in develop (30ae992f, 28a9e66b), gated green, not yet on stage2. Next: deploy library, gateway and console to stage2 when the Pis are reachable, then Joakim checks S1 on Gloria.
