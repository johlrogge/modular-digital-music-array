//! Stating what a recording is called and described as: `PATCH /api/recordings/:id`.
//!
//! The same request as `mdma recordings set`: a `SetMetadata` to the node's recordings source,
//! which writes the fields as one batch of latest-wins facts. The body names the fields to state
//! (`title`, `artist`, `genre`, `description`); one left out stays as it is. A field cannot be
//! cleared: a fact is a trimmed, non-empty text, so an empty value is refused (422) exactly as the
//! CLI refuses it. It is PATCH, not PUT, because the body is a partial update.
//!
//! - 200: the updated row, as `GET /api/recordings` gives it (with `cover_url`);
//! - 400: the id is not a recording id;
//! - 422: nothing to set (`{error, reason: "nothing_to_set"}`), or a value that cannot be a fact
//!   (`{error}` naming the field); the source is not asked. A field this route does not state, or
//!   a value of the wrong type, is refused by axum's `Json` extractor before the route runs, also
//!   as 422 but with a plain-text body, so not every 422 is JSON;
//! - 404: no such recording, 502: the source or the library could not use the request (both
//!   `{error, reason, ...}` by [`refusal_reply`]); 503: the node's recordings source, or its
//!   gateway, cannot be reached; other failures by the library and source policies.

use super::list::ApiRecording;
use super::parse_recording_id;
use crate::api::sources::{ask_source, source_with};
use crate::api::{
    error_reply, fail, gw_with, json_or_failure, lib, refusal_reply, reply_response, Reply,
};
use crate::AppState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{Json, Response},
};
use gateway_client::{SourceRequest, SourceResponse};
use library_ipc_client::{RecordingId, RecordingMetadata};
use recordings_facts::{RecordingArtist, RecordingDescription, RecordingGenre, RecordingTitle};
use recordings_protocol::{MetadataError, RecordingsRequest, RecordingsResponse, SET_TIMEOUT};
use serde::Deserialize;
use source_protocol::Capability;
use std::fmt::Display;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

/// How long the statement of fields may take: the source's own work, as for the CLI's
/// `mdma recordings set`. Every route that states fields (`PATCH` metadata, the cover `PUT`)
/// goes through [`state_fields`], so they wait this long, not the transport's 5 s. [`gw_with`]'s
/// client states it to the gateway as the request's budget, which the gateway clamps to
/// `MAX_SOURCE_REPLY`.
const STATEMENT_TIMEOUT: Duration = SET_TIMEOUT;

/// The body of `PATCH /api/recordings/:id`: the fields to state.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetadataBody {
    title: Option<String>,
    artist: Option<String>,
    genre: Option<String>,
    description: Option<String>,
}

/// `value` as the fact `T`, or the 422 reply naming the `field` it does not fit.
fn fact<T: FromStr>(field: &str, value: Option<String>) -> Result<Option<T>, Reply>
where
    T::Err: Display,
{
    value
        .map(|text| text.parse::<T>())
        .transpose()
        .map_err(|e| error_reply(StatusCode::UNPROCESSABLE_ENTITY, format!("{field}: {e}")))
}

impl MetadataBody {
    /// The fields the body states; 422 when a value cannot be a fact or when none is given.
    fn fields(self) -> Result<RecordingMetadata, Reply> {
        let fields = RecordingMetadata {
            title: fact::<RecordingTitle>("title", self.title)?,
            artist: fact::<RecordingArtist>("artist", self.artist)?,
            genre: fact::<RecordingGenre>("genre", self.genre)?,
            description: fact::<RecordingDescription>("description", self.description)?,
            ..Default::default()
        };
        if fields.is_empty() {
            let nothing = MetadataError::NothingToSet;
            return Err(refusal_reply(metadata_status(&nothing), &nothing));
        }
        Ok(fields)
    }
}

/// The status of a refused `SetMetadata`: no such recording is 404, nothing to set is 422; a cover
/// the node does not hold (the console stored it itself, so the source looks elsewhere) and a
/// library the source could not use are the source's failure, 502.
fn metadata_status(error: &MetadataError) -> StatusCode {
    match error {
        MetadataError::RecordingNotFound { .. } => StatusCode::NOT_FOUND,
        MetadataError::NothingToSet => StatusCode::UNPROCESSABLE_ENTITY,
        MetadataError::CoverNotFound { .. } | MetadataError::Library { .. } => {
            StatusCode::BAD_GATEWAY
        }
    }
}

/// The outcome of a `SetMetadata` in the source's answer; `None` for any other answer.
fn outcome(answer: SourceResponse) -> Option<Result<(), MetadataError>> {
    match answer {
        SourceResponse::Recordings(RecordingsResponse::MetadataSet { .. }) => Some(Ok(())),
        SourceResponse::Recordings(RecordingsResponse::MetadataRefused { error }) => {
            Some(Err(error))
        }
        _ => None,
    }
}

/// Ask the node's recordings source to state `fields` about `id` (what `mdma recordings set`
/// does); the response that says why not when it does not.
#[allow(clippy::result_large_err)]
pub(super) async fn state_fields(
    state: &Arc<AppState>,
    id: RecordingId,
    fields: RecordingMetadata,
) -> Result<(), Response> {
    let Some(source) = source_with(state, Capability::Recordings).await else {
        return Err(fail(
            StatusCode::SERVICE_UNAVAILABLE,
            "the node's recordings source cannot be reached".to_string(),
        ));
    };
    let request = SourceRequest::Recordings(RecordingsRequest::SetMetadata { id, fields });
    match gw_with(state, STATEMENT_TIMEOUT, move |client| {
        ask_source(client, &source, &request, outcome)
    })
    .await?
    {
        Ok(Ok(())) => Ok(()),
        Ok(Err(refusal)) => Err(reply_response(refusal_reply(
            metadata_status(&refusal),
            &refusal,
        ))),
        Err(reply) => Err(reply_response(reply)),
    }
}

/// The recording `id` as the row the console sends it, as the library has it now.
pub(super) async fn row_response(state: &Arc<AppState>, id: RecordingId) -> Response {
    json_or_failure(
        lib(state, move |library| library.get_recording(&id))
            .await
            .map(|found| found.map(|info| ApiRecording::from(&info))),
    )
}

/// `PATCH /api/recordings/:id`: state the fields in the body, answer the updated row.
pub async fn patch(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<MetadataBody>,
) -> Response {
    let id = match parse_recording_id(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    let fields = match body.fields() {
        Ok(fields) => fields,
        Err(reply) => return reply_response(reply),
    };
    if let Err(response) = state_fields(&state, id, fields).await {
        return response;
    }
    row_response(&state, id).await
}

#[cfg(test)]
mod tests {
    use super::super::test_data::{node, recording, recording_id, usb};
    use crate::test_support::{body_json, send_json, test_app, test_app_with};
    use axum::http::StatusCode;
    use gateway_client::{SourceRequest, SourceResponse};
    use library_ipc_client::{ProtocolError, RecordingMetadata};
    use pretty_assertions::assert_eq;
    use recordings_facts::{RecordingArtist, RecordingDescription, RecordingGenre, RecordingTitle};
    use recordings_protocol::{MetadataError, RecordingsRequest, RecordingsResponse};
    use serde_json::json;

    fn path() -> String {
        format!("/api/recordings/{}", recording_id(1))
    }

    fn set() -> RecordingsResponse {
        RecordingsResponse::MetadataSet {
            id: recording_id(1),
        }
    }

    async fn patch(
        app: axum::Router,
        path: &str,
        body: serde_json::Value,
    ) -> axum::response::Response {
        send_json(app, "PATCH", path, Some(&body)).await
    }

    /// What the node's recordings source was asked to state.
    fn stated(gw: &crate::test_support::FakeGateway) -> Vec<RecordingMetadata> {
        gw.source_requests()
            .into_iter()
            .map(|(name, request)| {
                assert_eq!(name, usb());
                match request {
                    SourceRequest::Recordings(RecordingsRequest::SetMetadata { id, fields }) => {
                        assert_eq!(id, recording_id(1));
                        fields
                    }
                    other => panic!("{other:?}"),
                }
            })
            .collect()
    }

    /// The route waits as long as the CLI's `recordings set`, not the transport's 5 s: the source
    /// asks the library twice before it answers.
    #[test]
    fn stating_fields_waits_the_set_timeout_not_the_transport_default() {
        assert_eq!(super::STATEMENT_TIMEOUT, recordings_protocol::SET_TIMEOUT);
        assert!(super::STATEMENT_TIMEOUT > std::time::Duration::from_secs(5));
    }

    #[tokio::test]
    async fn the_fields_are_stated_to_the_recordings_source_and_the_row_comes_back() {
        let updated = recording(
            1,
            json!({"metadata": {"title": "Friday night", "artist": "DJ Roger", "genre": "techno", "description": "Two\nlines"}}),
        );
        let gw = node(set(), Ok(updated));
        let res = patch(
            test_app_with(gw.addr()),
            &path(),
            json!({"title": "Friday night", "artist": "DJ Roger", "genre": "techno", "description": "Two\nlines"}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["id"], recording_id(1).to_string());
        assert_eq!(body["title"], "Friday night");
        assert_eq!(body["artist"], "DJ Roger");
        assert_eq!(body["genre"], "techno");
        assert_eq!(body["description"], "Two\nlines");
        assert_eq!(body["cover_url"], json!(null));
        assert_eq!(
            stated(&gw),
            vec![RecordingMetadata {
                title: Some(RecordingTitle::new("Friday night").unwrap()),
                artist: Some(RecordingArtist::new("DJ Roger").unwrap()),
                genre: Some(RecordingGenre::new("techno").unwrap()),
                description: Some(RecordingDescription::new("Two\nlines").unwrap()),
                ..Default::default()
            }]
        );
    }

    /// The console states its budget to the gateway, which would otherwise cut the write off at
    /// its own default wait (#182).
    #[tokio::test]
    async fn the_statement_carries_the_set_timeout_as_its_reply_budget() {
        let gw = node(set(), Ok(recording(1, json!({}))));
        let res = patch(test_app_with(gw.addr()), &path(), json!({"title": "T"})).await;
        assert_eq!(res.status(), StatusCode::OK);
        let budgets: Vec<_> = gw
            .requests()
            .into_iter()
            .filter_map(|r| match r {
                gateway_client::GatewayRequest::Source { reply_within, .. } => Some(reply_within),
                _ => None,
            })
            .collect();
        assert_eq!(
            budgets,
            vec![Some(gateway_client::ReplyBudget::new(
                recordings_protocol::SET_TIMEOUT
            ))]
        );
    }

    #[test]
    fn the_recordings_budgets_fit_the_most_a_gateway_waits() {
        for budget in [
            recordings_protocol::SET_TIMEOUT,
            recordings_protocol::BIN_TIMEOUT,
            recordings_protocol::PURGE_TIMEOUT,
        ] {
            assert!(budget <= gateway_client::MAX_SOURCE_REPLY, "{budget:?}");
        }
    }

    #[tokio::test]
    async fn a_field_left_out_is_not_stated() {
        let gw = node(set(), Ok(recording(1, json!({}))));
        let res = patch(
            test_app_with(gw.addr()),
            &path(),
            json!({"genre": "  techno "}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            stated(&gw),
            vec![RecordingMetadata {
                genre: Some(RecordingGenre::new("techno").unwrap()),
                ..Default::default()
            }]
        );
    }

    #[tokio::test]
    async fn nothing_to_set_and_values_that_cannot_be_facts_are_422_and_nothing_is_stated() {
        let gw = node(set(), Ok(recording(1, json!({}))));
        for body in [
            json!({}),
            json!({"title": ""}),
            json!({"title": "   "}),
            json!({"genre": "a\u{7}b"}),
            json!({"title": "x".repeat(201)}),
            // The date and the cover are not stated here.
            json!({"date": "2026-03-14"}),
            json!({"cover": "sha256:ab"}),
        ] {
            let res = patch(test_app_with(gw.addr()), &path(), body.clone()).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        }
        let res = patch(test_app_with(gw.addr()), &path(), json!({})).await;
        let body = body_json(res).await;
        assert_eq!(body["reason"], "nothing_to_set");
        assert_eq!(body["error"], MetadataError::NothingToSet.to_string());
        let res = patch(test_app_with(gw.addr()), &path(), json!({"title": ""})).await;
        assert!(body_json(res).await["error"]
            .as_str()
            .unwrap()
            .starts_with("title"));
        assert_eq!(stated(&gw), vec![]);
    }

    #[tokio::test]
    async fn an_id_that_is_not_one_is_a_400() {
        let gw = node(set(), Ok(recording(1, json!({}))));
        let res = patch(
            test_app_with(gw.addr()),
            "/api/recordings/not-an-id",
            json!({"title": "x"}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(body_json(res).await["error"].is_string());
        assert_eq!(stated(&gw), vec![]);
    }

    #[tokio::test]
    async fn a_recording_the_source_does_not_know_is_404_with_its_reason() {
        let refused = RecordingsResponse::MetadataRefused {
            error: MetadataError::RecordingNotFound {
                id: recording_id(1),
            },
        };
        let gw = node(refused, Ok(recording(1, json!({}))));
        let res = patch(test_app_with(gw.addr()), &path(), json!({"title": "x"})).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            body_json(res).await,
            json!({
                "error": format!("no recording has the id {}", recording_id(1)),
                "reason": "recording_not_found",
                "id": recording_id(1).to_string(),
            })
        );
    }

    #[tokio::test]
    async fn a_library_the_source_could_not_use_is_502_with_its_reason() {
        let refused = RecordingsResponse::MetadataRefused {
            error: MetadataError::Library {
                message: "down".to_string(),
            },
        };
        let gw = node(refused, Ok(recording(1, json!({}))));
        let res = patch(test_app_with(gw.addr()), &path(), json!({"title": "x"})).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        let body = body_json(res).await;
        assert_eq!(body["reason"], "library");
        assert_eq!(body["message"], "down");
    }

    #[tokio::test]
    async fn a_gateway_that_cannot_be_reached_is_503() {
        let res = patch(test_app(), &path(), json!({"title": "x"})).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(body_json(res).await["error"].is_string());
    }

    #[tokio::test]
    async fn an_answer_that_is_not_the_one_asked_for_is_502() {
        // The source answers with something else.
        let gw = node(
            RecordingsResponse::Binned {
                id: recording_id(1),
            },
            Ok(recording(1, json!({}))),
        );
        let res = patch(test_app_with(gw.addr()), &path(), json!({"title": "x"})).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        assert!(body_json(res).await["error"].is_string());

        // The source states it, and the library then answers oddly.
        let gw = crate::test_support::FakeGateway::start(|request| match request {
            gateway_client::GatewayRequest::DescribeSources => {
                gateway_client::GatewayResponse::source_entries(vec![
                    gateway_client::SourceEntry::Described(super::super::test_data::description()),
                ])
            }
            gateway_client::GatewayRequest::Source { name, .. } => {
                gateway_client::GatewayResponse::source(
                    name.clone(),
                    &SourceResponse::Recordings(RecordingsResponse::MetadataSet {
                        id: recording_id(1),
                    }),
                )
            }
            _ => crate::test_support::library_ok(gateway_client::LibraryResponse::PlaylistDeleted),
        });
        let res = patch(test_app_with(gw.addr()), &path(), json!({"title": "x"})).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }

    #[tokio::test]
    async fn a_recording_the_library_does_not_know_after_the_write_is_404() {
        let gw = node(
            set(),
            Err(ProtocolError::RecordingNotFound {
                id: recording_id(1),
            }),
        );
        let res = patch(test_app_with(gw.addr()), &path(), json!({"title": "x"})).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }
}
