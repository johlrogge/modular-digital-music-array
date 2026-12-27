---
status: open
roadmap: security
---

# Console: manage admin SSH keys (add, revoke) with key-holder approval

Moved from GitHub #188.

Joakim (2026-12-05): revoke and add admin SSH keys from the console, with adding verified by an existing key. Admin has passwordless sudo and the console has no login, so a plain "add key" form would hand the node to anyone on the LAN.

Decided (Joakim, 2026-12-05):

- List (open): type, fingerprint and comment from admin's authorized_keys; never the key material, never a download.
- Add: a signed challenge. The console shows a one-time challenge (nonce, node id, the new key's fingerprint, expiry); the approver signs it with an existing key (`ssh-keygen -Y sign -n mdma-keys -f ~/.ssh/id_ed25519`) and pastes the signature, and the node checks it with `ssh-keygen -Y verify` against allowed signers built from authorized_keys. No secret passes through the console. The console also shows the step-by-step ssh commands to add the key by hand. No invite code for now.
- Revoke: signed the same way, or over SSH; the last key can't be removed, and removing the approving key asks for confirmation.
- Every add and revoke is logged with fingerprints and the approving key.
- The CLI does the same over SSH (`mdma admin keys list|add|revoke`), the session itself being the authorization.
- One validator for every write: the beacon's strict key parsing (allowed key types only, base64 key, no options, no control characters).

Done when keys can be listed, added and revoked this way from the console and the CLI. Related: #185, #190.
