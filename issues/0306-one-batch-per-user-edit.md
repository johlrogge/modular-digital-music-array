---
status: open
roadmap: grid-editor
---

# A user edit that both asserts and retracts is two undo steps

Found reviewing #250 C4 (2026-12-28). `write_user_edit` writes its asserts and its retracts with separate stamps, and `note_editor_history` merges states only when the stamps are equal. So an edit that does both leaves an extra state in the editor's history that nobody saw.

Today it shows after a cue revert that also puts a cue back (the user deleted, after adopting, a cue they had set before): the first `u` lands on "still adopted, with the restored cue", and only the second reaches the state before the revert. ADR-059 §6 lists "one mixed ACID batch per `write_user_edit`" as a deferred follow-up that needs a protocol change; ADR-059 §3 records the revert's case.

Done when one user edit is one batch with one stamp, and a test pins that one `u` undoes that revert.
