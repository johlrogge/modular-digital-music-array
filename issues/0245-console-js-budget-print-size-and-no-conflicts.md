---
status: open
roadmap: development-workflow
---

# [kamprex] Console JS budget: print the measured size, and stop merge conflicts on JS_BUDGET_GZ

Moved from GitHub #245.
Labels: enhancement

Part of project kamprex, cutting the token spend of agent workflows. On 2026-12-19/20 almost every console branch raised `JS_BUDGET_GZ` in `projects/mdma-console/src/assets.rs`, and each merge of develop then cost a conflict on the budget comment lines, an extra minion run to measure the combined size (the test prints it only on failure), and an extra 40-60 minute coverage gate.

Ideas, one or more:

- `size_budgets_hold` always prints the measured JS and CSS gzip sizes;
- the budget and its history move to a data file (e.g. `quality/js-budget.toml`), one line per raise, so merges append rather than conflict, still raised on purpose to the measured size;
- a quick `just console-js-size` recipe measures without the full cargo test.

Done when a raise no longer conflicts on merge and the size is known without a failing run.
