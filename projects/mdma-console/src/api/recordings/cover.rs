//! The cover image of a recording (ADR-039, slice E4): `PUT /api/recordings/covers` holds an
//! image and answers its hash; `PUT /api/recordings/:id/cover` holds it and makes it the
//! recording's cover in one request ([`put_recording_cover`]).
//!
//! In both the body is the image. It is accepted when its first bytes say JPEG or PNG and it is at most
//! [`COVER_MAX_BYTES`], and is held by the shared cover store (ADR-042, `cover_store`) as
//! `<music>/covers/<sha256>.<ext>`: written whole by a temporary file and a rename, so a reader
//! never sees half an image and the same bytes land on the same file. The answer is the hash; the
//! client then states it as the recording's `recordings.cover` fact (a `SetMetadata` to the
//! node's recordings source), which is not done here: the console only serves bytes.
//!
//! The store makes its directory when it is missing. The console, mdma-usb and the library all
//! run as `mdma`, so the files are readable by the service that will use them without a shared
//! group.

use crate::api::{error_reply, failure_response, lib, reply_response, respond, Reply};
use crate::AppState;
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::StatusCode,
    response::Response,
};
use cover_store::{
    check_upload, CoverStore, PutError, StoredCover, UploadRefusal, MAX_UPLOAD_BYTES,
};
use library_ipc_client::RecordingMetadata;
use recordings_facts::RecordingCover;
use std::sync::Arc;

/// The most bytes a cover may have.
pub const COVER_MAX_BYTES: usize = MAX_UPLOAD_BYTES as usize;

/// Why a cover was not stored.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CoverError {
    #[error("a cover may be at most 20 MB")]
    TooLarge,
    #[error("a cover must be a JPEG or a PNG image")]
    NotAnImage,
    #[error("cannot store the cover: {0}")]
    Io(String),
}

impl CoverError {
    fn status(&self) -> StatusCode {
        match self {
            CoverError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            CoverError::NotAnImage => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            CoverError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

/// Hold `bytes` in `store`, if they are an image a person may upload (a JPEG or PNG of at most
/// [`COVER_MAX_BYTES`]). A refused cover leaves nothing behind, not even the directory.
pub fn store_cover(store: &CoverStore, bytes: &[u8]) -> Result<StoredCover, CoverError> {
    check_upload(bytes.len() as u64, bytes).map_err(|refusal| match refusal {
        UploadRefusal::TooLarge => CoverError::TooLarge,
        UploadRefusal::NotAnImage => CoverError::NotAnImage,
    })?;
    store.put(bytes).map_err(|e| match e {
        PutError::UnknownKind => CoverError::NotAnImage,
        PutError::Io { path, source } => CoverError::Io(format!("{}: {source}", path.display())),
    })
}

/// Hold the uploaded `body` in the node's cover store, on a blocking thread. The reply says why
/// not ([`CoverError`]).
pub(super) async fn store_upload(state: &AppState, body: Bytes) -> Result<StoredCover, Reply> {
    let store = CoverStore::under_music(&state.music_root);
    match tokio::task::spawn_blocking(move || store_cover(&store, &body)).await {
        Ok(Ok(stored)) => Ok(stored),
        Ok(Err(e)) => Err(error_reply(e.status(), e.to_string())),
        Err(e) => Err(error_reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
        )),
    }
}

/// `PUT /api/recordings/covers`: hold the image in the body, answer its hash.
pub async fn put_cover(State(state): State<Arc<AppState>>, body: Bytes) -> Response {
    let reply = store_upload(&state, body).await.map(|stored| {
        let status = if stored.created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        };
        (
            status,
            serde_json::json!({
                "hash": stored.hash.as_str(),
                "kind": stored.kind.media_type(),
                "created": stored.created,
            }),
        )
    });
    respond(Ok(reply.unwrap_or_else(|reply| reply)))
}

/// `PUT /api/recordings/:id/cover`: the image in the body becomes the recording's cover, in one
/// request: it is held by the cover store as `PUT /api/recordings/covers` does, then its hash is
/// stated as the recording's `cover` fact (`mdma recordings set --cover`). The answer is the
/// updated row, with its `cover_url`.
///
/// The recording is looked up first, so no image is kept for one that is not there (404); an image
/// that is not a JPEG or PNG, or is over the cap, is refused (415, 413) before any fact is stated.
/// The failures of the statement are those of `PATCH /api/recordings/:id`. A cover is not cleared
/// here: the fact is latest-wins and has no empty value.
pub async fn put_recording_cover(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let id = match super::parse_recording_id(&id) {
        Ok(id) => id,
        Err(response) => return response,
    };
    match lib(&state, move |library| library.get_recording(&id)).await {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => return failure_response(e),
        Err(response) => return response,
    }
    let stored = match store_upload(&state, body).await {
        Ok(stored) => stored,
        Err(reply) => return reply_response(reply),
    };
    let fields = RecordingMetadata {
        cover: Some(RecordingCover(stored.hash)),
        ..Default::default()
    };
    if let Err(response) = super::metadata::state_fields(&state, id, fields).await {
        return response;
    }
    super::metadata::row_response(&state, id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{body_json, send_put_bytes, test_app_in};
    use cover_store::{CoverHash, CoverKind};
    use pretty_assertions::assert_eq;
    use std::path::Path;

    fn jpeg(extra: usize) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xE0];
        bytes.extend(std::iter::repeat_n(7, extra));
        bytes
    }

    fn png() -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        bytes.extend_from_slice(b"rest of the image");
        bytes
    }

    fn sha256_hash(bytes: &[u8]) -> CoverHash {
        CoverHash::from(audio_hash::content_hash_reader(bytes).unwrap())
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_jpeg_is_held_under_its_hash_and_a_png_under_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());

        let image = jpeg(100);
        let stored = store_cover(&store, &image).unwrap();
        assert_eq!(stored.hash, sha256_hash(&image));
        assert_eq!(stored.kind, CoverKind::Jpeg);
        assert!(stored.created);
        let path = store.path(&stored.hash, CoverKind::Jpeg);
        assert_eq!(std::fs::read(&path).unwrap(), image);

        let image = png();
        let stored = store_cover(&store, &image).unwrap();
        assert_eq!(stored.kind, CoverKind::Png);
        assert_eq!(
            std::fs::read(store.path(&sha256_hash(&image), CoverKind::Png)).unwrap(),
            image
        );
        // Nothing but the two covers: no temporary file is left.
        assert_eq!(names(store.dir()).len(), 2);
    }

    #[test]
    fn what_is_not_a_jpeg_or_png_is_refused_and_nothing_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        // The store holds a GIF or a WebP, but a person may not upload one.
        for bytes in [
            b"GIF89a...".to_vec(),
            b"<svg></svg>".to_vec(),
            b"RIFF\0\0\0\0WEBPVP8 ".to_vec(),
            vec![],
            vec![0xFF, 0xD8],
        ] {
            assert_eq!(
                store_cover(&store, &bytes),
                Err(CoverError::NotAnImage),
                "{bytes:?}"
            );
        }
        assert_eq!(names(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn a_cover_over_the_cap_is_refused_and_one_at_the_cap_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        let at_cap = jpeg(COVER_MAX_BYTES - 4);
        assert_eq!(at_cap.len(), COVER_MAX_BYTES);
        assert!(store_cover(&store, &at_cap).is_ok());
        let over = jpeg(COVER_MAX_BYTES - 3);
        assert_eq!(store_cover(&store, &over), Err(CoverError::TooLarge));
        assert_eq!(names(store.dir()).len(), 1);
    }

    #[test]
    fn a_refused_cover_does_not_make_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let store = CoverStore::under_music(dir.path());
        assert_eq!(store_cover(&store, b"GIF89a"), Err(CoverError::NotAnImage));
        assert!(!store.dir().exists());
        assert!(store_cover(&store, &png()).unwrap().created);
        assert_eq!(names(store.dir()).len(), 1);
    }

    #[test]
    fn a_directory_that_cannot_be_made_is_an_error_naming_it_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the store's directory should go.
        let blocked = dir.path().join("blocked");
        std::fs::write(&blocked, b"not a directory").unwrap();
        let store = CoverStore::new(blocked);
        let Err(CoverError::Io(message)) = store_cover(&store, &png()) else {
            panic!("expected an Io error");
        };
        assert!(message.contains("blocked"), "{message}");
    }

    #[tokio::test]
    async fn the_route_makes_the_directory_stores_the_image_and_answers_its_hash() {
        let music = tempfile::tempdir().unwrap();
        let image = png();
        let res = send_put_bytes(
            test_app_in(music.path()),
            "/api/recordings/covers",
            image.clone(),
        )
        .await;
        assert_eq!(res.status(), StatusCode::CREATED);
        let hash = sha256_hash(&image);
        assert_eq!(
            body_json(res).await,
            serde_json::json!({
                "hash": hash.as_str(),
                "kind": "image/png",
                "created": true,
            })
        );
        let store = CoverStore::under_music(music.path());
        assert_eq!(store.dir(), music.path().join("covers"));
        assert_eq!(
            std::fs::read(store.path(&hash, CoverKind::Png)).unwrap(),
            image
        );
        // Neither the library's own cover-art nor the old recordings/covers is touched.
        assert!(!music.path().join("cover-art").exists());
        assert!(!music.path().join("recordings").exists());

        // Again: the same hash, and 200 as nothing was written.
        let res = send_put_bytes(test_app_in(music.path()), "/api/recordings/covers", image).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await["created"], serde_json::json!(false));
    }

    #[tokio::test]
    async fn the_route_refuses_a_non_image_with_415_and_an_oversize_body_with_413() {
        let music = tempfile::tempdir().unwrap();
        let res = send_put_bytes(
            test_app_in(music.path()),
            "/api/recordings/covers",
            b"GIF89a".to_vec(),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(
            body_json(res).await,
            serde_json::json!({"error": "a cover must be a JPEG or a PNG image"})
        );

        let res = send_put_bytes(
            test_app_in(music.path()),
            "/api/recordings/covers",
            jpeg(COVER_MAX_BYTES),
        )
        .await;
        assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let store = CoverStore::under_music(music.path());
        assert!(
            !store.dir().exists() || names(store.dir()).is_empty(),
            "nothing was written for either"
        );
    }

    mod for_a_recording {
        use super::super::super::test_data::{node, recording, recording_id, usb};
        use super::*;
        use crate::test_support::{test_state_in, FakeGateway};
        use gateway_client::SourceRequest;
        use library_ipc_client::ProtocolError;
        use pretty_assertions::assert_eq;
        use recordings_facts::RecordingCover;
        use recordings_protocol::{MetadataError, RecordingsRequest, RecordingsResponse};
        use serde_json::json;

        fn path() -> String {
            format!("/api/recordings/{}/cover", recording_id(1))
        }

        fn set() -> RecordingsResponse {
            RecordingsResponse::MetadataSet {
                id: recording_id(1),
            }
        }

        async fn put(
            gw: &FakeGateway,
            music: &Path,
            path: &str,
            image: Vec<u8>,
        ) -> axum::response::Response {
            let app = crate::app(test_state_in(gw.addr(), music.to_path_buf()));
            send_put_bytes(app, path, image).await
        }

        /// What the source was asked to state, and the library asked for.
        fn asked(gw: &FakeGateway) -> (Vec<RecordingMetadata>, usize) {
            let stated = gw
                .source_requests()
                .into_iter()
                .map(|(name, request)| {
                    assert_eq!(name, usb());
                    match request {
                        SourceRequest::Recordings(RecordingsRequest::SetMetadata {
                            id,
                            fields,
                        }) => {
                            assert_eq!(id, recording_id(1));
                            fields
                        }
                        other => panic!("{other:?}"),
                    }
                })
                .collect();
            let lookups = gw
                .requests()
                .iter()
                .filter(|r| matches!(r, gateway_client::GatewayRequest::Library { .. }))
                .count();
            (stated, lookups)
        }

        use library_ipc_client::RecordingMetadata;

        #[tokio::test]
        async fn the_image_is_stored_its_hash_is_stated_and_the_row_has_the_cover_url() {
            let music = tempfile::tempdir().unwrap();
            let image = png();
            let hash = sha256_hash(&image);
            let with_cover = recording(1, json!({"metadata": {"cover": hash.as_str()}}));
            let gw = node(set(), Ok(with_cover));

            let res = put(&gw, music.path(), &path(), image.clone()).await;
            assert_eq!(res.status(), StatusCode::OK);
            let body = body_json(res).await;
            assert_eq!(body["id"], recording_id(1).to_string());
            assert_eq!(body["cover_url"], format!("/covers/{}", hash.hex()));

            let store = CoverStore::under_music(music.path());
            assert_eq!(
                std::fs::read(store.path(&hash, CoverKind::Png)).unwrap(),
                image
            );
            assert_eq!(
                asked(&gw).0,
                vec![RecordingMetadata {
                    cover: Some(RecordingCover(hash)),
                    ..Default::default()
                }]
            );
        }

        #[tokio::test]
        async fn a_bad_image_is_refused_before_anything_is_stated_or_kept() {
            let music = tempfile::tempdir().unwrap();
            let gw = node(set(), Ok(recording(1, json!({}))));

            let res = put(&gw, music.path(), &path(), b"GIF89a".to_vec()).await;
            assert_eq!(res.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
            assert!(body_json(res).await["error"].is_string());
            assert_eq!(asked(&gw).0, vec![]);
            assert!(!CoverStore::under_music(music.path()).dir().exists());
        }

        #[tokio::test]
        async fn a_recording_that_is_not_there_is_404_and_no_image_is_kept() {
            let music = tempfile::tempdir().unwrap();
            let gw = node(
                set(),
                Err(ProtocolError::RecordingNotFound {
                    id: recording_id(1),
                }),
            );
            let res = put(&gw, music.path(), &path(), png()).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND);
            assert_eq!(asked(&gw).0, vec![]);
            assert!(!CoverStore::under_music(music.path()).dir().exists());
        }

        #[tokio::test]
        async fn a_source_that_refuses_the_fact_is_answered_with_its_reason() {
            let music = tempfile::tempdir().unwrap();
            let refused = RecordingsResponse::MetadataRefused {
                error: MetadataError::RecordingNotFound {
                    id: recording_id(1),
                },
            };
            let gw = node(refused, Ok(recording(1, json!({}))));
            let res = put(&gw, music.path(), &path(), png()).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND);
            assert_eq!(body_json(res).await["reason"], "recording_not_found");
        }

        #[tokio::test]
        async fn an_id_that_is_not_one_is_a_400_and_a_gateway_that_is_down_a_503() {
            let music = tempfile::tempdir().unwrap();
            let gw = node(set(), Ok(recording(1, json!({}))));
            let res = put(&gw, music.path(), "/api/recordings/nope/cover", png()).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST);
            assert_eq!(asked(&gw), (vec![], 0));

            let res = send_put_bytes(test_app_in(music.path()), &path(), png()).await;
            assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert!(!CoverStore::under_music(music.path()).dir().exists());
        }
    }

    #[tokio::test]
    async fn only_put_is_allowed() {
        let music = tempfile::tempdir().unwrap();
        let res = crate::test_support::send_get(
            test_app_in(music.path()),
            "/api/recordings/covers",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
    }
}
