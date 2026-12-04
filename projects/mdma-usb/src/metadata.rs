//! Stating what a recording is called and described as (ADR-039, slice E4).
//!
//! The fields of a `SetMetadata` are written to the recordings layer as latest-wins facts, in one
//! batch. The fold that reads them back is `library_projection::recordings`; nothing here reads a
//! value back or folds it.

use crate::import::library::RecordingsLibrary;
use cover_store::CoverStore;
use music_facts::Subject;
use music_primitives::RecordingId;
use recordings_protocol::{MetadataError, RecordingMetadata, RecordingsResponse};
use std::sync::Arc;

/// Answers `SetMetadata`: the library to write to and the cover store a `cover` fact names.
/// Not part of the import supervisor: it touches no import, and runs while one does.
pub struct MetadataWriter {
    library: Arc<dyn RecordingsLibrary>,
    covers: CoverStore,
}

impl MetadataWriter {
    pub fn new(library: Arc<dyn RecordingsLibrary>, covers: CoverStore) -> Self {
        Self { library, covers }
    }

    /// The answer to a `SetMetadata` of `fields` about `id`.
    pub fn handle(&self, id: RecordingId, fields: &RecordingMetadata) -> RecordingsResponse {
        match set_metadata(&*self.library, &self.covers, id, fields) {
            Ok(()) => RecordingsResponse::MetadataSet { id },
            Err(error) => RecordingsResponse::MetadataRefused { error },
        }
    }
}

/// Write the facts of `fields` about the recording `id`, as the user's edit. A recording the layer
/// holds no fact about is not made up by a title, a cover that is not held under `covers/` is not
/// stated, and a request with no field says so instead of writing nothing.
///
/// Running it again is harmless: each fact is latest-wins, so the same fields written twice fold
/// to what once did (a client that timed out may simply ask again).
pub fn set_metadata(
    library: &dyn RecordingsLibrary,
    covers: &CoverStore,
    id: RecordingId,
    fields: &RecordingMetadata,
) -> Result<(), MetadataError> {
    let library_error = |message: String| MetadataError::Library { message };
    if fields.is_empty() {
        return Err(MetadataError::NothingToSet);
    }
    let known = library
        .list_recordings()
        .map_err(|e| library_error(e.to_string()))?
        .iter()
        .any(|recording| recording.id == id);
    if !known {
        return Err(MetadataError::RecordingNotFound { id });
    }
    if let Some(cover) = &fields.cover {
        if covers.find(&cover.0).is_none() {
            return Err(MetadataError::CoverNotFound {
                hash: cover.0.clone(),
            });
        }
    }
    let facts = fields.facts().map_err(|e| library_error(e.to_string()))?;
    library
        .write_user_edit(Subject::Recording(id), facts)
        .map_err(|e| library_error(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::library::fake::FakeLibrary;
    use cover_store::CoverHash;
    use music_primitives::CanonicalHash;
    use pretty_assertions::assert_eq;
    use recordings_facts::{RecordingCover, RecordingParts, RecordingsFact};
    use uuid::Uuid;

    fn id(n: u128) -> RecordingId {
        RecordingId::new(Uuid::from_u128(n))
    }

    /// A library that holds the recording `n`, as an import leaves it.
    fn library_with(n: u128) -> FakeLibrary {
        let library = FakeLibrary::new();
        library
            .write(
                Subject::Recording(id(n)),
                vec![RecordingParts(vec![]).encode().unwrap()],
            )
            .unwrap();
        library
    }

    fn fields() -> RecordingMetadata {
        RecordingMetadata {
            title: Some("Friday night".parse().unwrap()),
            genre: Some("Techno".parse().unwrap()),
            date: Some("2026-03-20".parse().unwrap()),
            ..RecordingMetadata::default()
        }
    }

    /// An empty store: no cover is held.
    fn store() -> (tempfile::TempDir, CoverStore) {
        let dir = tempfile::tempdir().unwrap();
        let covers = CoverStore::under_music(dir.path());
        (dir, covers)
    }

    /// Hold `bytes` in `covers` and say what they are: the hash a fact would carry.
    fn held(covers: &CoverStore, bytes: &[u8]) -> CoverHash {
        covers.put(bytes).unwrap().hash
    }

    fn cover_hash() -> CoverHash {
        CoverHash::from(CanonicalHash::from_sha256([0xcd; 32]))
    }

    #[test]
    fn the_fields_given_are_written_as_one_batch_and_fold_back() {
        let library = library_with(1);
        let (_dir, covers) = store();
        set_metadata(&library, &covers, id(1), &fields()).unwrap();

        let writes = library.writes();
        assert_eq!(writes.len(), 2, "the import's write and this one");
        assert_eq!(writes[1].entity, id(1).entity());
        assert_eq!(
            writes[1].keys,
            ["recordings.title", "recordings.genre", "recordings.date"]
        );
        let info = library.projection().recording(&id(1)).unwrap();
        assert_eq!(info.metadata, fields());
        assert_eq!(info.date(), fields().date);
    }

    #[test]
    fn an_edit_is_written_as_the_user_and_the_import_as_the_importer() {
        let library = library_with(1);
        let (_dir, covers) = store();
        set_metadata(&library, &covers, id(1), &fields()).unwrap();
        let sources = library.sources();
        assert_eq!(sources.len(), 4, "the import's fact and three edits");
        assert_eq!(sources[0].tool, "mdma-usb");
        assert_eq!(sources[0].origin.kind, "Import");
        for edit in &sources[1..] {
            assert!(edit.same_source(&library_ipc_protocol::user_fact_source("0")));
        }
    }

    #[test]
    fn the_same_request_twice_folds_to_what_once_did() {
        let library = library_with(1);
        let (_dir, covers) = store();
        set_metadata(&library, &covers, id(1), &fields()).unwrap();
        let once = library.projection().recording(&id(1)).unwrap().metadata;
        set_metadata(&library, &covers, id(1), &fields()).unwrap();
        assert_eq!(
            library.projection().recording(&id(1)).unwrap().metadata,
            once
        );
    }

    #[test]
    fn a_cover_nobody_uploaded_is_refused_and_nothing_is_written() {
        let library = library_with(1);
        let (_dir, covers) = store();
        let with_cover = RecordingMetadata {
            cover: Some(RecordingCover(cover_hash())),
            ..fields()
        };
        assert_eq!(
            set_metadata(&library, &covers, id(1), &with_cover),
            Err(MetadataError::CoverNotFound { hash: cover_hash() })
        );
        assert_eq!(library.writes().len(), 1);
    }

    #[test]
    fn a_cover_that_is_held_is_accepted_whichever_its_kind() {
        let images: [&[u8]; 4] = [
            &[0xFF, 0xD8, 0xFF, 0xE0, 1],
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 2],
            b"GIF89a image",
            b"RIFF\0\0\0\0WEBPVP8 ",
        ];
        for image in images {
            let library = library_with(1);
            let (_dir, covers) = store();
            let hash = held(&covers, image);
            let with_cover = RecordingMetadata {
                cover: Some(RecordingCover(hash)),
                ..RecordingMetadata::default()
            };
            set_metadata(&library, &covers, id(1), &with_cover).unwrap();
            assert_eq!(
                library
                    .projection()
                    .recording(&id(1))
                    .unwrap()
                    .metadata
                    .cover,
                with_cover.cover
            );
        }
    }

    #[test]
    fn a_later_request_replaces_only_the_fields_it_gives() {
        let library = library_with(1);
        let (_dir, covers) = store();
        set_metadata(&library, &covers, id(1), &fields()).unwrap();
        let later = RecordingMetadata {
            title: Some("Saturday".parse().unwrap()),
            ..RecordingMetadata::default()
        };
        set_metadata(&library, &covers, id(1), &later).unwrap();
        let metadata = library.projection().recording(&id(1)).unwrap().metadata;
        assert_eq!(metadata.title, later.title);
        assert_eq!(metadata.genre, fields().genre);
        assert_eq!(metadata.date, fields().date);
    }

    #[test]
    fn a_recording_nobody_stated_is_not_found_and_nothing_is_written() {
        let library = library_with(1);
        let (_dir, covers) = store();
        assert_eq!(
            set_metadata(&library, &covers, id(2), &fields()),
            Err(MetadataError::RecordingNotFound { id: id(2) })
        );
        assert_eq!(library.writes().len(), 1);
    }

    #[test]
    fn a_request_with_no_field_is_refused_without_asking_the_library() {
        let library = library_with(1);
        let (_dir, covers) = store();
        assert_eq!(
            set_metadata(&library, &covers, id(1), &RecordingMetadata::default()),
            Err(MetadataError::NothingToSet)
        );
        assert_eq!(library.asks(), Vec::<String>::new());
        assert_eq!(library.writes().len(), 1);
    }

    #[test]
    fn a_library_that_is_down_is_the_refusal_with_its_text() {
        let library = library_with(1);
        let (_dir, covers) = store();
        library.fail_reads(true);
        assert_eq!(
            set_metadata(&library, &covers, id(1), &fields()),
            Err(MetadataError::Library {
                message: "the library is down".into()
            })
        );
        library.fail_reads(false);
        library.fail_writes(true);
        assert_eq!(
            set_metadata(&library, &covers, id(1), &fields()),
            Err(MetadataError::Library {
                message: "the library is down".into()
            })
        );
        assert_eq!(library.writes().len(), 1, "nothing of the request landed");
    }
}
