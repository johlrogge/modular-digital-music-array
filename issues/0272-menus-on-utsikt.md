---
status: open
needs: [271, utsikt#20, utsikt#21]
---

# Menus on utsikt's overlay stack

Part of #262 (the console's web UI on utsikt), slice S3b of ADR-068 §7, on the overlay layer from #271. `openMenu`/`closeMenu` in `core.js` keep their signatures and dispatch into `overlays.ts`; `#menu-scrim` and `#menu` leave `templates/app.html`, drawn by the App with the same ids.

- Order on a choice stays: focus back to the home row, then `onClose`, then the item's function.
- Placement: the host draws, then `place(anchor)` measures `#menu` and sets its position, the same arithmetic as today, as a pure function. utsikt has no `style` or mount hook yet.
- Esc closes the menu and leaves a confirm under it open. Outside clicks are utsikt's.

Known differences until utsikt changes (utsikt#20 and utsikt#21):
- A menu with no enabled item (e.g. "Loading your Bandcamp playlists…") leaves focus on its opener: utsikt has no `tabindex`.
- On desktop, a click on a track list's drag handle (`trackList.js`, which stops propagation) no longer closes an open menu, since utsikt decides "outside" in the bubble phase.

## Done when

- Tests: first enabled item focused; Esc closes only the menu; an outside click closes it; a stale close is ignored when the next menu opens in the same click; `onClose` runs once; focus on the home row before the item runs; a disabled item does nothing; `place` (desktop flip near the bottom, bottom sheet under 600 px).
- `just check`, `just test`, `just lint` pass; budget to the measured size.
- On stage2 (devops): the track menu at desktop and phone width; "more" on another row while a menu is open; the Bandcamp loading menu replaced by the loaded one; the editor opened from the track menu (E) takes keys after the menu closes; Energy and Add-to-playlist menus.
