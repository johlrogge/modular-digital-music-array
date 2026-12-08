use lofty::{Accessor, AudioFile, ItemKey, LoftyError, Probe, TaggedFileExt};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;
use tag_vocabulary::field_text;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum MetadataError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Lofty error: {0}")]
    Lofty(#[from] LoftyError),

    #[error("Metadata not found: {0}")]
    NotFound(String),

    #[error("Parse error: {0}")]
    ParseError(String),
}

/// Picture type corresponding to the embedded picture's role.
///
/// This is a local enum that mirrors the relevant variants of lofty's
/// `PictureType` without leaking lofty types into the public API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureType {
    CoverFront,
    CoverBack,
    Other,
}

impl From<lofty::PictureType> for PictureType {
    fn from(pt: lofty::PictureType) -> Self {
        match pt {
            lofty::PictureType::CoverFront => PictureType::CoverFront,
            lofty::PictureType::CoverBack => PictureType::CoverBack,
            _ => PictureType::Other,
        }
    }
}

impl PictureType {
    /// Convert back to lofty's `PictureType` for use when writing tags.
    pub fn to_lofty(self) -> lofty::PictureType {
        match self {
            PictureType::CoverFront => lofty::PictureType::CoverFront,
            PictureType::CoverBack => lofty::PictureType::CoverBack,
            PictureType::Other => lofty::PictureType::Other,
        }
    }
}

/// Raw picture data extracted from or to be embedded in an audio file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PictureData {
    /// Raw bytes of the image.
    pub data: Vec<u8>,
    /// MIME type string, e.g. `"image/jpeg"` or `"image/png"`.
    pub mime_type: String,
    /// The role/type of this picture (front cover, back cover, other).
    pub picture_type: PictureType,
}

#[derive(Debug, Clone)]
pub struct TrackMetadata {
    // Basic metadata
    pub artist: Option<String>,
    pub album: Option<String>,
    pub title: Option<String>,
    pub album_artist: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,

    // Time and format
    pub duration: Option<Duration>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    pub bit_depth: Option<u8>,
    pub bitrate: Option<u32>,

    // DJ-specific metadata
    pub bpm: Option<f32>,
    pub key: Option<String>,
    pub genre: Option<String>,
    pub year: Option<u32>,
    pub comment: Option<String>,

    // File info
    pub file_path: std::path::PathBuf,
    pub file_size_bytes: Option<u64>,
    pub has_picture: bool,
}

impl TrackMetadata {
    pub fn format_duration(&self) -> String {
        match self.duration {
            Some(duration) => {
                let total_seconds = duration.as_secs();
                let minutes = total_seconds / 60;
                let seconds = total_seconds % 60;
                format!("{}:{:02}", minutes, seconds)
            }
            None => "Unknown".to_string(),
        }
    }

    /// Check if essential metadata is missing
    pub fn is_incomplete(&self) -> bool {
        self.artist.is_none() || self.title.is_none()
    }

    /// Get a display name for the track
    pub fn display_name(&self) -> String {
        match (&self.artist, &self.title) {
            (Some(artist), Some(title)) => format!("{} - {}", artist, title),
            (Some(artist), None) => artist.clone(),
            (None, Some(title)) => title.clone(),
            (None, None) => self
                .file_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown")
                .to_string(),
        }
    }
}

pub use tag_vocabulary::{choose_tag, KnownField};

/// A copy of the file's [`choose_tag`] tag, whole: items and every picture, in
/// order and without deduplication. `None` when the file has no tag.
///
/// This hands out lofty's `Tag` for callers that rewrite tags (the AIFF to FLAC
/// encoder); readers want [`extract_metadata`] or [`extract_pictures`].
pub fn read_tag(path: impl AsRef<Path>) -> Result<Option<lofty::Tag>, MetadataError> {
    let file = Probe::open(path.as_ref())?.read()?;
    Ok(choose_tag(&file).cloned())
}

/// The file's tag as Vorbis comments, written from the same table the fields
/// are read through (`tag_vocabulary`): reading the view states the fields the
/// file's tags state. `None` when the file has no tag.
pub fn read_vorbis_view(path: impl AsRef<Path>) -> Result<Option<lofty::Tag>, MetadataError> {
    let file = Probe::open(path.as_ref())?.read()?;
    Ok(tag_vocabulary::vorbis_view(&file))
}

/// What a file's tags state for the fields of `tag_vocabulary`.
pub type TagFields = HashMap<KnownField, String>;

/// [`extract_metadata`] and the [`TagFields`] the file's tags state, from one read of
/// the file. The fact generator's input.
pub fn extract_metadata_and_fields(
    path: impl AsRef<Path>,
) -> Result<(TrackMetadata, TagFields), MetadataError> {
    let path = path.as_ref();
    let tagged_file = Probe::open(path)?.read()?;
    let fields = tag_vocabulary::fields(&tagged_file)
        .into_iter()
        .map(|(field, text)| (field, text.to_owned()))
        .collect();
    Ok((metadata_of(path, &tagged_file), fields))
}

pub fn extract_metadata(path: impl AsRef<Path>) -> Result<TrackMetadata, MetadataError> {
    let path = path.as_ref();
    let tagged_file = Probe::open(path)?.read()?;
    Ok(metadata_of(path, &tagged_file))
}

fn metadata_of(path: &Path, tagged_file: &lofty::TaggedFile) -> TrackMetadata {
    // Get file size
    let file_size_bytes = std::fs::metadata(path).ok().map(|m| m.len());

    // Get audio properties
    let properties = tagged_file.properties();

    // Try to get the primary tag, fall back to first available tag
    let tag = choose_tag(tagged_file);

    let mut metadata = TrackMetadata {
        file_path: path.to_path_buf(),
        file_size_bytes,
        duration: Some(properties.duration()),
        sample_rate: properties.sample_rate(),
        channels: properties.channels().map(|c| c as u16),
        bit_depth: properties.bit_depth(),
        bitrate: properties.overall_bitrate(),
        has_picture: false,
        // Initialize all other fields as None
        artist: None,
        album: None,
        title: None,
        album_artist: None,
        track_number: None,
        disc_number: None,
        bpm: None,
        key: None,
        genre: None,
        year: None,
        comment: None,
    };

    // Extract tag information if available
    if let Some(tag) = tag {
        // Basic metadata
        metadata.artist = tag.artist().map(|s| s.to_string());
        metadata.album = tag.album().map(|s| s.to_string());
        metadata.title = tag.title().map(|s| s.to_string());
        metadata.album_artist = tag.get_string(&ItemKey::AlbumArtist).map(|s| s.to_string());
        metadata.genre = tag.genre().map(|s| s.to_string());
        metadata.year = tag.year();
        metadata.comment = field_text(tagged_file, KnownField::Comment).map(str::to_owned);
        metadata.track_number = tag.track();
        metadata.disc_number = tag.disk();

        // Check for pictures/album art
        metadata.has_picture = tag.picture_count() > 0;

        // DJ-specific metadata: the keys taggers store them under are the table
        // of `tag_vocabulary` (ID3v2 `TBPM`, Vorbis `BPM`, a `TXXX` described
        // `BPM`, `TKEY`, `INITIALKEY`, `KEY`, ...).
        metadata.bpm = field_text(tagged_file, KnownField::Bpm).and_then(|s| s.parse::<f32>().ok());
        metadata.key = field_text(tagged_file, KnownField::Key).map(str::to_owned);
    }

    metadata
}

/// The BPM one tag states, as text, from any of the keys taggers use.
pub fn bpm_text(tag: &lofty::Tag) -> Option<&str> {
    tag_vocabulary::text(tag, KnownField::Bpm)
}

/// Extract all pictures from the audio file at `path`.
///
/// Returns a `Vec<PictureData>` containing all pictures found across all tags
/// in the file, preserving the original picture type. Duplicate pictures
/// (identical bytes) are removed. Returns an empty `Vec` if no pictures are
/// present — this is not an error.
pub fn extract_pictures(path: impl AsRef<Path>) -> Result<Vec<PictureData>, MetadataError> {
    let path = path.as_ref();
    let tagged_file = Probe::open(path)?.read()?;

    let mut pictures = Vec::new();

    for tag in tagged_file.tags() {
        for picture in tag.pictures() {
            let data = picture.data().to_vec();
            let mime = picture
                .mime_type()
                .map(|m| m.as_str().to_string())
                .unwrap_or_else(|| "application/octet-stream".to_string());
            let picture_type = PictureType::from(picture.pic_type());
            pictures.push(PictureData {
                data,
                mime_type: mime,
                picture_type,
            });
        }
    }

    // Deduplicate by raw data bytes — same image embedded in multiple tags
    // should only appear once in the output.
    pictures.sort_by(|a, b| a.data.cmp(&b.data));
    pictures.dedup_by(|a, b| a.data == b.data);

    Ok(pictures)
}

/// Try to extract metadata from file path when tags are missing
pub fn infer_from_path(path: &Path) -> (Option<String>, Option<String>, Option<String>) {
    let components: Vec<_> = path
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();

    if components.len() < 3 {
        return (None, None, None);
    }

    // Common patterns:
    // .../Artist/Album/Track.flac
    // .../Artist/Album (Year)/Artist - Title.flac
    let artist = Some(components[components.len() - 3].to_string());

    // Clean up album - remove year in parentheses if present
    let album_raw = components[components.len() - 2];
    let album = Some(
        album_raw
            .split(" (")
            .next()
            .unwrap_or(album_raw)
            .to_string(),
    );

    // Extract title from filename
    let mut title = None;
    if let Some(filename) = path.file_stem().and_then(|s| s.to_str()) {
        // Try to clean up common patterns like "Artist - Title"
        if let Some(ref artist_name) = artist {
            if filename.starts_with(artist_name) {
                title = Some(
                    filename
                        .strip_prefix(artist_name)
                        .unwrap_or(filename)
                        .trim_start_matches(" - ")
                        .to_string(),
                );
            } else if filename.contains(" - ") {
                // Take everything after the last " - "
                title = filename.rsplit(" - ").next().map(|s| s.to_string());
            } else {
                title = Some(filename.to_string());
            }
        } else {
            title = Some(filename.to_string());
        }
    }

    (artist, album, title)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lofty::{MimeType, Picture, PictureType as LoftyPictureType, Tag, TagExt, TagType};
    use pretty_assertions::assert_eq;
    use rstest::rstest;
    use std::io::Write;
    use tempfile::NamedTempFile;

    /// Copy the silence fixture to a writable temp file, tag it with a picture, and return the
    /// temp file (kept alive for the duration of the test).
    fn write_tagged_flac_with_picture(
        pic_data: Vec<u8>,
        mime: MimeType,
        pic_type: LoftyPictureType,
    ) -> NamedTempFile {
        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../components/audio_decoder/benches/test_data/silence.flac"
        );

        let mut tmp = NamedTempFile::with_suffix(".flac").expect("tmpfile");
        let audio_bytes = std::fs::read(fixture).expect("read fixture");
        tmp.write_all(&audio_bytes).expect("write fixture bytes");
        tmp.flush().expect("flush");

        let path = tmp.path();
        let mut tagged_file = lofty::Probe::open(path)
            .expect("probe")
            .read()
            .expect("read");

        let picture = Picture::new_unchecked(pic_type, Some(mime), None, pic_data);

        // FLAC primary tag is VorbisComments; insert one if absent.
        if tagged_file.primary_tag_mut().is_none() {
            tagged_file.insert_tag(Tag::new(TagType::VorbisComments));
        }
        let tag = tagged_file.primary_tag_mut().expect("tag");
        tag.push_picture(picture);
        tag.save_to_path(path).expect("save tag");

        tmp
    }

    /// A one-frame 16-bit mono 44.1 kHz AIFF with no tags.
    fn tiny_aiff() -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(b"FORM");
        b.extend_from_slice(&48u32.to_be_bytes());
        b.extend_from_slice(b"AIFF");
        b.extend_from_slice(b"COMM");
        b.extend_from_slice(&18u32.to_be_bytes());
        b.extend_from_slice(&1u16.to_be_bytes()); // channels
        b.extend_from_slice(&1u32.to_be_bytes()); // frames
        b.extend_from_slice(&16u16.to_be_bytes()); // bits
        b.extend_from_slice(&[0x40, 0x0E, 0xAC, 0x44, 0, 0, 0, 0, 0, 0]); // 44100 Hz
        b.extend_from_slice(b"SSND");
        b.extend_from_slice(&10u32.to_be_bytes());
        b.extend_from_slice(&[0; 8]); // offset, block size
        b.extend_from_slice(&[0; 2]); // one sample
        b
    }

    /// A MDMA AIFF export carries BPM and key as the ID3v2 `TBPM` / `TKEY` frames;
    /// re-reading it must find them.
    #[test]
    fn extract_metadata_reads_id3v2_tbpm_and_tkey_from_aiff() {
        let mut tmp = NamedTempFile::with_suffix(".aiff").expect("tmpfile");
        tmp.write_all(&tiny_aiff()).expect("write aiff");
        tmp.flush().expect("flush");

        let mut tag = Tag::new(TagType::Id3v2);
        tag.insert_text(ItemKey::IntegerBpm, "128".to_string());
        tag.insert_text(ItemKey::InitialKey, "Abm".to_string());
        tag.save_to_path(tmp.path()).expect("save tag");

        let meta = extract_metadata(tmp.path()).expect("extract");
        assert_eq!(meta.bpm, Some(128.0));
        assert_eq!(meta.key.as_deref(), Some("Abm"));
    }

    /// A tagged tiny AIFF: the file is kept alive by the returned handle.
    fn fully_tagged_aiff() -> NamedTempFile {
        let mut tmp = NamedTempFile::with_suffix(".aiff").expect("tmpfile");
        tmp.write_all(&tiny_aiff()).expect("write aiff");
        tmp.flush().expect("flush");

        let mut tag = Tag::new(TagType::Id3v2);
        tag.set_artist("Artist".to_string());
        tag.set_album("Album".to_string());
        tag.set_title("Title".to_string());
        tag.set_genre("Techno".to_string());
        tag.set_track(7);
        tag.set_disk(2);
        tag.insert_text(ItemKey::AlbumArtist, "Various".to_string());
        tag.insert_text(ItemKey::Comment, "a comment".to_string());
        tag.insert_text(ItemKey::IntegerBpm, "128".to_string());
        tag.insert_text(ItemKey::InitialKey, "Abm".to_string());
        tag.push_picture(Picture::new_unchecked(
            LoftyPictureType::CoverFront,
            Some(MimeType::Png),
            None,
            b"png".to_vec(),
        ));
        tag.save_to_path(tmp.path()).expect("save tag");
        tmp
    }

    #[test]
    fn extract_metadata_reads_tags_and_properties() {
        let tmp = fully_tagged_aiff();
        let meta = extract_metadata(tmp.path()).expect("extract");
        assert_eq!(meta.artist.as_deref(), Some("Artist"));
        assert_eq!(meta.album.as_deref(), Some("Album"));
        assert_eq!(meta.title.as_deref(), Some("Title"));
        assert_eq!(meta.album_artist.as_deref(), Some("Various"));
        assert_eq!(meta.genre.as_deref(), Some("Techno"));
        assert_eq!(meta.comment.as_deref(), Some("a comment"));
        assert_eq!(meta.track_number, Some(7));
        assert_eq!(meta.disc_number, Some(2));
        assert!(meta.has_picture);
        assert_eq!(meta.sample_rate, Some(44_100));
        assert_eq!(meta.channels, Some(1));
        assert_eq!(meta.bit_depth, Some(16));
        assert_eq!(meta.file_path, tmp.path());
        assert!(meta.file_size_bytes.expect("size") > 0);
        assert!(!meta.is_incomplete());
        assert_eq!(meta.display_name(), "Artist - Title");
    }

    #[test]
    fn extract_metadata_of_untagged_file_has_no_tag_fields() {
        let mut tmp = NamedTempFile::with_suffix(".aiff").expect("tmpfile");
        tmp.write_all(&tiny_aiff()).expect("write aiff");
        tmp.flush().expect("flush");
        let meta = extract_metadata(tmp.path()).expect("extract");
        assert_eq!(meta.artist, None);
        assert_eq!(meta.bpm, None);
        assert_eq!(meta.key, None);
        assert!(!meta.has_picture);
        assert!(meta.is_incomplete());
        assert_eq!(meta.sample_rate, Some(44_100));
    }

    #[test]
    fn extract_metadata_and_fields_returns_both_from_one_read() {
        let tmp = fully_tagged_aiff();
        let (meta, fields) = extract_metadata_and_fields(tmp.path()).expect("extract");
        assert_eq!(meta.title.as_deref(), Some("Title"));
        assert_eq!(
            fields.get(&KnownField::Key).map(String::as_str),
            Some("Abm")
        );
        assert_eq!(
            fields.get(&KnownField::Comment).map(String::as_str),
            Some("a comment")
        );
        assert_eq!(
            fields.get(&KnownField::Bpm).map(String::as_str),
            Some("128")
        );
        assert!(!fields.contains_key(&KnownField::Isrc));
    }

    #[test]
    fn read_vorbis_view_states_the_fields_the_tags_state() {
        let tmp = fully_tagged_aiff();
        let view = read_vorbis_view(tmp.path()).expect("read").expect("a view");
        assert_eq!(view.tag_type(), TagType::VorbisComments);
        assert_eq!(bpm_text(&view), Some("128"));
    }

    #[test]
    fn read_vorbis_view_and_read_tag_of_untagged_file_are_none() {
        let mut tmp = NamedTempFile::with_suffix(".aiff").expect("tmpfile");
        tmp.write_all(&tiny_aiff()).expect("write aiff");
        tmp.flush().expect("flush");
        assert!(read_vorbis_view(tmp.path()).expect("read").is_none());
        assert!(read_tag(tmp.path()).expect("read").is_none());
    }

    #[test]
    fn bpm_text_reads_the_id3_bpm_of_a_tag() {
        let tmp = fully_tagged_aiff();
        let tag = read_tag(tmp.path()).expect("read").expect("a tag");
        assert_eq!(bpm_text(&tag), Some("128"));
    }

    #[test]
    fn reading_a_missing_file_is_an_error() {
        let missing = Path::new("/no/such/dir/missing.flac");
        assert!(extract_metadata(missing).is_err());
        assert!(extract_metadata_and_fields(missing).is_err());
        assert!(read_tag(missing).is_err());
        assert!(read_vorbis_view(missing).is_err());
        assert!(extract_pictures(missing).is_err());
    }

    #[test]
    fn reading_a_file_that_is_not_audio_is_an_error() {
        let mut tmp = NamedTempFile::with_suffix(".flac").expect("tmpfile");
        tmp.write_all(b"definitely not audio").expect("write");
        tmp.flush().expect("flush");
        assert!(extract_metadata(tmp.path()).is_err());
        assert!(read_tag(tmp.path()).is_err());
    }

    #[test]
    fn metadata_errors_display_their_cause() {
        assert_eq!(
            MetadataError::NotFound("x".into()).to_string(),
            "Metadata not found: x"
        );
        assert_eq!(
            MetadataError::ParseError("y".into()).to_string(),
            "Parse error: y"
        );
    }

    #[test]
    fn display_name_and_duration_fall_back_sensibly() {
        let mut tmp = NamedTempFile::with_suffix(".aiff").expect("tmpfile");
        tmp.write_all(&tiny_aiff()).expect("write aiff");
        tmp.flush().expect("flush");
        let mut meta = extract_metadata(tmp.path()).expect("extract");
        let stem = tmp
            .path()
            .file_stem()
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(meta.display_name(), stem);
        meta.artist = Some("A".into());
        assert_eq!(meta.display_name(), "A");
        meta.artist = None;
        meta.title = Some("T".into());
        assert_eq!(meta.display_name(), "T");

        meta.duration = Some(Duration::from_secs(125));
        assert_eq!(meta.format_duration(), "2:05");
        meta.duration = None;
        assert_eq!(meta.format_duration(), "Unknown");
    }

    #[test]
    fn infer_from_path_reads_artist_album_and_title() {
        let (artist, album, title) =
            infer_from_path(Path::new("/music/Artist/Album (1999)/Artist - Song.flac"));
        assert_eq!(artist.as_deref(), Some("Artist"));
        assert_eq!(album.as_deref(), Some("Album"));
        assert_eq!(title.as_deref(), Some("Song"));

        let (_, _, title) = infer_from_path(Path::new("/music/Artist/Album/Other - Song.flac"));
        assert_eq!(title.as_deref(), Some("Song"));
        let (_, _, title) = infer_from_path(Path::new("/music/Artist/Album/Song.flac"));
        assert_eq!(title.as_deref(), Some("Song"));
        assert_eq!(infer_from_path(Path::new("a/b")), (None, None, None));
    }

    #[test]
    fn read_tag_keeps_every_picture_where_extract_pictures_dedupes() {
        let mut tmp = NamedTempFile::with_suffix(".aiff").expect("tmpfile");
        tmp.write_all(&tiny_aiff()).expect("write aiff");
        tmp.flush().expect("flush");
        assert!(read_tag(tmp.path()).expect("read").is_none());

        let mut tag = Tag::new(TagType::Id3v2);
        for pic_type in [LoftyPictureType::CoverFront, LoftyPictureType::CoverBack] {
            tag.push_picture(Picture::new_unchecked(
                pic_type,
                Some(MimeType::Png),
                None,
                b"same-bytes".to_vec(),
            ));
        }
        tag.save_to_path(tmp.path()).expect("save tag");

        let read = read_tag(tmp.path()).expect("read").expect("a tag");
        let types: Vec<_> = read.pictures().iter().map(|p| p.pic_type()).collect();
        assert_eq!(
            types,
            vec![LoftyPictureType::CoverFront, LoftyPictureType::CoverBack]
        );
        assert_eq!(extract_pictures(tmp.path()).expect("extract").len(), 1);
    }

    #[test]
    fn extract_pictures_returns_empty_for_file_without_pictures() {
        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../components/audio_decoder/benches/test_data/silence.flac"
        );
        let result = extract_pictures(fixture).expect("extract_pictures should not error");
        assert!(
            result.is_empty(),
            "expected no pictures, got {}",
            result.len()
        );
    }

    #[test]
    fn extract_pictures_returns_picture_data_and_mime_type() {
        // Minimal 1x1 PNG
        let png_1x1: Vec<u8> = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, // PNG signature
            0x00, 0x00, 0x00, 0x0D, // IHDR length
            0x49, 0x48, 0x44, 0x52, // IHDR
            0x00, 0x00, 0x00, 0x01, // width = 1
            0x00, 0x00, 0x00, 0x01, // height = 1
            0x08, 0x02, // bit depth=8, color type=2 (RGB)
            0x00, 0x00, 0x00, // compression, filter, interlace
            0x90, 0x77, 0x53, 0xDE, // IHDR CRC
            0x00, 0x00, 0x00, 0x0C, // IDAT length
            0x49, 0x44, 0x41, 0x54, // IDAT
            0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x00, 0x02, 0x00,
            0x01, // compressed data
            0xE2, 0x21, 0xBC, 0x33, // IDAT CRC
            0x00, 0x00, 0x00, 0x00, // IEND length
            0x49, 0x45, 0x4E, 0x44, // IEND
            0xAE, 0x42, 0x60, 0x82, // IEND CRC
        ];

        let tmp = write_tagged_flac_with_picture(
            png_1x1.clone(),
            MimeType::Png,
            LoftyPictureType::CoverFront,
        );

        let result = extract_pictures(tmp.path()).expect("extract_pictures should not error");

        assert_eq!(result.len(), 1, "expected exactly one picture");
        let pic = &result[0];
        assert_eq!(pic.mime_type, "image/png");
        assert_eq!(pic.data, png_1x1);
        assert_eq!(pic.picture_type, PictureType::CoverFront);
    }

    #[test]
    fn extract_pictures_preserves_cover_back_type() {
        let fake_jpg: Vec<u8> = b"fake-jpeg-data".to_vec();
        let tmp = write_tagged_flac_with_picture(
            fake_jpg.clone(),
            MimeType::Jpeg,
            LoftyPictureType::CoverBack,
        );

        let result = extract_pictures(tmp.path()).expect("extract_pictures should not error");

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].picture_type, PictureType::CoverBack);
    }

    #[test]
    fn extract_pictures_maps_unknown_type_to_other() {
        let fake_data: Vec<u8> = b"some-image".to_vec();
        let tmp = write_tagged_flac_with_picture(
            fake_data.clone(),
            MimeType::Jpeg,
            LoftyPictureType::Artist,
        );

        let result = extract_pictures(tmp.path()).expect("extract_pictures should not error");

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].picture_type, PictureType::Other);
    }

    #[rstest]
    #[case(PictureType::CoverFront, lofty::PictureType::CoverFront)]
    #[case(PictureType::CoverBack, lofty::PictureType::CoverBack)]
    #[case(PictureType::Other, lofty::PictureType::Other)]
    fn picture_type_to_lofty_roundtrip(
        #[case] input: PictureType,
        #[case] expected: lofty::PictureType,
    ) {
        assert_eq!(input.to_lofty(), expected);
    }
}
