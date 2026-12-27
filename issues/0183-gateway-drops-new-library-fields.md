---
status: done
---

# Gateway drops new library response fields until redeployed

Moved from GitHub #183.

In the stage2 rehearsal of the cover migration (#173, S2b, 2026-12-05), the library and console were updated but every `cover_url` stayed the legacy `/cover/<track-hash>`. The 0.49.0 gateway decodes library answers into its own copy of `LibraryResponse` and encodes them again, dropping the new `TrackInfo.cover` field. Redeploying the gateway fixed it. So every additive field silently disappears behind an older gateway, the gateway must ship in lock-step with the library, and nothing enforces that. The #182 `reply_within` budget is affected the same way.

Options: the gateway relays service responses as opaque bytes or JSON values, as it already does for source payloads (ADR-039 §14), removing the coupling; or packaging pins `mdma-gateway` to the library version.

Done when a library response field added in a release reaches clients through the gateway without depending on deploy order.

Done: d31c9248 (feat(library): track bin with purge, and mdma bin across kinds) / void-packages/srcpkgs/mdma-library/template:9 (`mdma-gateway>=${version}`)
