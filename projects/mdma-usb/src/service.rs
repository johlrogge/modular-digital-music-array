//! What mdma-usb answers: it describes itself and nothing else yet (ADR-039 §13, slice 1a).

use source_protocol::{
    LayerName, SourceDescription, SourceError, SourceName, SourceRequest, SourceResponse,
    DESCRIBE_PROTO,
};

/// What this service answers to `Describe`: the source `usb`, which will write the `recordings`
/// layer. It has no capabilities yet, so only the core requests (Describe, Ping) are allowed.
pub fn description() -> SourceDescription {
    SourceDescription {
        name: SourceName::new("usb").expect("'usb' is a valid source name"),
        version: env!("CARGO_PKG_VERSION").to_string(),
        proto: DESCRIBE_PROTO,
        capabilities: Default::default(),
        writes: [LayerName::Recordings].into(),
        config: None,
    }
}

/// The answer to one raw request. Every request gets one: on a REP socket a message without a
/// reply stalls the gateway until its timeout.
pub fn answer(request: &[u8]) -> SourceResponse {
    let request: SourceRequest = match serde_json::from_slice(request) {
        Ok(request) => request,
        Err(e) => {
            return SourceResponse::Error(SourceError::unsupported(format!(
                "unparseable request: {e}"
            )))
        }
    };
    let description = description();
    if !description.allows(&request) {
        return SourceResponse::Error(SourceError::unsupported(format!("{:?}", request.kind())));
    }
    match request {
        SourceRequest::Ping => SourceResponse::Pong,
        SourceRequest::Describe => SourceResponse::Description(description),
        // Allowed by a capability this service does not have yet.
        other => SourceResponse::Error(SourceError::unsupported(format!("{:?}", other.kind()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use source_protocol::{Capability, LayerName, SourceError, DESCRIBE_PROTO};

    fn ask(request: &SourceRequest) -> SourceResponse {
        answer(&serde_json::to_vec(request).unwrap())
    }

    #[test]
    fn it_describes_itself_as_the_usb_source() {
        let SourceResponse::Description(d) = ask(&SourceRequest::Describe) else {
            panic!("expected a Description");
        };
        assert_eq!(d.name.as_str(), "usb");
        assert_eq!(d.proto, DESCRIBE_PROTO);
        assert_eq!(d.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(d.writes, [LayerName::Recordings].into());
        assert!(d.capabilities.is_empty(), "{:?}", d.capabilities);
        assert!(d.config.is_none());
        assert_eq!(d, description());
    }

    #[test]
    fn it_answers_ping() {
        assert!(matches!(ask(&SourceRequest::Ping), SourceResponse::Pong));
    }

    #[test]
    fn a_request_outside_its_capabilities_is_unsupported() {
        for request in [
            SourceRequest::Sync,
            SourceRequest::GetConfig,
            SourceRequest::ListPlaylists,
        ] {
            assert!(
                matches!(
                    ask(&request),
                    SourceResponse::Error(SourceError::Unsupported { .. })
                ),
                "{request:?}"
            );
        }
        assert!(!description().allows(&SourceRequest::Sync));
        assert!(description().allows_kind(source_protocol::RequestKind::Describe));
        assert!(!description().capabilities.contains(&Capability::Config));
    }

    #[test]
    fn a_request_it_cannot_parse_is_answered_unsupported_not_dropped() {
        for bytes in [&b"not json"[..], br#"{"type":"QuantumFlux","x":1}"#] {
            match answer(bytes) {
                SourceResponse::Error(SourceError::Unsupported { request }) => {
                    assert!(request.starts_with("unparseable request"), "{request}")
                }
                other => panic!("unexpected answer: {other:?}"),
            }
        }
    }
}
