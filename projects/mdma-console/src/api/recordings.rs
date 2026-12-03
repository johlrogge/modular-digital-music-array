//! `PUT /api/recordings/covers`: the cover image of a recording (ADR-039, slice E4).
//!
//! The body is the image. It is accepted when its first bytes say JPEG or PNG and it is at most
//! [`COVER_MAX_BYTES`], and is written to `<recordings>/covers/<sha256>.<ext>` (the path is
//! `recordings_facts::TakeLayout::cover`), by a temporary file in the same directory and a rename,
//! so a reader never sees half an image and the same bytes land on the same file. The answer is the
//! hash; the client then states it as the recording's `recordings.cover` fact (a `SetMetadata` to
//! the node's recordings source), which is not done here: the console only serves bytes.
//!
//! The directory is made when it is missing. The console and mdma-usb both run as `mdma`, so the
//! files are readable by the service that will render with them without a shared group.

use super::{error_reply, respond};
use crate::AppState;
use axum::{body::Bytes, extract::State, http::StatusCode, response::Response};
use library_ipc_client::CanonicalHash;
use recordings_facts::{CoverKind, TakeLayout};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

/// The most bytes a cover may have.
pub const COVER_MAX_BYTES: usize = CoverKind::MAX_BYTES;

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

/// A cover that is held under `covers/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCover {
    pub hash: CanonicalHash,
    pub kind: CoverKind,
    /// Whether this call wrote the file: false when the same image was held already.
    pub created: bool,
}

/// Hold `bytes` in the covers directory of `layout` (made when it is missing), if they are a
/// cover. A refused cover leaves nothing behind, not even the directory.
pub fn store_cover(layout: &TakeLayout, bytes: &[u8]) -> Result<StoredCover, CoverError> {
    if bytes.len() > COVER_MAX_BYTES {
        return Err(CoverError::TooLarge);
    }
    let kind = CoverKind::detect(bytes).ok_or(CoverError::NotAnImage)?;
    let hash = audio_hash::content_hash_reader(bytes)
        .map_err(|e| CoverError::Io(format!("cannot hash the cover: {e}")))?;
    let covers = layout.covers();
    let dest = layout.cover(&hash, kind);
    let covers = covers.as_path();
    let io = |e: std::io::Error| CoverError::Io(format!("{}: {e}", covers.display()));

    // The name is the hash of the content: a file under it holds these bytes already.
    if dest.is_file() {
        return Ok(StoredCover {
            hash,
            kind,
            created: false,
        });
    }
    std::fs::create_dir_all(covers).map_err(io)?;
    // Written whole beside its place and renamed into it, so no reader sees part of an image
    // (a temporary file that is never renamed is removed when it is dropped).
    let mut temporary = tempfile::NamedTempFile::new_in(covers).map_err(io)?;
    temporary.write_all(bytes).map_err(io)?;
    // A temporary file is private to its owner; a cover is for every service to read.
    std::fs::set_permissions(temporary.path(), std::fs::Permissions::from_mode(0o644))
        .map_err(io)?;
    temporary.persist(&dest).map_err(|e| io(e.error))?;
    Ok(StoredCover {
        hash,
        kind,
        created: true,
    })
}

/// `PUT /api/recordings/covers`: hold the image in the body, answer its hash.
pub async fn put_cover(State(state): State<Arc<AppState>>, body: Bytes) -> Response {
    let layout = TakeLayout::under_music(&state.music_root);
    let stored = tokio::task::spawn_blocking(move || store_cover(&layout, &body)).await;
    let reply = match stored {
        Ok(Ok(stored)) => {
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
        }
        Ok(Err(e)) => error_reply(e.status(), e.to_string()),
        Err(e) => error_reply(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    respond(Ok(reply))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{body_json, send_put_bytes, test_app_in};
    use pretty_assertions::assert_eq;
    use std::path::Path;
    use std::time::{Duration, UNIX_EPOCH};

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

    fn sha256_hash(bytes: &[u8]) -> CanonicalHash {
        audio_hash::content_hash_reader(bytes).unwrap()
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
        let layout = TakeLayout::new(dir.path());

        let image = jpeg(100);
        let stored = store_cover(&layout, &image).unwrap();
        assert_eq!(stored.hash, sha256_hash(&image));
        assert_eq!(stored.kind, CoverKind::Jpeg);
        assert!(stored.created);
        let path = layout.cover(&stored.hash, CoverKind::Jpeg);
        assert_eq!(std::fs::read(&path).unwrap(), image);

        let image = png();
        let stored = store_cover(&layout, &image).unwrap();
        assert_eq!(stored.kind, CoverKind::Png);
        assert_eq!(
            std::fs::read(layout.cover(&sha256_hash(&image), CoverKind::Png)).unwrap(),
            image
        );
        // Nothing but the two covers: no temporary file is left.
        assert_eq!(names(&layout.covers()).len(), 2);
    }

    #[test]
    fn what_is_not_a_jpeg_or_png_is_refused_and_nothing_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let layout = TakeLayout::new(dir.path());
        for bytes in [
            b"GIF89a...".to_vec(),
            b"<svg></svg>".to_vec(),
            b"RIFF....WEBPVP8 ".to_vec(),
            vec![],
            vec![0xFF, 0xD8],
        ] {
            assert_eq!(
                store_cover(&layout, &bytes),
                Err(CoverError::NotAnImage),
                "{bytes:?}"
            );
        }
        assert_eq!(names(dir.path()), Vec::<String>::new());
    }

    #[test]
    fn a_cover_over_the_cap_is_refused_and_one_at_the_cap_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let layout = TakeLayout::new(dir.path());
        let at_cap = jpeg(COVER_MAX_BYTES - 4);
        assert_eq!(at_cap.len(), COVER_MAX_BYTES);
        assert!(store_cover(&layout, &at_cap).is_ok());
        let over = jpeg(COVER_MAX_BYTES - 3);
        assert_eq!(store_cover(&layout, &over), Err(CoverError::TooLarge));
        assert_eq!(names(&layout.covers()).len(), 1);
    }

    #[test]
    fn the_same_bytes_give_the_same_hash_and_the_file_is_not_written_again() {
        let dir = tempfile::tempdir().unwrap();
        let layout = TakeLayout::new(dir.path());
        let image = jpeg(64);
        let first = store_cover(&layout, &image).unwrap();
        assert!(first.created);
        let path = layout.cover(&first.hash, CoverKind::Jpeg);

        // An old modification time: a rewrite would change it.
        let long_ago = UNIX_EPOCH + Duration::from_secs(1_000_000);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();

        let second = store_cover(&layout, &image).unwrap();
        assert_eq!(second.hash, first.hash);
        assert!(!second.created);
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            long_ago
        );
        assert_eq!(names(&layout.covers()).len(), 1);
    }

    #[test]
    fn a_stored_cover_is_readable_by_others() {
        let dir = tempfile::tempdir().unwrap();
        let layout = TakeLayout::new(dir.path());
        let stored = store_cover(&layout, &png()).unwrap();
        let path = layout.cover(&stored.hash, CoverKind::Png);
        let mode = std::fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644);
    }

    #[test]
    fn a_missing_directory_is_made_and_a_refused_cover_does_not_make_it() {
        let dir = tempfile::tempdir().unwrap();
        let layout = TakeLayout::new(dir.path().join("recordings"));
        assert_eq!(store_cover(&layout, b"GIF89a"), Err(CoverError::NotAnImage));
        assert!(!layout.covers().exists());
        assert!(store_cover(&layout, &png()).unwrap().created);
        assert_eq!(names(&layout.covers()).len(), 1);
    }

    #[test]
    fn a_directory_that_cannot_be_made_is_an_error_naming_it_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the store's directory should go.
        let blocked = dir.path().join("blocked");
        std::fs::write(&blocked, b"not a directory").unwrap();
        let layout = TakeLayout::new(blocked);
        let Err(CoverError::Io(message)) = store_cover(&layout, &png()) else {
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
        let layout = TakeLayout::under_music(music.path());
        assert_eq!(
            std::fs::read(layout.cover(&hash, CoverKind::Png)).unwrap(),
            image
        );
        // The library's own cover-art is not touched.
        assert!(!music.path().join("cover-art").exists());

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
        let layout = TakeLayout::under_music(music.path());
        assert!(
            !layout.covers().exists() || names(&layout.covers()).is_empty(),
            "nothing was written for either"
        );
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
