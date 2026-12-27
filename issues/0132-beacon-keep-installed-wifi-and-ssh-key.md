---
status: open
roadmap: onboarding
---

# Beacon form: offer to keep the installed Wi-Fi, SSH key and hostname

Moved from GitHub #132.
Labels: enhancement

Re-provisioning stage2 on beacon 0.42.0: the beacon detects the installed Wi-Fi, but the only way to keep it is to leave the fields empty, which reads as "no Wi-Fi". The SSH key field is always empty, so every re-provision means pasting the key again.

Joakim's spec: a radio group "Keep current wifi settings (SSID …)" / "Enter new settings", shown only when the installed system has Wi-Fi settings, with "Keep" the default; the SSID, password and country fields appear only under "Enter new settings". The password is never sent to the browser. SSH keys (read from the installed admin `~/.ssh/authorized_keys` before any wipe, shown with type, comment and fingerprint) and the hostname follow the same pattern, carried over like Wi-Fi: read before partitioning, written in stage 5.

Done when re-provisioning with the form at its defaults keeps the Wi-Fi network, the SSH keys and the hostname, and the plan view lists what is carried over.
