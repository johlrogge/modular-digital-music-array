---
status: done
---

# mdma-usb: pin mdma-acid, mdma-library and mdma-gateway versions when it writes

Moved from GitHub #161.
Labels: enhancement

ADR-039 §1.1 says mdma-usb depends on `mdma-acid` and `mdma-library` at the version that ships ADR-038 §1 (layer logs). The skeleton has a plain `depends="mdma-library"` and no `mdma-acid`, harmless while it only answers Describe and Ping. From the slice 2 (L1) review: pin mdma-gateway too, because an old gateway re-serialises `LibraryRequest` typed and drops `layer`, turning a layered write into an owned one. Until then nothing sends `layer != Library`.

Done when, in the first slice that writes to the recordings layer, `void-packages/srcpkgs/mdma-usb/template` has `depends="mdma-acid>=X mdma-library>=X mdma-gateway>=X"` at the release that ships L1 (`normalize_deps` passes `>=` through), and verify-packages covers it.

Done: 580a36bc (feat(acid): serve named fact logs alongside the owned log) / void-packages/srcpkgs/mdma-usb/template
