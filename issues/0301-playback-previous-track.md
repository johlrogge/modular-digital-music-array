---
status: open
roadmap: listening
---

# Playback can't go back to the previous track

Found building #300 (2026-12-28): Joakim decided Previous goes to the previous track within the first 3 s of a track (Ludwig 1554), but `media_protocol`'s `Command` has no Previous and playback keeps no list of what played earlier in the session. Replaying the newest Recently played item through `QueueNow` from the console would race, log a new play, and not cover recordings. Until then the console's Previous restarts the track past 3 s and, within 3 s, says "No previous track yet: playback can't go back a track".

Done when playback has one atomic Previous command that loads the previous item (track or recording) and puts the current one back at the head of Up next, the console's Previous uses it within the first 3 s, and it is tested in memory and shown on stage2.
