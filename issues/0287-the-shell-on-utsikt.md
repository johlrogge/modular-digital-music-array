---
status: open
roadmap: console-utsikt
---

# The console's shell on utsikt: player bar, full player, rail

The player bar, the full player and the rail links are server HTML (`templates/app.html`) that JS paints by id (player.js, listen.js, rail.js). #262's done-when (no page builds its DOM with `core.js` `h()`) doesn't cover them, by Joakim's decision (Ludwig 1421, D2), because a regression in the transport costs more than the move gains.

Done when there is a design and a decision for moving them onto utsikt, or a decision to leave them. Not scheduled.
