---
status: open
roadmap: updates
---

# Console: POST /update-all doesn't answer before the console restarts itself

Moved from GitHub #217.
Labels: bug

Updating prod from 0.59.2 to 0.60.0 (2026-12-11) succeeded (9 packages, all services healthy), but `POST /update-all` didn't return its documented 202 within 30 s; a raw HTTP caller got a timeout or a dropped connection. The page recovers because it polls `/api/update-status`. Likely the response isn't flushed before mdma-console's INSTALL restarts the console mid-request.

Done when `/update-all` answers 202 at once, before xbps touches mdma-console, so every client (page, CLI, script) gets a clean acknowledgement and then polls `/api/update-status`.
