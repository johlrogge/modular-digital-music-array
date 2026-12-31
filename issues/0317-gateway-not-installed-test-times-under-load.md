---
status: open
roadmap: reliability
---

# A gateway test fails on wall-clock time under load

`projects/mdma-gateway/src/main.rs` `a_request_to_a_source_without_a_socket_is_answered_not_installed_at_once` asserts `started.elapsed() < BACKEND_SEND_TIMEOUT` (1 s). It failed once in the hotfix 0.69.2 gate (2026-12-31) with the machine at a load average of about 17, then passed when run again. The hotfix doesn't touch the gateway.

The test is flaky: it measures wall-clock time to prove "at once". Done when it proves the same thing deterministically, for instance that no backend send was attempted (an injected clock or a counter), never by widening the bound or retrying.
