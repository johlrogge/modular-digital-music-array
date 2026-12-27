# Decisions to discuss (2026-12-27 night)

Joakim (Ludwig 1484): go with the recommended options overnight; discuss these after 09:00 CET.

1. **Next work after #290: #237 (recordings play on the node as a held listen).** #262 has S2 (the editor) and S5.10 left. S5.10 needs S2 (the timeline is still DOM), and S2 waits for #250's must-haves (D4). S5.6 (Recordings on utsikt) waits for #237 (your D5: "after #237 if that's soon"). So #237 comes first: it's decided (ADR-065, ADR-064 S5) and it's beta feedback. An architect plans its slices, and I build them in order, without a plan OK from you, under 1484.

2. **The release (Ludwig 1485: "when the console is converted you can prepare a release with #292 and the new console").** I read #292 as #290 (store lossless uploads as uploaded, built and on stage2): #292 (compress later) is your "later" and not built. "Converted" isn't quite true: S2 (editor), S5.10 and S5.6 (Recordings) remain, behind #250 and #237, days away. I prepared 0.68.0 now from develop: every page but Recordings and the editor's timeline is on utsikt, plus #289 (ingest speed) and #290, which your beta tester needs. It stops before `git flow release finish` for your OK. #276's beacon work is held out of develop (0a7e3022), so it isn't in the release.
