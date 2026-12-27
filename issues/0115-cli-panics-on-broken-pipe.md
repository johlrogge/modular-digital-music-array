---
status: done
---

# mdma CLI panics with "Broken pipe" when output is piped to head

Moved from GitHub #115.
Labels: bug

`sudo mdma queue list | head` on prod (0.39.1) prints a Rust broken-pipe panic on stderr when `head` closes the pipe. The output itself is correct.

Done when a `BrokenPipe` on stdout ends the CLI quietly (exit 0, or 141 like other Unix tools) instead of panicking in `println!`, and stdout stays clean. If the writes go through hicli's output layer, the fix may belong there; then write the hicli issue text for the operator as well.

Done: db004b3b (fix(cli): restore default SIGPIPE so closed pipes end mdma quietly instead of panicking) / projects/mdma-cli/src/main.rs (moved to bases/cli/src/lib.rs by 70e9b0fb)
