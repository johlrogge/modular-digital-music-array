---
status: open
needs: [188]
roadmap: security
---

# Console: set or change the admin's local console password

Moved from GitHub #190.

The beacon got an optional local console password for admin (feature/beacon-console-password), so the serial getty on ttyAMA10 (#186) can be used when SSH is down. Follow-up: set or change it from the console, for nodes provisioned without one or when it is forgotten.

Done when:

- a change is approved the same way as SSH key management (#188): a signed challenge from an existing key, or done over SSH (`mdma admin password` / `passwd`), with the SSH commands shown as an alternative;
- the password is never logged or shown back, and only stored as a SHA-512 or yescrypt hash in /etc/shadow;
- SSH stays key-only (`PasswordAuthentication no`).
