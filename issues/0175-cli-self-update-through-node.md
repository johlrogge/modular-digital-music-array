---
status: done
---

# CLI self-update through the node (version-matched)

Moved from GitHub #175.
Labels: enhancement

Joakim's idea (2026-12-03): the CLI asks its node for a newer CLI, the node fetches it from the GitHub release and serves it, and the CLI replaces itself. Proposed design:

- Match the node's installed version, not the latest release, since they share protocol types. Every call compares versions and prints one line on a mismatch ("node is X, this mdma is Y: run `mdma self-update`").
- Node: fetch `mdma-<os>-<arch>.tar.gz` and `SHA256SUMS` for v<version>, verify, cache, serve through a console route (Range/ETag, reusing serve_file_download); offline gives a clear error.
- CLI `mdma self-update`: download with resume (`download_to`), verify again, write next to `current_exe()` and rename atomically; a non-writable directory prints the install-script command instead; `--check` only reports.
- Joakim's requirement: a Mac gets the macOS build, never the node's own. The CLI sends a typed `CliPlatform` from its compile-time target; the node maps it to its asset and refuses ("no mdma build for <platform> in v<version>") rather than fall back. The CLI also checks the extracted binary's format (Mach-O arm64, ELF x86_64) before replacing itself.
- Trust: start with SHA256SUMS over HTTPS (signing with minisign later). Overlaps #169.

Done when tests cover version comparison and the warning, a fake release server (hash mismatch refused), each platform mapping to its own asset, unknown platforms refused, the wrong binary format refused, replace in a temp dir, the non-writable hint, and a resumed download.

Done: dd2c78d2 (mdma self-update).
