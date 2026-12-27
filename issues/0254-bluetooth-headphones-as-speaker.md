---
status: open
roadmap: listening
---

# Bluetooth headphones as a node speaker

Moved from GitHub #254.
Labels: enhancement

Let Bluetooth headphones be paired with the Pi and chosen as an output, like any other node speaker, with no special cue model.

- If they drop out: pause, keep the position and tell the UI; never fall back to the speakers silently (ADR-064).
- The Pi shares one radio between Wi-Fi and Bluetooth: check the impact on Wi-Fi.
- Packaging on Void: bluez and wireplumber.
- Start with a spike on stage2, when Joakim says so.

Related: #237, #126 (say when the configured output isn't connected), ADR-064, ADR-065. Done when headphones can be chosen in Settings > Speakers and a dropout behaves as above.
