---
status: dropped
why: every environment declares ffmpeg.
---

# audio_decoder build.rs leaves WAV bytes in .flac fixtures when ffmpeg is missing

Moved from GitHub #40.
Labels: bug

`components/audio_decoder/build.rs` converts WAV fixtures to FLAC with ffmpeg. Without ffmpeg on PATH it only warns, and leaves WAV bytes in files named `.flac` (build.rs around lines 143-166). `audio_metadata`'s `extract_pictures_*` tests then fail with `File missing "fLaC" stream marker`, far from the cause. It happened on 2026-06-11 when ffmpeg briefly left the CI shell; ffmpeg is now in `nix/ci-base.nix`.

Done when build.rs fails the build if ffmpeg is missing (the recommended option, since every environment that builds declares ffmpeg).

Closed without doing: every environment declares ffmpeg.
