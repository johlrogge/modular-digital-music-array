---
status: dropped
why: polish of the CLI view; the console is the listening app.
---

# Test mdma view end to end, from stdin to render

Moved from GitHub #8.

`handle_view` is only unit-tested in pieces. Nothing runs stdin, library lookup and render together, so stdin parsing, lookup order and partial lookup failures can regress unseen.

Done when a behaviour test (GitHub planned it under `projects/bdd/features/cli/`) pipes lines into `mdma view` and checks the rendered output, including a line whose lookup fails.

Closed without doing: polish of the CLI view; the console is the listening app.
