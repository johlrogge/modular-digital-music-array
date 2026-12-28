---
status: open
roadmap: cli
---

# `mdma subscribe --topic=acid/` printed nothing while the console heard Facts

Seen on stage2 (2026-12-28, testing #285): during an ingest the console's SSE carried `FactsAsserted` events from the gateway's publisher (`tcp://127.0.0.1:5556`, topic `acid/`), but `mdma subscribe --topic=acid/` on the Pi printed nothing. Not investigated: it may be the topic syntax, the address the CLI derives on the node, or a real gap.

Done when `mdma subscribe --topic=acid/` on a node prints the Facts events of an ingest, or the CLI says why it can't (a wrong topic or address is reported, never silent).
