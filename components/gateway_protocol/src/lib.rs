//! Gateway Protocol
//!
//! Envelope types for routing requests through the API gateway.
//! Three routing domains: library (core), playback (core), source (generic).

use acid_protocol::{AcidRequest, AcidResponse};
use admin_ipc_protocol::{AdminRequest, AdminResponse};
use library_ipc_protocol::{LibraryRequest, LibraryResponse};
use media_protocol::{Command, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use source_protocol::{SourceDescription, SourceRequest, SourceResponse};
use std::fmt;
use std::time::Duration;

// ============================================================================
// SourceName re-export
// ============================================================================

/// Re-exported from `playback_primitives` — the canonical source name type.
pub use playback_primitives::SourceName;

// ============================================================================
// Request Envelope
// ============================================================================

/// A request routed through the gateway.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "service")]
#[allow(clippy::large_enum_variant)]
pub enum GatewayRequest {
    /// Route to the library service.
    #[serde(rename = "library")]
    Library { request: LibraryRequest },

    /// Route to the playback service.
    #[serde(rename = "playback")]
    Playback { request: Command },

    /// Route to a named music source. The gateway reads only `name`: `request` is
    /// a source request as JSON, relayed to the source as it is (ADR-039 §14).
    /// Build one with [`GatewayRequest::source`] or [`GatewayRequest::source_within`].
    ///
    /// `reply_within_ms` is how long the client is willing to wait for the source's
    /// reply; the gateway clamps it to [`MAX_SOURCE_REPLY`] and, when it is absent,
    /// waits its own default. A gateway that predates the field ignores it, so it
    /// keeps its fixed wait.
    #[serde(rename = "source")]
    Source {
        name: SourceName,
        request: Value,
        #[serde(
            default,
            rename = "reply_within_ms",
            skip_serializing_if = "Option::is_none"
        )]
        reply_within: Option<ReplyBudget>,
    },

    /// List available music sources (handled by gateway itself).
    #[serde(rename = "list_sources")]
    ListSources,

    /// Describe every source with a socket (handled by gateway itself): asks
    /// each one `SourceRequest::Describe`, in parallel (ADR-038 §6.5.3).
    /// Answer with `GatewayResponse::SourceEntries`.
    ///
    /// Gateways before this one answer `Invalid request` (see
    /// [`is_unsupported_request`]).
    #[serde(rename = "describe_sources")]
    DescribeSources,

    /// Route to the ACID fact store service.
    #[serde(rename = "acid")]
    Acid { request: AcidRequest },

    /// Route to the admin service.
    #[serde(rename = "admin")]
    Admin { request: AdminRequest },

    /// Ask the gateway which node it belongs to (handled by gateway itself).
    ///
    /// Old gateways do not know this variant. Their envelope parse fails and
    /// they answer `GatewayResponse::Error { message: "Invalid request: unknown
    /// variant `identify`, ..." }` (the message starts with
    /// [`INVALID_REQUEST_PREFIX`]). Clients use [`is_unsupported_request`] to
    /// tell that apart from transport errors.
    #[serde(rename = "identify")]
    Identify,
}

/// The most a gateway waits for a source's reply, whatever a client asks for.
pub const MAX_SOURCE_REPLY: Duration = Duration::from_secs(600);

/// How long a client is willing to wait for a source's reply. On the wire it is
/// whole milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "u64", into = "u64")]
pub struct ReplyBudget(Duration);

impl ReplyBudget {
    pub fn new(budget: Duration) -> Self {
        Self(budget)
    }

    pub fn duration(self) -> Duration {
        self.0
    }
}

impl From<u64> for ReplyBudget {
    fn from(millis: u64) -> Self {
        Self(Duration::from_millis(millis))
    }
}

impl From<ReplyBudget> for u64 {
    fn from(budget: ReplyBudget) -> Self {
        u64::try_from(budget.0.as_millis()).unwrap_or(u64::MAX)
    }
}

impl GatewayRequest {
    /// A request to the source `name`: `request` as the JSON the gateway relays.
    /// The gateway waits its default for the reply.
    pub fn source(name: SourceName, request: &SourceRequest) -> Self {
        Self::source_with_budget(name, request, None)
    }

    /// Like [`GatewayRequest::source`], stating that the client waits `budget` for the
    /// reply (the gateway clamps it to [`MAX_SOURCE_REPLY`]).
    pub fn source_within(name: SourceName, request: &SourceRequest, budget: Duration) -> Self {
        Self::source_with_budget(name, request, Some(ReplyBudget::new(budget)))
    }

    fn source_with_budget(
        name: SourceName,
        request: &SourceRequest,
        reply_within: Option<ReplyBudget>,
    ) -> Self {
        GatewayRequest::Source {
            name,
            request: serde_json::to_value(request)
                .expect("request serialization must not fail for well-formed protocol types"),
            reply_within,
        }
    }
}

/// Prefix of the error message a gateway sends when it cannot parse a request envelope.
/// Frozen: gateways up to 0.29.0 emit it literally, and clients match on it.
pub const INVALID_REQUEST_PREFIX: &str = "Invalid request:";

impl GatewayResponse {
    /// The answer of the source `name` with a typed `response`, as the gateway relays it.
    pub fn source(name: SourceName, response: &SourceResponse) -> Self {
        GatewayResponse::Source {
            name,
            response: serde_json::to_value(response)
                .expect("response serialization must not fail for well-formed protocol types"),
        }
    }

    /// An answer to `DescribeSources` from typed entries.
    pub fn source_entries(entries: Vec<SourceEntry>) -> Self {
        GatewayResponse::SourceEntries {
            entries: entries.into_iter().map(Into::into).collect(),
        }
    }

    /// The error a gateway answers when it cannot parse a request envelope.
    pub fn invalid_request(e: impl std::fmt::Display) -> Self {
        GatewayResponse::Error {
            message: format!("{} {}", INVALID_REQUEST_PREFIX, e),
        }
    }

    /// The error a gateway answers when the service behind it did not take the request or did
    /// not reply in time: `"<service> service unreachable: <cause>"`. A client tells it from a
    /// lasting fault with [`is_service_unreachable`].
    pub fn service_unreachable(service: &str, cause: impl std::fmt::Display) -> Self {
        GatewayResponse::Error {
            message: format!("{service}{SERVICE_UNREACHABLE_MARK}{cause}"),
        }
    }
}

/// What follows the service's name in the error of a gateway that could not reach the service
/// ([`GatewayResponse::service_unreachable`]). Frozen: gateways up to this one emit it literally
/// (`"library service unreachable: recv failed: Timed out"`), and clients match on it.
pub const SERVICE_UNREACHABLE_MARK: &str = " service unreachable: ";

/// True if an error message means "the gateway could not reach the service behind it, for now"
/// (it is down, restarting or too slow), as opposed to a fault that lasts until someone acts: the
/// message opens with a service's name (`library`, `source 'bandcamp'`) and the mark.
pub fn is_service_unreachable(message: &str) -> bool {
    message
        .split_once(SERVICE_UNREACHABLE_MARK)
        .is_some_and(|(service, _)| !service.is_empty() && !service.contains(':'))
}

/// Prefix of the error a playback service answers when it cannot parse a command (an old
/// playback receiving a command it does not know). Frozen like [`INVALID_REQUEST_PREFIX`].
pub const INVALID_COMMAND_PREFIX: &str = "invalid command:";

/// True if an error message means "this gateway or playback service does not understand the
/// request" (e.g. an old gateway receiving `Identify`, or an old playback receiving a command it
/// does not know).
pub fn is_unsupported_request(message: &str) -> bool {
    message.starts_with(INVALID_REQUEST_PREFIX) || message.starts_with(INVALID_COMMAND_PREFIX)
}

/// Current version of the identity payload.
pub const IDENTITY_PROTO: u32 = 1;

/// Identity of the node a gateway runs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeIdentity {
    /// Stable node id: the hostname set at provisioning (not the mDNS name).
    /// `None` means the gateway was not configured with one (unverifiable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Human-readable node name. `None` means not configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Gateway version.
    pub version: String,
    /// Identity payload version.
    pub proto: u32,
}

// ============================================================================
// Source descriptions
// ============================================================================

/// One source with a socket, as `DescribeSources` found it. `D` is the description:
/// a client reads it as a [`SourceDescription`] of its own build (the default), the
/// gateway relays it as JSON ([`RawSourceEntry`]) so a capability it does not know
/// still reaches the client (ADR-039 §14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum SourceEntry<D = SourceDescription> {
    /// The source answered `Describe`.
    Described(D),
    /// The socket exists but the source could not be described. Present but
    /// unavailable: the console shows the cause.
    Undescribed {
        name: SourceName,
        cause: UndescribedCause,
    },
}

impl<D> SourceEntry<D> {
    /// A source that could not be described, for `cause`.
    pub fn undescribed(name: SourceName, cause: UndescribedCause) -> Self {
        SourceEntry::Undescribed { name, cause }
    }
}

impl SourceEntry {
    pub fn name(&self) -> &SourceName {
        match self {
            SourceEntry::Described(description) => &description.name,
            SourceEntry::Undescribed { name, .. } => name,
        }
    }
}

/// A [`SourceEntry`] as the gateway sends it: the description is the source's own JSON.
pub type RawSourceEntry = SourceEntry<Value>;

impl From<SourceEntry> for RawSourceEntry {
    fn from(entry: SourceEntry) -> Self {
        match entry {
            SourceEntry::Described(description) => SourceEntry::Described(
                serde_json::to_value(description).expect("description serialization must not fail"),
            ),
            SourceEntry::Undescribed { name, cause } => SourceEntry::Undescribed { name, cause },
        }
    }
}

impl RawSourceEntry {
    /// Read the entry as this build understands it. A description this build cannot
    /// read (a newer, incompatible shape) makes the source `Undescribed` with the
    /// reason; one that does not even carry a name cannot be keyed, so it is `None`.
    pub fn read(self) -> Option<SourceEntry> {
        match self {
            SourceEntry::Undescribed { name, cause } => Some(SourceEntry::undescribed(name, cause)),
            SourceEntry::Described(value) => match SourceDescription::deserialize(&value) {
                Ok(description) => Some(SourceEntry::Described(description)),
                Err(e) => {
                    let name = SourceName::new(value.get("name")?.as_str()?).ok()?;
                    Some(SourceEntry::undescribed(
                        name,
                        UndescribedCause::Failed {
                            message: format!("unreadable description: {e}"),
                        },
                    ))
                }
            },
        }
    }
}

/// Why a source with a socket could not be described.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
#[serde(from = "WireCause")]
pub enum UndescribedCause {
    /// It answered `Unsupported`: a source that predates Describe.
    Unsupported,
    /// It did not answer in time.
    TimedOut,
    /// The request could not be delivered (a stale socket, a refused connection).
    Unreachable { message: String },
    /// It answered, but with an error, something unexpected or something unreadable.
    Failed { message: String },
    /// Said by a client, never by a gateway: the gateway predates
    /// `DescribeSources`, so nothing could be asked (ADR-038 §6.5.8).
    GatewayTooOld,
    /// A cause this build does not know, from a newer gateway (with or without data), or a known
    /// one that is malformed: the source is still undescribed, and a client must not read the
    /// unknown as "the gateway is too old".
    Unknown,
}

/// The causes this build knows, as they are on the wire.
#[derive(Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
enum KnownCause {
    Unsupported,
    TimedOut,
    Unreachable { message: String },
    Failed { message: String },
    GatewayTooOld,
}

/// What `UndescribedCause` is read as: a known cause, or anything else. (`#[serde(other)]` cannot
/// take a cause that carries data.) A malformed known cause (say `failed` without its message)
/// also reads as `Unknown`, like `ConfigFieldState`.
#[derive(Deserialize)]
#[serde(untagged)]
enum WireCause {
    Known(KnownCause),
    Other(serde::de::IgnoredAny),
}

impl From<WireCause> for UndescribedCause {
    fn from(wire: WireCause) -> Self {
        match wire {
            WireCause::Known(KnownCause::Unsupported) => UndescribedCause::Unsupported,
            WireCause::Known(KnownCause::TimedOut) => UndescribedCause::TimedOut,
            WireCause::Known(KnownCause::Unreachable { message }) => {
                UndescribedCause::Unreachable { message }
            }
            WireCause::Known(KnownCause::Failed { message }) => {
                UndescribedCause::Failed { message }
            }
            WireCause::Known(KnownCause::GatewayTooOld) => UndescribedCause::GatewayTooOld,
            WireCause::Other(_) => UndescribedCause::Unknown,
        }
    }
}

impl fmt::Display for UndescribedCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UndescribedCause::Unsupported => f.write_str("does not support Describe"),
            UndescribedCause::TimedOut => f.write_str("did not answer in time"),
            UndescribedCause::Unreachable { message } => write!(f, "unreachable: {message}"),
            UndescribedCause::Failed { message } => f.write_str(message),
            UndescribedCause::GatewayTooOld => {
                f.write_str("the gateway is too old to describe sources")
            }
            UndescribedCause::Unknown => f.write_str("could not be described (unknown cause)"),
        }
    }
}

// ============================================================================
// Response Envelope
// ============================================================================

/// A response from the gateway.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "service")]
pub enum GatewayResponse {
    /// Response from the library service.
    #[serde(rename = "library")]
    Library { response: LibraryResponse },

    /// Response from the playback service.
    #[serde(rename = "playback")]
    Playback { response: Response },

    /// Response from a music source: the source's reply as JSON, relayed as it
    /// came (ADR-039 §14). Build one with [`GatewayResponse::source`]; a client
    /// reads it as a `SourceResponse` of its own build.
    #[serde(rename = "source")]
    Source { name: SourceName, response: Value },

    /// List of available source names.
    #[serde(rename = "sources")]
    Sources { names: Vec<SourceName> },

    /// Answer to `DescribeSources`: one entry per source socket. Descriptions
    /// are the sources' own JSON; see [`RawSourceEntry::read`].
    #[serde(rename = "source_entries")]
    SourceEntries { entries: Vec<RawSourceEntry> },

    /// A request named a source that has no socket: it is not installed (or
    /// has stopped). Answered at once, never after a timeout.
    #[serde(rename = "source_not_installed")]
    SourceNotInstalled { name: SourceName },

    /// Response from the ACID fact store service.
    #[serde(rename = "acid")]
    Acid { response: AcidResponse },

    /// Response from the admin service.
    #[serde(rename = "admin")]
    Admin { response: AdminResponse },

    /// Identity of the node this gateway runs on.
    #[serde(rename = "identity")]
    Identity { identity: NodeIdentity },

    /// Gateway-level error (routing failure, service unreachable, etc.).
    #[serde(rename = "error")]
    Error { message: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    use library_ipc_protocol::MarkFilter;
    use pretty_assertions::assert_eq;

    /// The gateway decodes a `ResolveTracks` and forwards it, and its answer comes back whole.
    #[test]
    fn resolve_tracks_roundtrips_through_the_gateway_envelope() {
        use library_ipc_protocol::{ContentHash, EntryError, PlaylistEntry};
        let hashes = vec![ContentHash::new("sha256:aa"), ContentHash::new("bb")];
        let req = GatewayRequest::Library {
            request: LibraryRequest::ResolveTracks {
                hashes: hashes.clone(),
            },
        };
        let parsed: GatewayRequest =
            serde_json::from_str(&serde_json::to_string(&req).unwrap()).unwrap();
        match parsed {
            GatewayRequest::Library {
                request: LibraryRequest::ResolveTracks { hashes: back },
            } => assert_eq!(back, hashes),
            other => panic!("expected ResolveTracks, got {other:?}"),
        }

        let entries = vec![PlaylistEntry::Unresolved {
            error: EntryError::Unknown {
                hash: ContentHash::new("bb"),
            },
        }];
        let answer = GatewayResponse::Library {
            response: LibraryResponse::TracksResolved(entries.clone()),
        };
        let parsed: GatewayResponse =
            serde_json::from_str(&serde_json::to_string(&answer).unwrap()).unwrap();
        match parsed {
            GatewayResponse::Library {
                response: LibraryResponse::TracksResolved(back),
            } => assert_eq!(back, entries),
            other => panic!("expected TracksResolved, got {other:?}"),
        }
    }

    /// The gateway parses a library request typed: the ingest settings cross the envelope both
    /// ways, and so does their answer.
    #[test]
    fn the_ingest_settings_cross_the_gateway_envelope_and_so_does_their_answer() {
        use library_ipc_protocol::{IngestSettings, LosslessStorage};
        let settings = IngestSettings {
            lossless_storage: LosslessStorage::Flac,
        };
        for request in [
            LibraryRequest::GetIngestSettings,
            LibraryRequest::SetIngestSettings { settings },
        ] {
            let json = serde_json::to_string(&GatewayRequest::Library { request }).unwrap();
            assert!(json.contains(r#""service":"library""#), "{json}");
            let parsed: GatewayRequest = serde_json::from_str(&json).unwrap();
            assert_eq!(serde_json::to_string(&parsed).unwrap(), json);
        }
        let answer = GatewayResponse::Library {
            response: LibraryResponse::IngestSettings(settings),
        };
        let json = serde_json::to_string(&answer).unwrap();
        assert!(matches!(
            serde_json::from_str::<GatewayResponse>(&json).unwrap(),
            GatewayResponse::Library {
                response: LibraryResponse::IngestSettings(back)
            } if back == settings
        ));
    }

    #[test]
    fn library_request_roundtrip() {
        let req = GatewayRequest::Library {
            request: LibraryRequest::Ping,
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"service\":\"library\""));
        let parsed: GatewayRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            GatewayRequest::Library {
                request: LibraryRequest::Ping
            }
        ));
    }

    #[test]
    fn library_list_marked_request_roundtrip() {
        let req = GatewayRequest::Library {
            request: LibraryRequest::ListMarked {
                filter: MarkFilter::Any,
            },
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"service\":\"library\""));
        let parsed: GatewayRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            GatewayRequest::Library {
                request: LibraryRequest::ListMarked {
                    filter: MarkFilter::Any
                }
            }
        ));
    }

    /// The gateway parses a library request typed, so a request it does not know is
    /// refused at the envelope: `WriteSubjectFacts` must cross it, and its answer back.
    #[test]
    fn library_write_subject_facts_crosses_the_envelope_and_so_does_its_answer() {
        let request = LibraryRequest::WriteSubjectFacts {
            layer: library_ipc_protocol::LayerName::Recordings,
            subject: library_ipc_protocol::Subject::Recording(
                "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap(),
            ),
            facts: vec![library_ipc_protocol::ServiceValue::new(
                library_ipc_protocol::ServiceKey::new("recordings.parts").unwrap(),
                library_ipc_protocol::OpaqueValue::new(serde_json::json!(["sha256:aa"])).unwrap(),
            )],
            source: library_ipc_protocol::FactSource::new("mdma-usb", "1.0.0", "Import"),
        };
        let json = serde_json::to_string(&GatewayRequest::Library { request }).unwrap();
        assert!(json.contains(r#""service":"library""#), "{json}");
        assert!(
            json.contains(r#"{"t":"Service","v":{"k":"recordings.parts","v":["sha256:aa"]}}"#),
            "{json}"
        );
        let parsed: GatewayRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            GatewayRequest::Library {
                request: LibraryRequest::WriteSubjectFacts {
                    layer: library_ipc_protocol::LayerName::Recordings,
                    ..
                }
            }
        ));

        let answer = GatewayResponse::Library {
            response: LibraryResponse::FactsWritten { count: 1 },
        };
        let json = serde_json::to_string(&answer).unwrap();
        assert!(matches!(
            serde_json::from_str::<GatewayResponse>(&json).unwrap(),
            GatewayResponse::Library {
                response: LibraryResponse::FactsWritten { count: 1 }
            }
        ));
    }

    /// The recordings reads cross the envelope typed, and so do their answers and the
    /// missing recording.
    #[test]
    fn library_recordings_reads_cross_the_envelope_and_so_do_their_answers() {
        let id: library_ipc_protocol::RecordingId =
            "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap();
        for request in [
            LibraryRequest::ListRecordings,
            LibraryRequest::ListBinnedRecordings,
            LibraryRequest::GetRecording { id },
            LibraryRequest::ListTakes { device: None },
        ] {
            let json = serde_json::to_string(&GatewayRequest::Library { request }).unwrap();
            assert!(json.contains(r#""service":"library""#), "{json}");
            let parsed: GatewayRequest = serde_json::from_str(&json).unwrap();
            assert_eq!(serde_json::to_string(&parsed).unwrap(), json);
        }

        for response in [
            LibraryResponse::Recordings { recordings: vec![] },
            LibraryResponse::Takes { takes: vec![] },
            LibraryResponse::Error(library_ipc_protocol::ProtocolError::RecordingNotFound { id }),
        ] {
            let json = serde_json::to_string(&GatewayResponse::Library { response }).unwrap();
            let parsed: GatewayResponse = serde_json::from_str(&json).unwrap();
            assert_eq!(serde_json::to_string(&parsed).unwrap(), json);
        }
        let missing = serde_json::to_string(&GatewayResponse::Library {
            response: LibraryResponse::Error(
                library_ipc_protocol::ProtocolError::RecordingNotFound { id },
            ),
        })
        .unwrap();
        assert!(
            matches!(
                serde_json::from_str::<GatewayResponse>(&missing).unwrap(),
                GatewayResponse::Library {
                    response: LibraryResponse::Error(
                        library_ipc_protocol::ProtocolError::RecordingNotFound { .. }
                    )
                }
            ),
            "{missing}"
        );
    }

    #[test]
    fn playback_request_roundtrip() {
        let req = GatewayRequest::Playback {
            request: Command::QueueList,
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"service\":\"playback\""));
        let parsed: GatewayRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            GatewayRequest::Playback {
                request: Command::QueueList
            }
        ));
    }

    #[test]
    fn source_name_newtype_roundtrip() {
        let name = SourceName::new("bandcamp").unwrap();
        let json = serde_json::to_string(&name).unwrap();
        assert_eq!(json, "\"bandcamp\"");
        let parsed: SourceName = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, name);
        assert_eq!(parsed.as_str(), "bandcamp");
        assert_eq!(parsed.to_string(), "bandcamp");
    }

    #[test]
    fn source_request_roundtrip() {
        let req =
            GatewayRequest::source(SourceName::new("bandcamp").unwrap(), &SourceRequest::Sync);
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"service\":\"source\""));
        assert!(json.contains("\"name\":\"bandcamp\""));
        let parsed: GatewayRequest = serde_json::from_str(&json).unwrap();
        match parsed {
            GatewayRequest::Source { name, request, .. } => {
                assert_eq!(name, SourceName::new("bandcamp").unwrap());
                let request: SourceRequest = serde_json::from_value(request).unwrap();
                assert!(matches!(request, SourceRequest::Sync));
            }
            _ => panic!("wrong variant"),
        }
    }

    /// The wire shape of a source request and reply is the typed one, unchanged
    /// by the move to raw relay: old clients and gateways still understand it.
    #[test]
    fn source_envelope_wire_shape_is_the_typed_one() {
        let req = GatewayRequest::source(SourceName::new("b").unwrap(), &SourceRequest::Ping);
        assert_eq!(
            serde_json::to_string(&req).unwrap(),
            r#"{"service":"source","name":"b","request":{"type":"Ping"}}"#
        );
        let resp = GatewayResponse::source(SourceName::new("b").unwrap(), &SourceResponse::Pong);
        assert_eq!(
            serde_json::to_string(&resp).unwrap(),
            r#"{"service":"source","name":"b","response":{"type":"Pong"}}"#
        );
    }

    /// An old client sends no budget: it reads as `None`, and is not written back.
    #[test]
    fn a_source_request_without_a_budget_parses_as_none() {
        let json = r#"{"service":"source","name":"b","request":{"type":"Ping"}}"#;
        match serde_json::from_str::<GatewayRequest>(json).unwrap() {
            GatewayRequest::Source { reply_within, .. } => assert_eq!(reply_within, None),
            _ => panic!("wrong variant"),
        }
    }

    /// The budget is whole milliseconds on the wire, and survives a round trip.
    #[test]
    fn a_stated_budget_is_milliseconds_on_the_wire_and_roundtrips() {
        let req = GatewayRequest::source_within(
            SourceName::new("b").unwrap(),
            &SourceRequest::Ping,
            Duration::from_secs(90),
        );
        let json = serde_json::to_string(&req).unwrap();
        assert_eq!(
            json,
            r#"{"service":"source","name":"b","request":{"type":"Ping"},"reply_within_ms":90000}"#
        );
        match serde_json::from_str::<GatewayRequest>(&json).unwrap() {
            GatewayRequest::Source { reply_within, .. } => {
                assert_eq!(
                    reply_within.map(ReplyBudget::duration),
                    Some(Duration::from_secs(90))
                )
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn an_unreadable_description_is_undescribed_and_a_nameless_one_is_dropped() {
        use serde_json::json;
        let bad = RawSourceEntry::Described(json!({"name": "usb", "proto": "not a number"}));
        match bad.read() {
            Some(SourceEntry::Undescribed {
                name,
                cause: UndescribedCause::Failed { .. },
            }) => assert_eq!(name.as_str(), "usb"),
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(RawSourceEntry::Described(json!({})).read(), None);
    }

    #[test]
    fn list_sources_roundtrip() {
        let req = GatewayRequest::ListSources;
        let json = serde_json::to_string(&req).unwrap();
        let parsed: GatewayRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, GatewayRequest::ListSources));
    }

    #[test]
    fn describe_sources_roundtrip() {
        let json = serde_json::to_string(&GatewayRequest::DescribeSources).unwrap();
        assert_eq!(json, "{\"service\":\"describe_sources\"}");
        let parsed: GatewayRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, GatewayRequest::DescribeSources));
    }

    #[test]
    fn source_entries_roundtrip() {
        use source_protocol::{Capability, LayerName};
        let described = SourceEntry::Described(SourceDescription {
            name: SourceName::new("bandcamp").unwrap(),
            version: "1".to_string(),
            proto: 1,
            capabilities: [Capability::Purchases].into(),
            writes: [LayerName::Library].into(),
            config: None,
        });
        let entries = vec![
            described,
            SourceEntry::Undescribed {
                name: SourceName::new("old").unwrap(),
                cause: UndescribedCause::Unsupported,
            },
            SourceEntry::Undescribed {
                name: SourceName::new("slow").unwrap(),
                cause: UndescribedCause::TimedOut,
            },
            SourceEntry::Undescribed {
                name: SourceName::new("odd").unwrap(),
                cause: UndescribedCause::Failed {
                    message: "boom".to_string(),
                },
            },
            SourceEntry::Undescribed {
                name: SourceName::new("stale").unwrap(),
                cause: UndescribedCause::Unreachable {
                    message: "send failed".to_string(),
                },
            },
        ];
        let resp = GatewayResponse::source_entries(entries.clone());
        let json = serde_json::to_string(&resp).unwrap();
        match serde_json::from_str::<GatewayResponse>(&json).unwrap() {
            GatewayResponse::SourceEntries { entries: parsed } => {
                let read: Vec<_> = parsed
                    .into_iter()
                    .filter_map(RawSourceEntry::read)
                    .collect();
                assert_eq!(read, entries)
            }
            _ => panic!("wrong variant"),
        }
        assert!(json.contains("\"type\":\"undescribed\""), "got: {json}");
        assert!(json.contains("\"type\":\"timed_out\""), "got: {json}");
    }

    #[test]
    fn an_entry_is_named_by_its_description_or_by_itself_when_undescribed() {
        let undescribed = SourceEntry::undescribed(
            SourceName::new("old").unwrap(),
            UndescribedCause::Unsupported,
        );
        assert_eq!(undescribed.name(), &SourceName::new("old").unwrap());
        let described = SourceEntry::Described(SourceDescription {
            name: SourceName::new("bandcamp").unwrap(),
            version: "1".to_string(),
            proto: 1,
            capabilities: Default::default(),
            writes: Default::default(),
            config: None,
        });
        assert_eq!(described.name(), &SourceName::new("bandcamp").unwrap());
    }

    #[test]
    fn an_undescribed_cause_says_so_in_words() {
        assert_eq!(
            UndescribedCause::TimedOut.to_string(),
            "did not answer in time"
        );
        assert_eq!(
            UndescribedCause::Unreachable {
                message: "send failed".to_string()
            }
            .to_string(),
            "unreachable: send failed"
        );
    }

    #[test]
    fn gateway_too_old_is_snake_case_on_the_wire() {
        let json = serde_json::to_string(&UndescribedCause::GatewayTooOld).unwrap();
        assert_eq!(json, "{\"type\":\"gateway_too_old\"}");
        let parsed: UndescribedCause = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, UndescribedCause::GatewayTooOld);
    }

    /// A cause from a newer gateway, with or without data, is `Unknown`: the whole answer still
    /// parses, so a client does not mistake it for a gateway that cannot describe at all.
    #[test]
    fn an_unknown_cause_is_read_as_unknown() {
        for cause in [
            r#"{"type":"quarantined"}"#,
            r#"{"type":"quarantined","data":{"until":5}}"#,
        ] {
            let json = format!(
                r#"{{"service":"source_entries","entries":[{{"type":"undescribed","data":{{"name":"x","cause":{cause}}}}}]}}"#
            );
            match serde_json::from_str::<GatewayResponse>(&json).unwrap() {
                GatewayResponse::SourceEntries { entries } => assert_eq!(
                    entries,
                    vec![RawSourceEntry::Undescribed {
                        name: SourceName::new("x").unwrap(),
                        cause: UndescribedCause::Unknown,
                    }],
                    "{cause}"
                ),
                _ => panic!("wrong variant"),
            }
        }
    }

    #[test]
    fn source_not_installed_roundtrip() {
        let resp = GatewayResponse::SourceNotInstalled {
            name: SourceName::new("ytdlp").unwrap(),
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"service\":\"source_not_installed\""));
        match serde_json::from_str::<GatewayResponse>(&json).unwrap() {
            GatewayResponse::SourceNotInstalled { name } => {
                assert_eq!(name, SourceName::new("ytdlp").unwrap())
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn acid_request_roundtrip() {
        let req = GatewayRequest::Acid {
            request: AcidRequest::Ping,
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"service\":\"acid\""));
        let parsed: GatewayRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            GatewayRequest::Acid {
                request: AcidRequest::Ping
            }
        ));
    }

    #[test]
    fn acid_response_roundtrip() {
        let resp = GatewayResponse::Acid {
            response: AcidResponse::Pong,
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"service\":\"acid\""));
        let parsed: GatewayResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            GatewayResponse::Acid {
                response: AcidResponse::Pong
            }
        ));
    }

    #[test]
    fn admin_request_roundtrip() {
        let req = GatewayRequest::Admin {
            request: AdminRequest::Ping,
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"service\":\"admin\""));
        let parsed: GatewayRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            GatewayRequest::Admin {
                request: AdminRequest::Ping
            }
        ));
    }

    #[test]
    fn admin_response_roundtrip() {
        let resp = GatewayResponse::Admin {
            response: AdminResponse::Pong,
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"service\":\"admin\""));
        let parsed: GatewayResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            GatewayResponse::Admin {
                response: AdminResponse::Pong
            }
        ));
    }

    #[test]
    fn library_response_roundtrip() {
        let resp = GatewayResponse::Library {
            response: LibraryResponse::Pong,
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"service\":\"library\""));
        let parsed: GatewayResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            parsed,
            GatewayResponse::Library {
                response: LibraryResponse::Pong
            }
        ));
    }

    #[test]
    fn sources_response_roundtrip() {
        let resp = GatewayResponse::Sources {
            names: vec![
                SourceName::new("bandcamp").unwrap(),
                SourceName::new("beatport").unwrap(),
            ],
        };
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: GatewayResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            GatewayResponse::Sources { names } => {
                assert_eq!(
                    names,
                    vec![
                        SourceName::new("bandcamp").unwrap(),
                        SourceName::new("beatport").unwrap()
                    ]
                );
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn identify_request_roundtrip() {
        let json = serde_json::to_string(&GatewayRequest::Identify).unwrap();
        assert_eq!(json, "{\"service\":\"identify\"}");
        let parsed: GatewayRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(parsed, GatewayRequest::Identify));
    }

    #[test]
    fn identity_response_roundtrip() {
        let identity = NodeIdentity {
            id: Some("mdma-stage".to_string()),
            name: Some("mdma-stage".to_string()),
            version: "0.29.0".to_string(),
            proto: IDENTITY_PROTO,
        };
        let resp = GatewayResponse::Identity {
            identity: identity.clone(),
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"service\":\"identity\""));
        assert!(json.contains("\"id\":\"mdma-stage\""));
        assert!(json.contains("\"proto\":1"));
        match serde_json::from_str::<GatewayResponse>(&json).unwrap() {
            GatewayResponse::Identity { identity: parsed } => assert_eq!(parsed, identity),
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn unconfigured_identity_omits_id_and_name() {
        let resp = GatewayResponse::Identity {
            identity: NodeIdentity {
                id: None,
                name: None,
                version: "0.29.0".to_string(),
                proto: IDENTITY_PROTO,
            },
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(!json.contains("\"id\""));
        assert!(!json.contains("\"name\""));
        match serde_json::from_str::<GatewayResponse>(&json).unwrap() {
            GatewayResponse::Identity { identity } => {
                assert_eq!(identity.id, None);
                assert_eq!(identity.name, None);
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn invalid_request_prefix_is_frozen() {
        // Gateways up to 0.29.0 emit this literally; clients match on it.
        assert_eq!(INVALID_REQUEST_PREFIX, "Invalid request:");
    }

    #[test]
    fn is_unsupported_request_matches_invalid_request_message() {
        let err = serde_json::from_str::<GatewayRequest>("{\"service\":\"bogus\"}").unwrap_err();
        match GatewayResponse::invalid_request(err) {
            GatewayResponse::Error { message } => {
                assert!(is_unsupported_request(&message));
            }
            _ => panic!("wrong variant"),
        }
        assert!(!is_unsupported_request("library service unreachable: x"));
    }

    #[test]
    fn service_unreachable_message_is_frozen() {
        // Gateways up to this one emit it literally; clients match on it.
        match GatewayResponse::service_unreachable("library", "recv failed: Timed out") {
            GatewayResponse::Error { message } => {
                assert_eq!(
                    message,
                    "library service unreachable: recv failed: Timed out"
                );
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn is_service_unreachable_matches_the_gateways_own_message() {
        for service in ["library", "playback", "acid", "admin", "source 'bandcamp'"] {
            match GatewayResponse::service_unreachable(service, "send failed: Closed") {
                GatewayResponse::Error { message } => {
                    assert!(is_service_unreachable(&message), "{message}");
                    assert!(!is_unsupported_request(&message), "{message}");
                }
                _ => panic!("wrong variant"),
            }
        }
    }

    #[test]
    fn is_service_unreachable_is_not_any_message_that_mentions_it() {
        for message in [
            "disk full",
            "library response parse error: expected value",
            "Invalid request: unknown variant `x`",
            " service unreachable: no service named",
            "write failed: the library service unreachable: said a track",
            "service unreachable",
        ] {
            assert!(!is_service_unreachable(message), "{message}");
        }
    }

    #[test]
    fn error_response_roundtrip() {
        let resp = GatewayResponse::Error {
            message: "service unreachable".to_string(),
        };
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: GatewayResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            GatewayResponse::Error { message } => {
                assert_eq!(message, "service unreachable");
            }
            _ => panic!("wrong variant"),
        }
    }
}
