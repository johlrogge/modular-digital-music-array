---
status: dropped
why: folded into #207.
---

# mdma-cli: hicli follow-ups and error wording

Moved from GitHub #253.
Labels: enhancement

mdma-cli is on hicli 0.7.0 (ADR-015). Wording changes need Joakim's approval, and every help-text change is recaptured with the help harness.

- hicli: upgrade to 0.8.0 (an options-only `#[group(args = T)]` becomes the group's options, which changes behaviour); respell `impl_arg!` and hand-written `impl Arg` newtypes to benefit from hicli 0.6's fix for johlrogge/hicli#26 (parse errors naming the flag); with hicli 0.7, let `Globals` (`ctx.rs`) drop bpaf, keeping MDMA_NODE handling manual (flag versus env, empty means unset).
- Error wording: "Protocol error:" leaks in library commands and warnings (give `ProtocolError` one text); four "needs a remote node" texts; "Nothing playing" versus "Nothing is currently playing"; four "no X on stdin" texts.
- Code: split `output.rs` into `failure.rs` and move `ctx.rs`'s connect builders there; rename `resolve_tracks_or_abort`; `source check-updates` exits 1 on errors; context on bare `io::Error` `?` in `transfer.rs`; a help page per source.

Gaps found in hicli become hicli issues. Done when each point is done.

Closed without doing: folded into #207.
