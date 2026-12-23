---
status: done
needs: [271]
---

# Menus on utsikt's overlay stack

Part of #262 (the console's web UI on utsikt), slice S3b of ADR-068 §7, on the overlay layer from #271. `openMenu`/`closeMenu` in `core.js` keep their signatures and dispatch into `overlays.ts`; `#menu-scrim` and `#menu` leave `templates/app.html`, drawn by the App with the same ids.

- Order on a choice stays: focus back to the home row, then `onClose`, then the item's function.
- Placement: by CSS anchor positioning (`anchor-name` on the opener from state, `position-anchor` and `position-area` on `#menu`), no measuring in JS: Joakim raised the browser minimum to Chrome 125, Safari 26, Firefox 147 (Ludwig question 754, ADR-068 Consequences). Below or above the opener, whichever has more room (`position-try-order: most-block-size`), with `max-height` held to that room so a tall menu scrolls inside and never covers its opener. `position-try-order` is in Firefox 148, not 147: on Firefox 147 a menu too tall for either side may still cover its opener, as it did before this change. Under 600 px the menu stays a bottom sheet.
- Re-anchoring: a redraw that replaces the opener while its menu is open (the Up next panel is drawn anew on every player, queue, tracks and notation event) moves the anchor class to its replacement, the redrawn row's more button (marked `aria-haspopup="menu"`; the heart and preview buttons share its classes) or the row itself, found the way the focus finds its home row (`lists.js` `anchorIn`); with nothing in its place the menu closes (`onClose` once). The layer watches the page with a MutationObserver only while an anchored menu is open.
- Esc closes the menu and leaves a confirm under it open. A confirm asked while a menu is open takes the menu's place. Outside clicks are utsikt's.

The two differences once expected until utsikt changed (utsikt#20 and utsikt#21) are gone with utsikt v0.11.0:
- A menu with no enabled item (e.g. "Loading your Bandcamp playlists…") takes the focus itself: `tabindex="-1"` on the menu.
- A click outside the menu closes it even when the page stops the click (a track list's drag handle, `trackList.js`): utsikt judges "outside" when the click begins.

## Done when

- Tests: first enabled item focused; Esc closes only the menu; an outside click closes it; a stale close is ignored when the next menu opens in the same click; `onClose` runs once; focus on the home row before the item runs; a disabled item does nothing; the opener gets the anchor class while its menu is open, and loses it when it closes; a replaced opener's replacement gets it, and a menu whose opener is gone closes.
- `just check`, `just test`, `just lint` pass; budget to the measured size.
- On stage2 (devops): the track menu at desktop and phone width; "more" on another row while a menu is open; the Bandcamp loading menu replaced by the loaded one; the editor opened from the track menu (E) takes keys after the menu closes; Energy and Add-to-playlist menus.

## Checked

On stage2 by devops, 2026-12-23: the branch at 41cbc5f4, and before it the first round at ad824b6c. No console errors.

- The track menu at 1280×800 opens below or above its button, whichever has more room, never over it, and scrolls inside.
- At phone width it is a bottom sheet.
- "More" on another row while a menu is open opens that row's menu.
- An outside click closes the menu, a click on a drag handle included.
- Energy and Add to playlist menus; the Bandcamp loading menu is replaced by the loaded one.
- The editor opened from the track menu takes its keys.
- An Up next row redrawn by a reorder re-anchors its open menu; a removed row closes it.
