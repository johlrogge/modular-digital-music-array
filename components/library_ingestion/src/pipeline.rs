//! Typestate pipeline for music ingestion
//!
//! Each stage takes ownership of the previous, preventing dangling path pointers.
//! Files are processed path-based (not loaded into memory).
//!
//! ```text
//! InboxFile → ClassifiedFile → ValidatedAudio → ExtractedTrack → IndexedTrack
//! ```

use music_facts::{ContentHash, FactSource, MusicValue};
use std::path::PathBuf;
use thiserror::Error;

/// Errors that can occur during ingestion
#[derive(Debug, Error)]
pub enum IngestError {
    #[error("File not found: {0}")]
    FileNotFound(PathBuf),

    #[error("Unsupported audio format: {0}")]
    UnsupportedFormat(String),

    #[error("Unsupported format: not accepted for library ingest")]
    NonIngestibleFormat,

    #[error("Failed to compute hash: {0}")]
    HashError(String),

    #[error("Failed to extract metadata: {0}")]
    MetadataError(String),

    #[error("Duplicate track (already indexed): {0}")]
    Duplicate(ContentHash),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

/// Something an ingest went on without (ADR-037). The library service maps it to the
/// protocol's typed `IngestWarning` for the ingest result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestWarning {
    /// The file's tags could not be read; it is stored without tag facts.
    TagsUnreadable { detail: String },
    /// An AIFF or WAV the encoder refused (it cannot be converted to FLAC and verified)
    /// is stored as it was. The name is kept for wire compatibility; it covers WAV too.
    StoredAsAiff { reason: String },
}

impl std::fmt::Display for IngestWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TagsUnreadable { detail } => {
                write!(f, "tags unreadable, stored without them ({detail})")
            }
            Self::StoredAsAiff { reason } => {
                write!(
                    f,
                    "not converted to FLAC, kept in its original format ({reason})"
                )
            }
        }
    }
}

/// Supported audio formats (defined in `audio_format`, re-exported so paths keep working).
pub use audio_format::AudioFormat;

// =============================================================================
// Stage 1: InboxFile - A file sitting in the inbox
// =============================================================================

/// A file in the inbox, not yet validated
pub struct InboxFile {
    pub path: PathBuf,
}

impl InboxFile {
    /// Create from a path in the inbox
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// Say what the file is by its name, reading none of it: it exists, and its extension
    /// is an audio format the library ingests. Quick, so a request may do it.
    pub fn classify(self) -> Result<ClassifiedFile, IngestError> {
        // Check file exists
        if !self.path.exists() {
            return Err(IngestError::FileNotFound(self.path));
        }

        // Detect format from extension
        let ext = self.path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let format = AudioFormat::from_extension(ext)
            .ok_or_else(|| IngestError::UnsupportedFormat(ext.to_string()))?;

        // Only ingestible formats are accepted
        if !format.is_ingestible() {
            return Err(IngestError::NonIngestibleFormat);
        }

        Ok(ClassifiedFile {
            path: self.path,
            format,
        })
    }

    /// [`classify`](Self::classify) and [`ClassifiedFile::hash`] in one go.
    pub fn validate(self) -> Result<ValidatedAudio, IngestError> {
        self.classify()?.hash()
    }
}

/// A file whose name says it is audio the library ingests, not read yet.
pub struct ClassifiedFile {
    pub path: PathBuf,
    pub format: AudioFormat,
}

impl ClassifiedFile {
    /// Compute the content hash (reads the whole file: not for a request thread).
    pub fn hash(self) -> Result<ValidatedAudio, IngestError> {
        // Streams the file, doesn't load it into memory
        let content_hash = compute_hash(&self.path)?;
        Ok(ValidatedAudio {
            path: self.path,
            format: self.format,
            content_hash,
        })
    }
}

// =============================================================================
// Stage 2: ValidatedAudio - Format verified, hash computed
// =============================================================================

/// A validated audio file with known format and content hash
pub struct ValidatedAudio {
    pub path: PathBuf,
    pub format: AudioFormat,
    pub content_hash: ContentHash,
}

impl ValidatedAudio {
    /// Extract metadata from the audio file
    /// Consumes self, transferring ownership to ExtractedTrack
    ///
    /// `library` is the source of the facts the library computes (file path, format,
    /// import time). `content` is the source of the facts the file's tags state.
    pub fn extract_metadata(
        self,
        library: &FactSource,
        content: &FactSource,
    ) -> Result<ExtractedTrack, IngestError> {
        // Only read metadata, not audio data
        let generated = crate::fact_generator::generate_facts_tolerant(
            &self.path,
            self.format,
            library,
            content,
        )?;

        Ok(ExtractedTrack {
            path: self.path,
            format: self.format,
            content_hash: self.content_hash,
            facts: generated.facts,
            warnings: generated.warnings,
        })
    }
}

// =============================================================================
// Stage 3: ExtractedTrack - Metadata extracted as facts
// =============================================================================

/// A track with extracted metadata facts
pub struct ExtractedTrack {
    pub path: PathBuf,
    pub format: AudioFormat,
    pub content_hash: ContentHash,
    pub facts: Vec<(MusicValue, FactSource)>,
    /// What the ingest went on without (unreadable tags of an AIFF blob); shown in
    /// the ingest result.
    pub warnings: Vec<IngestWarning>,
}

impl ExtractedTrack {
    /// Import the track into the library
    /// Moves file to blob storage and creates symlinks
    /// Consumes self, transferring ownership to IndexedTrack
    pub fn import(self, music_dir: &std::path::Path) -> Result<IndexedTrack, IngestError> {
        let hash_str = self
            .content_hash
            .as_str()
            .strip_prefix("sha256:")
            .unwrap_or(self.content_hash.as_str());

        // Blob path: /music/blobs/a1/b2c3d4...sha256.flac
        let blob_dir = music_dir.join("blobs").join(&hash_str[..2]);
        let blob_path = blob_dir.join(format!("{}.{}", hash_str, self.format.extension()));

        // Create blob directory
        std::fs::create_dir_all(&blob_dir)?;

        // Move file to blob storage (atomic rename, no data copy)
        std::fs::rename(&self.path, &blob_path)?;

        // Create human-readable symlink for debugging
        let symlink_path = create_symlink(&self.facts, &blob_path, music_dir)?;

        Ok(IndexedTrack {
            blob_path,
            symlink_path,
            content_hash: self.content_hash,
        })
    }
}

// =============================================================================
// Stage 4: IndexedTrack - File imported, ready for querying
// =============================================================================

/// A track that has been imported into the library
pub struct IndexedTrack {
    pub blob_path: PathBuf,
    pub symlink_path: Option<PathBuf>,
    pub content_hash: ContentHash,
}

// =============================================================================
// Helper functions
// =============================================================================

/// Compute SHA256 hash of file contents (streaming, not loading into memory):
/// the file's [`ContentHash`] (ADR-003).
pub fn compute_hash(path: &std::path::Path) -> Result<ContentHash, IngestError> {
    Ok(audio_hash::content_hash(path)?.into())
}

/// Create human-readable symlink in by-artist directory
fn create_symlink(
    facts: &[(MusicValue, FactSource)],
    blob_path: &std::path::Path,
    music_dir: &std::path::Path,
) -> Result<Option<PathBuf>, IngestError> {
    // Extract artist/album/title from facts
    let mut artist = None;
    let mut album = None;
    let mut title = None;
    let mut track_num = None;

    for (value, _source) in facts {
        match value {
            MusicValue::Artist(a) => artist = Some(a.as_str().to_string()),
            MusicValue::Album(a) => album = Some(a.as_str().to_string()),
            MusicValue::Title(t) => title = Some(t.as_str().to_string()),
            MusicValue::TrackNumber(n) => track_num = Some(n.value()),
            _ => {}
        }
    }

    // Need at least artist and title for symlink
    let (artist, title) = match (artist, title) {
        (Some(a), Some(t)) => (a, t),
        _ => return Ok(None), // Can't create symlink without artist/title
    };

    // Build symlink path: /music/by-artist/Artist/Album/01 - Title.flac
    let album_str = album.unwrap_or_else(|| "Unknown Album".to_string());
    let symlink_dir = music_dir.join("by-artist").join(&artist).join(&album_str);

    // Filename: "01 - Title.flac" or just "Title.flac"
    let filename = match track_num {
        Some(n) => format!(
            "{:02} - {}.{}",
            n,
            title,
            blob_path.extension().unwrap_or_default().to_string_lossy()
        ),
        None => format!(
            "{}.{}",
            title,
            blob_path.extension().unwrap_or_default().to_string_lossy()
        ),
    };

    let symlink_path = symlink_dir.join(&filename);

    // Create directory
    std::fs::create_dir_all(&symlink_dir)?;

    // Compute relative path from symlink to blob
    let relative_blob =
        pathdiff::diff_paths(blob_path, &symlink_dir).unwrap_or_else(|| blob_path.to_path_buf());

    // Create symlink (ignore if exists - could be re-import)
    match std::os::unix::fs::symlink(&relative_blob, &symlink_path) {
        Ok(()) => Ok(Some(symlink_path)),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(Some(symlink_path)),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    #[rstest]
    #[case(AudioFormat::Flac, true)]
    #[case(AudioFormat::Mp3, true)]
    #[case(AudioFormat::Wav, true)]
    #[case(AudioFormat::M4a, true)]
    #[case(AudioFormat::Aiff, true)]
    fn audio_format_is_ingestible(#[case] format: AudioFormat, #[case] expected: bool) {
        assert_eq!(format.is_ingestible(), expected);
    }

    #[test]
    fn ingestible_extensions_are_derived_and_include_both_aiff_spellings() {
        let exts = AudioFormat::ingestible_extensions();
        for ext in ["flac", "mp3", "wav", "m4a", "aiff", "aif"] {
            assert!(exts.contains(&ext), "{ext} missing from {exts:?}");
        }
        // Every listed extension maps back to an ingestible format, case-insensitively.
        for ext in exts {
            let format = AudioFormat::from_extension(&ext.to_uppercase()).unwrap();
            assert!(format.is_ingestible());
        }
    }

    #[rstest]
    #[case("flac", Some(AudioFormat::Flac))]
    #[case("FLAC", Some(AudioFormat::Flac))]
    #[case("mp3", Some(AudioFormat::Mp3))]
    #[case("aiff", Some(AudioFormat::Aiff))]
    #[case("aif", Some(AudioFormat::Aiff))]
    #[case("wav", Some(AudioFormat::Wav))]
    #[case("m4a", Some(AudioFormat::M4a))]
    #[case("M4A", Some(AudioFormat::M4a))]
    #[case("ogg", None)]
    fn audio_format_from_extension(#[case] ext: &str, #[case] expected: Option<AudioFormat>) {
        assert_eq!(AudioFormat::from_extension(ext), expected);
    }

    /// An AIFF the encoder refuses is stored as an AIFF blob even when its tags
    /// cannot be read (ADR-037).
    #[test]
    fn aiff_with_unreadable_tags_extracts_and_imports_with_a_warning() {
        use audio_fixtures::testkit::{comt_payload, id3, AiffBuilder};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("01 - Yagya - Empty Streets.aiff");
        let bytes = AiffBuilder::new()
            .frames(4_410)
            .chunk(b"COMT", comt_payload())
            .id3(id3::full_tag(id3::Id3Version::V24))
            .build();
        std::fs::write(&path, &bytes).unwrap();
        let validated = InboxFile::new(path.clone()).validate().unwrap();
        assert_eq!(validated.format, AudioFormat::Aiff);
        let library = FactSource::new("mdma-library", "test", "FilesystemScan");
        let content = FactSource::new("a-client", "test", "Client");

        let extracted = validated.extract_metadata(&library, &content).unwrap();
        assert!(matches!(
            extracted.warnings.as_slice(),
            [IngestWarning::TagsUnreadable { .. }]
        ));
        assert!(extracted
            .facts
            .iter()
            .any(|(v, _)| matches!(v, MusicValue::Title(t) if t.as_str() == "Empty Streets")));

        let music = dir.path().join("music");
        let indexed = extracted.import(&music).unwrap();
        assert_eq!(std::fs::read(&indexed.blob_path).unwrap(), bytes);
        assert_eq!(indexed.blob_path.extension().unwrap(), "aiff");
    }

    /// `classify` says what the name says and reads none of the file: an unreadable one
    /// (no permission to read it) is still classified, and only `hash` fails.
    #[test]
    fn classify_reads_no_file_and_hash_does() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.flac");
        std::fs::write(&path, b"not audio").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable = std::fs::File::open(&path).is_ok(); // root reads anything

        let classified = InboxFile::new(path.clone()).classify().unwrap();
        assert_eq!(classified.format, AudioFormat::Flac);
        if !readable {
            assert!(classified.hash().is_err());
        }
        assert!(matches!(
            InboxFile::new(dir.path().join("gone.flac")).classify(),
            Err(IngestError::FileNotFound(_))
        ));
        std::fs::write(dir.path().join("n.txt"), b"x").unwrap();
        assert!(matches!(
            InboxFile::new(dir.path().join("n.txt")).classify(),
            Err(IngestError::UnsupportedFormat(_))
        ));
    }

    #[test]
    fn validate_accepts_wav() {
        let dir = tempfile::tempdir().unwrap();
        let wav_path = dir.path().join("track.wav");
        std::fs::write(&wav_path, b"RIFF fake wav data").unwrap();

        let inbox = InboxFile::new(wav_path);
        let result = inbox.validate();

        // WAV is now ingestible; validate should NOT return NonIngestibleFormat
        assert!(
            !matches!(result, Err(IngestError::NonIngestibleFormat)),
            "WAV files should no longer be rejected with NonIngestibleFormat"
        );
    }

    #[test]
    fn validate_accepts_m4a() {
        let dir = tempfile::tempdir().unwrap();
        let m4a_path = dir.path().join("track.m4a");
        std::fs::write(&m4a_path, b"\x00\x00\x00\x20ftyp fake m4a data").unwrap();

        let inbox = InboxFile::new(m4a_path);
        let result = inbox.validate();

        // M4A is ingestible; validate should NOT return NonIngestibleFormat
        assert!(
            !matches!(result, Err(IngestError::NonIngestibleFormat)),
            "M4A files should be accepted and not rejected with NonIngestibleFormat"
        );
    }

    #[rstest]
    #[case("track.aiff")]
    #[case("track.AIF")]
    fn validate_accepts_aiff(#[case] name: &str) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, b"FORM fake aiff data").unwrap();

        let validated = InboxFile::new(path).validate().unwrap();
        assert_eq!(validated.format, AudioFormat::Aiff);
    }

    #[test]
    fn validate_rejects_an_unknown_extension() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.ogg");
        std::fs::write(&path, b"OggS").unwrap();
        assert!(matches!(
            InboxFile::new(path).validate(),
            Err(IngestError::UnsupportedFormat(_))
        ));
    }
}
