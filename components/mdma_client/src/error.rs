//! Error mapping helpers between gateway and service-specific error types

use library_ipc_client::{ClientError, ProtocolError};
use nng_transport::ConnectionError;

use crate::version::{NodeAge, Version};

/// The text shown when a node rejects a request it does not understand; `client`
/// names the program that sent it (e.g. "CLI").
pub fn upgrade_node_text(client: &str) -> String {
    format!(
        "The node did not understand this request; it may be older than this {client} \
         — upgrade the node."
    )
}

/// The one line that says a node is newer than the client; `client` names the program
/// (e.g. "CLI"), `own` is its version.
pub fn newer_node_text(client: &str, host: &str, node: Version, own: &str) -> String {
    format!("node {host} is {node}, this {client} is {own} — run `mdma self-update`")
}

/// The text for an answer from the node that the client could not decode, when the
/// node may be newer than the client: it is known to be, or its version is unknown.
/// `None` when `err` is not a decode failure, or the node is known not to be newer
/// (then the failure is something else and its own text is the truth). Wording as in
/// [`upgrade_node_text`], the opposite case.
pub fn unreadable_answer_text(err: &ClientError, client: &str, age: NodeAge) -> Option<String> {
    let undecodable = matches!(
        err,
        ClientError::Transport(nng_transport::NngClientError::Serialization(_))
    );
    (undecodable && age != NodeAge::NotNewer).then(|| {
        format!(
            "The node's answer could not be understood; it may be newer than this {client} \
             — run `mdma self-update`."
        )
    })
}

/// Why connecting to `what` failed, as one layer: `Failed to connect to
/// <what> at <address>: <OS error>` for a failed dial, else `Failed to connect
/// to <what>: <error>`.
pub fn connect_failure(what: &str, err: &ConnectionError) -> String {
    match err {
        ConnectionError::Dial { address, cause } => {
            format!("Failed to connect to {what} at {address}: {cause}")
        }
        other => connect_failure_text(what, other),
    }
}

/// `Failed to connect to <what>: <err>`, for a failure without a dialed address.
pub fn connect_failure_text(what: &str, err: &dyn std::fmt::Display) -> String {
    format!("Failed to connect to {what}: {err}")
}

/// How a source is named in messages: `source 'bandcamp'`.
pub fn source_label(name: &str) -> String {
    format!("source '{name}'")
}

/// The text for a failed playback command: its own words, except a node that did not
/// understand the command (an old gateway answers `Invalid request: ...`, an old playback
/// `invalid command: ...`), which is told to upgrade ([`upgrade_node_text`], ADR-016 §5).
pub fn playback_error_text(err: &gateway_client::ClientError, client: &str) -> String {
    match err {
        nng_transport::NngClientError::Service(msg)
        | nng_transport::NngClientError::Refused(msg)
            if gateway_client::is_unsupported_request(msg) =>
        {
            upgrade_node_text(client)
        }
        other => other.to_string(),
    }
}

/// Map gateway client errors to library client errors.
///
/// Gateway errors are the same underlying type as media client errors
/// (`NngClientError`), but library client errors have an extra `Protocol`
/// variant. An "unsupported request" `Service` message (an old gateway
/// rejecting a request it cannot parse) becomes `Protocol::InvalidRequest`,
/// the same as a library that rejects it with
/// `LibraryResponse::Error(ProtocolError::InvalidRequest)`; other `Service` messages become
/// `Protocol::Internal`.
pub fn map_gw_to_lib_error(e: gateway_client::ClientError) -> ClientError {
    match e {
        nng_transport::NngClientError::Service(msg)
            if gateway_client::is_unsupported_request(&msg) =>
        {
            ClientError::Protocol(ProtocolError::InvalidRequest { message: msg })
        }
        nng_transport::NngClientError::Service(msg) => {
            ClientError::Protocol(ProtocolError::Internal { message: msg })
        }
        other => ClientError::Transport(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nng_transport::NngClientError;

    fn refused_at(address: &str) -> ConnectionError {
        ConnectionError::Dial {
            address: address.to_string(),
            cause: nng::Error::ConnectionRefused,
        }
    }

    fn undecodable() -> ClientError {
        serde_json::from_str::<u32>("{").unwrap_err().into()
    }

    #[test]
    fn the_newer_node_line_names_both_versions_and_the_remedy() {
        let node = "0.60.0".parse().unwrap();
        assert_eq!(
            newer_node_text("CLI", "mdma-909.local", node, "0.59.2"),
            "node mdma-909.local is 0.60.0, this CLI is 0.59.2 — run `mdma self-update`"
        );
    }

    #[test]
    fn an_undecodable_answer_from_a_newer_or_unknown_node_says_to_update() {
        let newer = NodeAge::Newer("0.60.0".parse().unwrap());
        for age in [newer, NodeAge::Unknown] {
            assert_eq!(
                unreadable_answer_text(&undecodable(), "CLI", age).as_deref(),
                Some(
                    "The node's answer could not be understood; it may be newer than this CLI \
                     — run `mdma self-update`."
                )
            );
        }
    }

    #[test]
    fn an_undecodable_answer_from_a_node_that_is_not_newer_keeps_its_own_text() {
        assert_eq!(
            unreadable_answer_text(&undecodable(), "CLI", NodeAge::NotNewer),
            None
        );
    }

    #[test]
    fn other_failures_are_not_unreadable_answers() {
        let timeout = ClientError::from(nng::Error::TimedOut);
        assert_eq!(
            unreadable_answer_text(&timeout, "CLI", NodeAge::Unknown),
            None
        );
    }

    #[test]
    fn connect_failure_names_what_and_where_once() {
        assert_eq!(
            connect_failure("library", &refused_at("tcp://10.0.0.2:5555")),
            "Failed to connect to library at tcp://10.0.0.2:5555: Connection refused"
        );
    }

    #[test]
    fn connect_failure_without_an_address_keeps_the_cause() {
        assert_eq!(
            connect_failure(
                "library",
                &ConnectionError::DnsResolution("no host".to_string())
            ),
            "Failed to connect to library: DNS resolution failed: no host"
        );
    }

    #[test]
    fn old_gateway_rejection_is_unsupported_request() {
        let e = NngClientError::Service(
            "Invalid request: unknown variant `ListMarked`, expected one of".to_string(),
        );
        assert!(map_gw_to_lib_error(e).is_unsupported_request());
    }

    #[test]
    fn a_node_that_does_not_know_a_playback_command_is_told_to_upgrade() {
        for e in [
            NngClientError::Service("Invalid request: unknown variant `queue_insert`".into()),
            NngClientError::Refused("invalid command: unknown variant `queue_insert`".into()),
        ] {
            assert_eq!(playback_error_text(&e, "CLI"), upgrade_node_text("CLI"));
        }
        let other = NngClientError::Refused("Previewing: go back first".into());
        assert_eq!(playback_error_text(&other, "CLI"), other.to_string());
    }

    #[test]
    fn other_service_message_is_not_unsupported_request() {
        let e = NngClientError::Service("library service unreachable".to_string());
        let mapped = map_gw_to_lib_error(e);
        assert!(!mapped.is_unsupported_request());
        assert!(matches!(
            mapped,
            ClientError::Protocol(ProtocolError::Internal { .. })
        ));
    }
}
