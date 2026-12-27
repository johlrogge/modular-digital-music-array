---
status: done
---

# gateway: typed ServiceUnreachable error instead of a message string

Moved from GitHub #100.
Labels: enhancement

When a service is down the gateway answers `GatewayResponse::Error { message: "<service> service unreachable: ..." }` (`components/gateway_client/src/lib.rs`, `projects/mdma-gateway/src/main.rs`). `mdma_client::map_gw_to_lib_error` sees only `Service(String)` and maps it to `ProtocolError::Internal`, so clients can't tell "unreachable" (503) from a real error (502/422) without matching text.

Done when `GatewayResponse::ServiceUnreachable { service, cause }` exists in gateway_protocol and both producers send it, gateway_client surfaces it as `NngClientError::Unreachable`, `map_gw_to_lib_error` maps it to `ClientError::Transport` (so `ResolveError::is_transport()` is true), and the console's classifier needs no special case. A wire change: gateway and clients deploy together.

Closed without doing: polish or refactor, untouched since November.

Done: 38f51fe3 (merged as 60c82930): `NngClientError::ServiceUnreachable`, made in `gateway_client::gateway_error` from the gateway's one `service_unreachable()` constructor.
