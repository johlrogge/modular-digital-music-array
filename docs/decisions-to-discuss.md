# Decisions to discuss (2026-12-27 night)

Joakim (Ludwig 1484): go with the recommended options overnight; discuss these after 09:00 CET.

1. **Next work after #290: #237 (recordings play on the node as a held listen).** #262 has S2 (the editor) and S5.10 left. S5.10 needs S2 (the timeline is still DOM), and S2 waits for #250's must-haves (D4). S5.6 (Recordings on utsikt) waits for #237 (your D5: "after #237 if that's soon"). So #237 comes first: it's decided (ADR-065, ADR-064 S5) and it's beta feedback. An architect plans its slices, and I build them in order, without a plan OK from you, under 1484.

2. **The release (Ludwig 1485: "when the console is converted you can prepare a release with #292 and the new console").** I read #292 as #290 (store lossless uploads as uploaded, built and on stage2): #292 (compress later) is your "later" and not built. "Converted" isn't quite true: S2 (editor), S5.10 and S5.6 (Recordings) remain, behind #250 and #237, days away. I prepared 0.68.0 now from develop: every page but Recordings and the editor's timeline is on utsikt, plus #289 (ingest speed) and #290, which your beta tester needs. It stops before `git flow release finish` for your OK. #276's beacon work is held out of develop (0a7e3022), so it isn't in the release.

3. **#237's build plan** (`docs/design/237-recordings-on-the-node.md`): four slices (the node plays a recording from the CLI; Play on the node from the console; listen-along follows recordings and the browser player goes; the TUI's title), then #262 S5.6. I took the architect's six recommendations: `NowPlaying` answers `Option<PlayRef>`; `POST /api/preview {recording}`; the raw PlayRef in `ApiPlayer.now`; refuse a part with an unknown length; keep "Play on this device" until slice 3; `RecordingInfo::playable()` as the one rule. Slice 1 deploys playback, audio and the gateway on stage2 (your 1484 covers that).

4. **The console's Chrome minimum is 129, not 125** (ADR-068 said 125, your Ludwig 754). The reviewer found the console's menu CSS uses `position-area` and `position-try-fallbacks`; Chrome 125–128 only know their old names (`inset-area`, renamed in Chrome 129; `position-try-options`, renamed in 128: developer.chrome.com/blog/anchor-syntax-changes), so menus land in the wrong place there. I corrected ADR-068, the changelog and README on release/0.68.0 rather than adding old-name rules (budget). Keeping 125 would mean adding those fallback rules.

5. **#237 hand check for you:** on stage2's Recordings page, press the new Play on a recording, unmuted: it should sound from the node, the bar says "Playing recording · Back to <track>", and at its end your track comes back. Devops checked everything but the browser and the sound.

6. **Your stage2 queue:** 19 entries, the same first ones as before tonight's tests, but "Whale vs. Elephant - Lighthouse" (7b7a203e8575) is in it twice in a row. The tests' restores only used `queue next` for the current track, and the counts matched each time, so I think it was there before; I can't prove it. Worth a glance.

7. **Recordings on utsikt (#262 S5.6) is on stage2.** Changes you'll see: Preset and Level are rows of buttons (utsikt has no `select` yet; an ask to utsikt is drafted in docs/design/262-log.md), the cover is a labelled file field, and the edit form stays open after setting a cover. "Play on this device" is gone (#237 slice 3): listen-along plays recordings now. Worth a look: edit a title, set a cover, export with progress, Play on the node.

8. **#291, corrected: no silence after an update.** After a restart mdma-audio opens the saved speaker at the first track; until then the API says "absent", which only means nothing has played yet (stage2's logs and a new engine test show it). 0.68.0 can be pushed as is. Two choices for you: (a) amend ADR-064 §6 ("the node never returns to a speaker by itself") so the node takes the speaker back when it reappears (it stays muted, nothing turns loud); (b) report "not opened yet" instead of "absent" before the first track, or open the saved speaker at start.
9. **#250's must-haves** gate #262 S2 (the editor, your D4). Nobody has listed them; please name them, and S2 can be designed.
10. **#237** waits only for your hand check (item 5); all four slices are merged and on stage2.

11. **#295 (listen-along preloads the next track) by ear**, on a phone with listen-along on: queue two tracks, seek the playing one to about 30 s before its end; they should join with no gap and in step. Also Skip within the last 20 s (the old track stops at once) and Skip early. A recording's next part now preloads at 20 s instead of 15 s (one rule for both).

12. **CLAUDE.md says "only port 5555 is exposed"**, but ROADMAP.md:35 and the gateway bind 5556 (the event bus) on all interfaces too, by design; the CLI uses it off the node. Should CLAUDE.md say "5555 and 5556"? (I didn't edit CLAUDE.md.)

13. **#293/#294 on hardware need a missing file.** A refused load (the audio source can't open a track) now keeps the playing track with no cut or reload; unit and engine tests prove it, and audio and playback are deployed to stage2. Showing it on stage2 needs one blob under /music renamed for a minute and back (every library track has its blob). OK to do that on stage2 with a track of your choosing? Then #294 closes.
