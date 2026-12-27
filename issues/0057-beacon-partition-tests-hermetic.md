---
status: open
roadmap: onboarding
---

# Beacon partition tests depend on the CI runner's disks and hardware

Moved from GitHub #57.
Labels: bug

The `master` run for the v0.25.1 hotfix (40082071377) failed in `test`, so no packages were published, while the same code passed on `hotfix/0.25.1` an hour earlier (40080805649). Failing in `projects/mdma-beacon`: 12 `provisioning::stage2_partition::tests::*` tests, which panic with "Existing partition layout is incompatible with the new layout (NVMe boot partition was added in this version)...", and `provisioning::tests::plan_builds_successfully`, whose `contains("Raspberry Pi")` check fails. The tests, or the code they call, seem to probe the host's block devices or hardware.

Done when the existing-layout and hardware probes are injected, the tests use fakes and are hermetic, and `plan_builds_successfully` asserts against a known fake environment.
