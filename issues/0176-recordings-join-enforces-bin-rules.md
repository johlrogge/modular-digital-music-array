---
status: dropped
why: join doesn't exist; the rules are in the ADR-039 amendment, item 9.
---

# Recordings join must enforce the bin rules (ADR-039 amendment item 9)

Moved from GitHub #176.
Labels: enhancement

When joining recordings by hand (ADR-039 §6.3, R5, `JoinedInto`) is built, it must enforce the bin rules Joakim decided on 2026-12-03 (recordings bin amendment, item 9). Nothing enforces them today because `JoinedInto` doesn't exist.

Done when join ships with these, each tested:

- a recording joined into another can't be binned on its own (it is already hidden);
- binning A hides everything joined into A, and purging A purges them too;
- unjoining a binned recording is refused;
- purge counts a take as used while any non-purged recording, joined ones included, holds it.

Closed without doing: join doesn't exist; the rules are in the ADR-039 amendment, item 9.
