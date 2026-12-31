# #316: add the playing track to playlists (plan)

Joakim's request is Ludwig 2067. The scope comes from a product-owner, on 2026-12-31.

All four slices are console-only (JS, template, CSS). Each deploys with `just deploy-console mdma-stage2.local`, which does not stop the music. The library already has what they need: `PlaylistEdit` Insert/Remove, Revert for undo, and `GET /api/playlists` with each playlist's hashes.

## S1: from the full player (with the player bar on wide screens)
- **The icon:** it sits next to the heart in the full player, and in the player bar from 1024 px up. It is hidden when no library track is shown.
- **The menu:** pressing it lists every playlist, with a check on those that hold the track. An unchecked one adds the track at the end. A checked one removes it. A toast offers Undo.
- **Correctness:**
  - the menu keeps the track it opened for, even if the song changes while it is open;
  - it reloads the playlists when it opens;
  - remove positions come from the snapshot's entries;
  - a 409 retries, or says that the playlist changed.
- **Not in S1:** recency order, a list that stays open for several ticks, "New playlist…", quick add.

## S2: the three used last on top
They come above a separator, the rest follow by name. "Last used" is kept in this browser (localStorage) and written in one place: every add and remove from the console counts. Names that no longer exist drop out.

## S4: one press saves (YouTube Music's flow)
- **With a playlist X used within the window:** one press adds the track to X. A 30 s toast says "Added to X", with [Change] and [Undo]. Change opens the S1/S2 menu.
- **Already in X:** the toast says "Already in X", with [Change], and no duplicate is added.
- **Nothing used within the window:** the press opens the menu.
- The toast gets a per-message duration.

## Deferred
- "Last used" on the node, or as a fact: a protocol change, or ADR-035.
- A list that stays open.
- "New playlist…" in the picker.

## Joakim's answers (Ludwig 2068, 2026-12-31)
1. **Build order:** yes, S1 then S2 then S4, with three changes.
   - **The heart goes:** the playlist icon replaces it in the full player, on the wide player bar and on the phone's bar. "Noone uses it. I will use the role tagging but not the heart."
   - **The `…` menu:** "Add to playlist" must sit much higher in it ("one of the most important features").
2. **One press:** a quick add if a playlist was used recently, otherwise the menu.
3. **Last used:** this browser's adds and removes, within 60 min.
4. **Already in a playlist:** no duplicates. It shows checked, and a quick add says "Already in X".
5. **Unchecking:** removes every copy, with one Undo.
6. **The S4 dialogue:** a modal that closes itself after about 30 s, not a toast.
7. **Where:** the icon is also on the phone's bar, where it replaces the heart.
8. **Row menu:** "Add to playlist" uses the same order (S2). No "New playlist…" yet.
