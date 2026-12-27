---
status: open
roadmap: development-workflow
---

# The deploy guard `check-host.sh` has no tests

`scripts/deploy/check-host.sh` stops every deploy recipe from reaching production without `--production`, but nothing tests it (found in the review of `feature/upnext-measure-address`, 2026-12-25; `node-address.sh`, which it calls, has tests since then).

- Test it with a stub ssh, like `scripts/deploy/node-address.test.ts`: production's name refused; an alias whose HostName is `mdma-johlyroger.local` refused; mixed case, a trailing dot and a missing `.local` refused; stage2 allowed; a leading `-` refused; `--production` lets production through.
- A gap, older than that branch: an alias whose HostName is production's IP address, not its name, is not recognised as production. Decide how the guard knows production's address (for example, ask the node its hostname over ssh, as the deploy recipes already run `hostname`).

Done when the tests run in CI and `ci-simulate`, and the IP gap is closed or decided.
