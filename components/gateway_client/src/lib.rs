//! Gateway Client
//!
//! NNG client for connecting to the API gateway.
//! Provides typed facades for library, playback, and source services.

pub use acid_protocol::{AcidRequest, AcidResponse};
pub use admin_ipc_protocol::{AdminRequest, AdminResponse};
use gateway_protocol::is_service_unreachable;
pub use gateway_protocol::{
    is_unsupported_request, GatewayRequest, GatewayResponse, NodeIdentity, RawSourceEntry,
    ReplyBudget, SourceEntry, SourceName, UndescribedCause, MAX_SOURCE_REPLY,
};
pub use library_ipc_protocol::{LibraryRequest, LibraryResponse};
pub use media_protocol::{Command, Response};
pub use source_protocol::{SourceRequest, SourceResponse};
use std::time::Duration;

/// What a client adds to a stated budget while waiting: the gateway's own time to
/// send the reply back (its frontend send timeout is 5s).
const GATEWAY_REPLY_SLACK: Duration = Duration::from_secs(5);

/// Errors that can occur when communicating through the gateway.
///
/// This is an alias for [`nng_transport::NngClientError`]. The `Service` variant
/// carries gateway-level error messages.
pub type ClientError = nng_transport::NngClientError;

/// Errors from [`GatewayClient::identify`].
#[derive(Debug, thiserror::Error)]
pub enum IdentifyError {
    /// The gateway is too old to understand the identify request.
    #[error("gateway does not support identify: {0}")]
    Unsupported(String),
    /// Transport failure or any other error.
    #[error(transparent)]
    Client(#[from] ClientError),
}

/// The error of a gateway's `Error` answer: a service it could not reach for now is a transport
/// failure (`ServiceUnreachable`, ADR-026's known gap closed without a wire change), anything else
/// the gateway's own error (`Service`). The one place a gateway's words are read for this.
pub fn gateway_error(message: String) -> ClientError {
    if is_service_unreachable(&message) {
        ClientError::ServiceUnreachable(message)
    } else {
        ClientError::Service(message)
    }
}

/// Map a gateway response to an identity result.
fn identity_from_response(response: GatewayResponse) -> Result<NodeIdentity, IdentifyError> {
    match response {
        GatewayResponse::Identity { identity } => Ok(identity),
        GatewayResponse::Error { message } if is_unsupported_request(&message) => {
            Err(IdentifyError::Unsupported(message))
        }
        GatewayResponse::Error { message } => Err(gateway_error(message).into()),
        _ => Err(ClientError::Service("Unexpected response type for identify".to_string()).into()),
    }
}

/// Errors from [`GatewayClient::source_request`].
#[derive(Debug, thiserror::Error)]
pub enum SourceRequestError {
    /// The gateway has no socket for the source: it is not installed (or has
    /// stopped). Typed, so a caller can tell "absent" from "broken".
    #[error("source '{0}' is not installed")]
    NotInstalled(SourceName),
    /// Transport failure or any other error.
    #[error(transparent)]
    Client(#[from] ClientError),
}

/// Map a gateway response to a source request's result. A source without a
/// socket is `SourceRequestError::NotInstalled`, not a generic service error.
///
/// The gateway relays the source's reply as it came; this client reads it as a
/// `SourceResponse` of its own build.
fn source_response_from(response: GatewayResponse) -> Result<SourceResponse, SourceRequestError> {
    match response {
        GatewayResponse::Source { response, .. } => serde_json::from_value(response)
            .map_err(|e| SourceRequestError::Client(ClientError::from(e))),
        GatewayResponse::SourceNotInstalled { name } => Err(SourceRequestError::NotInstalled(name)),
        GatewayResponse::Error { message } => Err(gateway_error(message).into()),
        _ => Err(
            ClientError::Service("Unexpected response type for source request".to_string()).into(),
        ),
    }
}

/// What a gateway made of `DescribeSources`.
#[derive(Debug, PartialEq)]
enum Described {
    Entries(Vec<SourceEntry>),
    /// The gateway predates `DescribeSources` (ADR-038 §6.5.8): it answered
    /// `Invalid request`, or something this client cannot read.
    GatewayTooOld,
}

/// Map the gateway's reply to `DescribeSources`. Only a gateway that does not
/// understand the request is `GatewayTooOld`; a transport failure is an error.
fn described_from(reply: Result<GatewayResponse, ClientError>) -> Result<Described, ClientError> {
    match reply {
        Ok(GatewayResponse::SourceEntries { entries }) => Ok(Described::Entries(
            entries
                .into_iter()
                .filter_map(RawSourceEntry::read)
                .collect(),
        )),
        Ok(GatewayResponse::Error { message }) if is_unsupported_request(&message) => {
            Ok(Described::GatewayTooOld)
        }
        Ok(GatewayResponse::Error { message }) => Err(gateway_error(message)),
        Ok(_) => Err(ClientError::Service(
            "Unexpected response type for describe_sources".to_string(),
        )),
        Err(ClientError::Serialization(_)) => Ok(Described::GatewayTooOld),
        Err(e) => Err(e),
    }
}

/// Every source of an old gateway, undescribed: it cannot say what any of them
/// is, and the client never guesses (ADR-038 §6.5.8).
fn too_old_entries(names: Vec<SourceName>) -> Vec<SourceEntry> {
    names
        .into_iter()
        .map(|name| SourceEntry::Undescribed {
            name,
            cause: UndescribedCause::GatewayTooOld,
        })
        .collect()
}

/// Client for connecting to the API gateway. A clone shares the socket.
#[derive(Clone)]
pub struct GatewayClient {
    socket: nng_transport::SharedSocket,
    /// The reply budget this client states with every source request, when it was
    /// connected with a request timeout of its own.
    source_budget: Option<Duration>,
}

impl GatewayClient {
    /// Connect to the gateway at the given address.
    ///
    /// Supports both IPC and TCP addresses.
    pub fn connect(address: &str) -> Result<Self, ClientError> {
        let socket = nng_transport::SharedSocket::connect(address)?;
        Ok(Self {
            socket,
            source_budget: None,
        })
    }

    /// Connect as [`GatewayClient::connect`] does (the dial waits, so an unreachable gateway
    /// fails here at once), but let a reply take `request_timeout` instead of the default.
    /// For a request that is slow by nature, like a write the node answers after its own work.
    ///
    /// A source request then states `request_timeout` to the gateway as its budget (see
    /// [`GatewayClient::source_request_within`]), so the gateway's own wait does not cut it off.
    pub fn connect_with_request_timeout(
        address: &str,
        request_timeout: std::time::Duration,
    ) -> Result<Self, ClientError> {
        let socket =
            nng_transport::SharedSocket::connect_with_request_timeout(address, request_timeout)?;
        Ok(Self {
            socket,
            source_budget: Some(request_timeout),
        })
    }

    /// Whether `other` is a clone of this client, on the same connection.
    pub fn is_same_connection(&self, other: &Self) -> bool {
        self.socket.is_same_socket(&other.socket)
    }

    /// Why a request found the node unreachable since this was last asked, if one
    /// did; see [`nng_transport::SharedSocket::take_unreachable`].
    pub fn take_unreachable(&self) -> Option<String> {
        self.socket.take_unreachable()
    }

    /// Connect without waiting, with every request bounded by `timeout`.
    ///
    /// For probing whether a gateway answers: an unreachable address surfaces
    /// as a timeout on the first request rather than blocking here.
    pub fn connect_with_timeout(
        address: &str,
        timeout: std::time::Duration,
    ) -> Result<Self, ClientError> {
        let socket = nng_transport::SharedSocket::connect_with_timeout(address, timeout)?;
        Ok(Self {
            socket,
            source_budget: None,
        })
    }

    /// Send a raw gateway request and receive a response.
    fn request(&self, request: &GatewayRequest) -> Result<GatewayResponse, ClientError> {
        self.socket.request_response(request)
    }

    // =========================================================================
    // Library facade
    // =========================================================================

    /// Send a library request through the gateway.
    pub fn library_request(&self, req: &LibraryRequest) -> Result<LibraryResponse, ClientError> {
        let envelope = GatewayRequest::Library {
            request: req.clone(),
        };
        match self.request(&envelope)? {
            GatewayResponse::Library { response } => Ok(response),
            GatewayResponse::Error { message } => Err(gateway_error(message)),
            _ => Err(ClientError::Service(
                "Unexpected response type for library request".to_string(),
            )),
        }
    }

    // =========================================================================
    // Playback facade
    // =========================================================================

    /// Send a playback command through the gateway.
    pub fn playback_command(&self, cmd: &Command) -> Result<Response, ClientError> {
        let envelope = GatewayRequest::Playback {
            request: cmd.clone(),
        };
        match self.request(&envelope)? {
            GatewayResponse::Playback { response } => Ok(response),
            GatewayResponse::Error { message } => Err(gateway_error(message)),
            _ => Err(ClientError::Service(
                "Unexpected response type for playback request".to_string(),
            )),
        }
    }

    // =========================================================================
    // Source facade
    // =========================================================================

    /// Send a source request through the gateway. A client connected with its own request
    /// timeout ([`GatewayClient::connect_with_request_timeout`]) states it as the budget.
    pub fn source_request(
        &self,
        name: &SourceName,
        req: &SourceRequest,
    ) -> Result<SourceResponse, SourceRequestError> {
        if let Some(budget) = self.source_budget {
            return self.source_request_within(name, req, budget);
        }
        let envelope = GatewayRequest::source(name.clone(), req);
        source_response_from(self.request(&envelope)?)
    }

    /// Like [`GatewayClient::source_request`], stating that this client waits `budget` for
    /// the reply. The gateway waits that long for the source (clamped to
    /// `MAX_SOURCE_REPLY`); this client waits `budget` plus the gateway's time to hand
    /// the reply back, so the gateway's answer, not a local timeout, ends the wait.
    /// A gateway that predates the budget waits its own 60s and answers an error then.
    ///
    /// The request is not cancelled when the wait ends: the source may still finish it.
    pub fn source_request_within(
        &self,
        name: &SourceName,
        req: &SourceRequest,
        budget: Duration,
    ) -> Result<SourceResponse, SourceRequestError> {
        let envelope = GatewayRequest::source_within(name.clone(), req, budget);
        let wait = budget.min(MAX_SOURCE_REPLY) + GATEWAY_REPLY_SLACK;
        let response = self.socket.request_response_within(&envelope, wait)?;
        source_response_from(response)
    }

    // =========================================================================
    // ACID facade
    // =========================================================================

    /// Send an ACID request through the gateway.
    pub fn acid_request(&self, req: &AcidRequest) -> Result<AcidResponse, ClientError> {
        let envelope = GatewayRequest::Acid {
            request: req.clone(),
        };
        match self.request(&envelope)? {
            GatewayResponse::Acid { response } => Ok(response),
            GatewayResponse::Error { message } => Err(gateway_error(message)),
            _ => Err(ClientError::Service(
                "Unexpected response type for acid request".to_string(),
            )),
        }
    }

    // =========================================================================
    // Admin facade
    // =========================================================================

    /// Send an admin request through the gateway.
    pub fn admin_request(&self, req: &AdminRequest) -> Result<AdminResponse, ClientError> {
        let envelope = GatewayRequest::Admin {
            request: req.clone(),
        };
        match self.request(&envelope)? {
            GatewayResponse::Admin { response } => Ok(response),
            GatewayResponse::Error { message } => Err(gateway_error(message)),
            _ => Err(ClientError::Service(
                "Unexpected response type for admin request".to_string(),
            )),
        }
    }

    // =========================================================================
    // Identity
    // =========================================================================

    /// Ask the gateway which node it runs on.
    ///
    /// Returns [`IdentifyError::Unsupported`] for gateways that predate the
    /// identify request, and [`IdentifyError::Client`] for transport and other
    /// errors.
    pub fn identify(&self) -> Result<NodeIdentity, IdentifyError> {
        let response = self.request(&GatewayRequest::Identify)?;
        identity_from_response(response)
    }

    /// Describe every source with a socket (ADR-038 §6.5.3). A hung source adds
    /// up to the gateway's probe timeout, so do not call this on every page load.
    ///
    /// A gateway that predates `DescribeSources` cannot say what its sources
    /// are: every source it lists is `Undescribed` with
    /// `UndescribedCause::GatewayTooOld`, never a guess (ADR-038 §6.5.8).
    pub fn describe_sources(&self) -> Result<Vec<SourceEntry>, ClientError> {
        match described_from(self.request(&GatewayRequest::DescribeSources))? {
            Described::Entries(entries) => Ok(entries),
            Described::GatewayTooOld => Ok(too_old_entries(self.list_sources()?)),
        }
    }

    /// List available music sources.
    pub fn list_sources(&self) -> Result<Vec<SourceName>, ClientError> {
        match self.request(&GatewayRequest::ListSources)? {
            GatewayResponse::Sources { names } => Ok(names),
            GatewayResponse::Error { message } => Err(gateway_error(message)),
            _ => Err(ClientError::Service(
                "Unexpected response type for list_sources".to_string(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unreachable_gateway_fails_to_connect_whatever_the_request_timeout() {
        let address = nng_transport::unique_inproc("gw-nobody");
        let result = GatewayClient::connect_with_request_timeout(
            &address,
            std::time::Duration::from_secs(120),
        );
        assert!(result.is_err());
    }

    fn identity() -> NodeIdentity {
        NodeIdentity {
            id: Some("mdma-stage".to_string()),
            name: Some("mdma-stage".to_string()),
            version: "0.29.0".to_string(),
            proto: 1,
        }
    }

    #[test]
    fn identity_response_is_returned() {
        let got = identity_from_response(GatewayResponse::Identity {
            identity: identity(),
        })
        .unwrap();
        assert_eq!(got, identity());
    }

    #[test]
    fn old_gateway_parse_error_is_unsupported() {
        let response = GatewayResponse::Error {
            message: "Invalid request: unknown variant `identify`".to_string(),
        };
        assert!(matches!(
            identity_from_response(response),
            Err(IdentifyError::Unsupported(_))
        ));
    }

    /// A service the gateway could not reach is a transport failure, wherever the answer is read;
    /// the gateway's other errors stay its own, in its words.
    #[test]
    fn a_service_the_gateway_cannot_reach_is_a_transport_failure_in_its_words() {
        let unreachable =
            || match GatewayResponse::service_unreachable("library", "send failed: Closed") {
                GatewayResponse::Error { message } => message,
                other => panic!("{other:?}"),
            };
        match gateway_error(unreachable()) {
            ClientError::ServiceUnreachable(m) => assert_eq!(m, unreachable()),
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(gateway_error(unreachable()).to_string(), unreachable());
        assert!(matches!(
            gateway_error("library response parse error: x".into()),
            ClientError::Service(_)
        ));
        assert!(matches!(
            identity_from_response(GatewayResponse::Error {
                message: unreachable()
            }),
            Err(IdentifyError::Client(ClientError::ServiceUnreachable(_)))
        ));
        assert!(matches!(
            source_response_from(GatewayResponse::Error {
                message: unreachable()
            }),
            Err(SourceRequestError::Client(ClientError::ServiceUnreachable(
                _
            )))
        ));
        assert!(matches!(
            described_from(Ok(GatewayResponse::Error {
                message: unreachable()
            })),
            Err(ClientError::ServiceUnreachable(_))
        ));
    }

    #[test]
    fn other_gateway_error_is_client_error() {
        let response = GatewayResponse::Error {
            message: "library service unreachable".to_string(),
        };
        assert!(matches!(
            identity_from_response(response),
            Err(IdentifyError::Client(ClientError::Service(_)))
        ));
    }

    #[test]
    fn a_source_response_is_returned() {
        let response =
            GatewayResponse::source(SourceName::new("bandcamp").unwrap(), &SourceResponse::Pong);
        assert!(matches!(
            source_response_from(response),
            Ok(SourceResponse::Pong)
        ));
    }

    #[test]
    fn a_missing_source_is_typed_not_a_generic_error() {
        let response = GatewayResponse::SourceNotInstalled {
            name: SourceName::new("ytdlp").unwrap(),
        };
        match source_response_from(response) {
            Err(SourceRequestError::NotInstalled(name)) => assert_eq!(name.as_str(), "ytdlp"),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn a_missing_source_says_so_in_words() {
        let error = SourceRequestError::NotInstalled(SourceName::new("ytdlp").unwrap());
        assert_eq!(error.to_string(), "source 'ytdlp' is not installed");
    }

    fn name(text: &str) -> SourceName {
        SourceName::new(text).unwrap()
    }

    #[test]
    fn entries_from_the_gateway_are_passed_through() {
        let entries = vec![SourceEntry::Undescribed {
            name: name("slow"),
            cause: UndescribedCause::TimedOut,
        }];
        let reply = Ok(GatewayResponse::source_entries(entries.clone()));
        assert_eq!(described_from(reply).unwrap(), Described::Entries(entries));
    }

    /// The gateway relays a description as the source sent it; this client reads it
    /// with its own `SourceDescription`, where an unknown capability is `Unknown`.
    #[test]
    fn a_newer_capability_is_read_as_unknown_by_the_client_not_lost_by_the_gateway() {
        use source_protocol::Capability;
        let json = r#"{"service":"source_entries","entries":[{"type":"described","data":
            {"name":"usb","version":"2","proto":9,"capabilities":["purchases","hologram"],
             "writes":["library"]}}]}"#;
        let reply = serde_json::from_str::<GatewayResponse>(json).map_err(ClientError::from);
        match described_from(reply).unwrap() {
            Described::Entries(entries) => match &entries[..] {
                [SourceEntry::Described(d)] => {
                    assert_eq!(d.name, name("usb"));
                    assert!(d.capabilities.contains(&Capability::Purchases));
                    assert!(d.capabilities.contains(&Capability::Unknown));
                }
                other => panic!("unexpected: {other:?}"),
            },
            Described::GatewayTooOld => panic!("not an old gateway"),
        }
    }

    /// A reply this client cannot read as its own `SourceResponse` is an error, not a guess.
    #[test]
    fn a_source_reply_this_build_does_not_know_is_a_client_error() {
        let response = GatewayResponse::Source {
            name: name("usb"),
            response: serde_json::json!({"type": "FromTheFuture"}),
        };
        assert!(matches!(
            source_response_from(response),
            Err(SourceRequestError::Client(ClientError::Serialization(_)))
        ));
    }

    #[test]
    fn an_old_gateway_is_one_that_says_invalid_request() {
        let reply = Ok(GatewayResponse::invalid_request(
            "unknown variant `describe_sources`",
        ));
        assert_eq!(described_from(reply).unwrap(), Described::GatewayTooOld);
    }

    /// A newer gateway's cause this client does not know is still an answer: not "too old".
    #[test]
    fn an_unknown_cause_from_a_newer_gateway_is_not_an_old_gateway() {
        let json = r#"{"service":"source_entries","entries":[{"type":"undescribed",
            "data":{"name":"slow","cause":{"type":"quarantined"}}}]}"#;
        let reply = serde_json::from_str::<GatewayResponse>(json).map_err(ClientError::from);
        match described_from(reply).unwrap() {
            Described::Entries(entries) => assert_eq!(
                entries,
                vec![SourceEntry::Undescribed {
                    name: name("slow"),
                    cause: UndescribedCause::Unknown,
                }]
            ),
            Described::GatewayTooOld => panic!("an unknown cause is not an old gateway"),
        }
    }

    #[test]
    fn a_reply_that_cannot_be_read_is_an_old_gateway_too() {
        let unreadable = serde_json::from_str::<GatewayResponse>("{\"service\":\"nope\"}")
            .map_err(ClientError::from);
        assert_eq!(
            described_from(unreadable).unwrap(),
            Described::GatewayTooOld
        );
    }

    #[test]
    fn other_failures_of_describe_are_errors_not_an_old_gateway() {
        let error = Ok(GatewayResponse::Error {
            message: "library service unreachable".to_string(),
        });
        assert!(matches!(
            described_from(error),
            Err(ClientError::Service(_))
        ));
        let stray = Ok(GatewayResponse::Sources { names: vec![] });
        assert!(matches!(
            described_from(stray),
            Err(ClientError::Service(_))
        ));
        let transport = Err(ClientError::Nng(nng::Error::TimedOut));
        assert!(matches!(
            described_from(transport),
            Err(ClientError::Nng(_))
        ));
    }

    #[test]
    fn an_old_gateways_sources_are_all_undescribed_and_none_is_guessed() {
        let entries = too_old_entries(vec![name("bandcamp"), name("ytdlp")]);
        assert_eq!(
            entries,
            vec![
                SourceEntry::Undescribed {
                    name: name("bandcamp"),
                    cause: UndescribedCause::GatewayTooOld,
                },
                SourceEntry::Undescribed {
                    name: name("ytdlp"),
                    cause: UndescribedCause::GatewayTooOld,
                },
            ]
        );
        assert!(too_old_entries(vec![]).is_empty());
    }

    #[test]
    fn source_gateway_errors_and_stray_responses_are_service_errors() {
        let error = GatewayResponse::Error {
            message: "invalid source name: x".to_string(),
        };
        match source_response_from(error) {
            Err(SourceRequestError::Client(ClientError::Service(m))) => {
                assert_eq!(m, "invalid source name: x")
            }
            other => panic!("unexpected: {other:?}"),
        }
        assert!(matches!(
            source_response_from(GatewayResponse::Sources { names: vec![] }),
            Err(SourceRequestError::Client(ClientError::Service(_)))
        ));
    }

    #[test]
    fn unexpected_response_is_client_error() {
        let response = GatewayResponse::Sources { names: vec![] };
        assert!(matches!(
            identity_from_response(response),
            Err(IdentifyError::Client(_))
        ));
    }
}
