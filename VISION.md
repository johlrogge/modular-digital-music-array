# VISION

## North Star

Move the music experience from phone to a dedicated "music thing" in the living room.

## Success Criteria

Professional music playback without being tied to equipment, enabling socializing during parties while maintaining quality.

## Philosophy / Values

### Test on Real Hardware First

Never assume chroot/QEMU behavior matches actual hardware. Real deployment on Raspberry Pi 5 reveals issues that virtual environments hide: service startup timing, package dependencies, network behavior, actual performance.

Rapid iteration on live hardware > perfect automation before validation.

### Prove Before Polish

Get the minimal viable implementation working on real hardware before pursuing golden images, automation, perfect UI, or advanced features. You can't optimize what doesn't work.

### A Console for Listening

The web console is a home listening app for casual listeners, dark by default. The focus is a music player: there is no DJ console for now, though DJ features stay possible as options later, such as an A&H K3 controller for manual mixing. The node has no screen of its own; an optional HDMI screen (for instance a Pro DJ Link view of the CDJs, #232) may come later. The MDMA 101 remote is meant to be the main control. It doesn't exist yet. The leading idea is a Pico RP2040 built with Embassy (an ESP32-C3 was the other candidate); ADR-023 describes the panel protocol and is still Proposed.

### MDMA Is the Master

MDMA becomes the master of the DJ library, which makes rekordbox unnecessary. The CDJ sticks come from MDMA. The end goal is a virtual CDJ on Pro DJ Link.

### Keep What the Source Has

Lossy stays lossy. Every round trip keeps grids, cues and keys.

### The User's Work Is Kept

What the user made (recordings, edits, playlists, grids) is never purged by itself.

### Not Now

An MDMA node on a microcontroller, a pure-Rust replacement for NNG, and several queues at a party. Don't build for them yet.

### Biases

- Features that enable real-world testing
- Work that compounds (immutable facts enable future evolution)
- Real hardware validation over simulated environments
- Minimum viable implementations over perfect solutions
