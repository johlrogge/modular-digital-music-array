---
status: dropped
why: harmless by its own text or has a workaround; untouched.
---

# mdma CLI: add `mdma source describe` for DescribeSources

Moved from GitHub #144.
Labels: enhancement

ADR-038 §6.5 added `GatewayRequest::DescribeSources`, but the CLI has no command for it; checking it on stage2 needed a throwaway Python NNG client.

Done when:

- `mdma source describe [<name>]` lists each source as described or undescribed (with the cause), and for described ones shows version, proto, capabilities, the layer it writes, and the config field names and kinds;
- `gateway_client::describe_sources()` exists, shared with the console's sources API, and maps an old gateway's "Invalid request" to "every source undescribed" (§6.5.8);
- it follows hicli's conventions (QUICKREF.md).

Closed without doing: harmless by its own text or has a workaround; untouched.
