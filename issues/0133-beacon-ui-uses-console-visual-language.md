---
status: open
roadmap: onboarding
---

# Beacon UI: use the console's colour scheme and visual language

Moved from GitHub #133.
Labels: enhancement

Joakim (2026-11-20): the beacon's pages (form, plan, progress, update) should look like the new console: the same design tokens (colours, accent glows, system fonts, spacing, radii, light and dark behaviour) and the same components where they map (header, fields, buttons, notes, progress and log views), including the keep-or-enter-new radio groups of #132.

Constraints: no second copy of the styles (share the console's tokens or base stylesheet, e.g. through a component both embed); the beacon stays self-contained and offline, and small, since it serves from SD.

Done when the beacon's pages use the shared tokens and components, and no style is duplicated between beacon and console.
