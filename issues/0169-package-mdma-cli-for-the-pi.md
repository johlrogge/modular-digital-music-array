---
status: open
roadmap: cli
---

# Package mdma-cli for the Pi (xbps)

Moved from GitHub #169.
Labels: enhancement

The `mdma` CLI isn't a Void package: on stage2 `/usr/bin/mdma` was a hand-copied 0.42.0 dev build without `recordings`. So the node can't run current CLI commands itself, agents with only ssh can't drive or follow an import, and the on-node CLI drifts behind the services. #248 found the same at 0.66.0 versus 0.67.0.

Done when:

- a `mdma-cli` template in `void-packages/srcpkgs` is built by CI and published at the release version, and included in the console's Update all;
- on the node the CLI talks to the local gateway or IPC with no `--node` needed;
- the hand-copied `/usr/bin/mdma` is replaced on existing nodes, and it is decided whether `just deploy-cli` stays as a dev shortcut;
- RELEASING.md and the template version bumps cover the package.
