//! Data types for Bandcamp API

use chrono::{DateTime, Utc};
use music_facts::{Artist, Title, Year};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;

/// Item ID (sale/purchase ID) on Bandcamp
/// Format: "p123456" for purchases or "t789" for tracks
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(transparent)]
pub struct ItemId(pub String);

impl fmt::Display for ItemId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl ItemId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Type of item (album or single track)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemType {
    Album,
    Track,
}

impl fmt::Display for ItemType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ItemType::Album => write!(f, "album"),
            ItemType::Track => write!(f, "track"),
        }
    }
}

/// Item in user's Bandcamp collection
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionItem {
    /// Unique ID for this purchase/item
    pub id: ItemId,
    /// Artist name
    pub artist: Artist,
    /// Album or track title
    pub title: Title,
    /// Whether this is an album or single track
    pub item_type: ItemType,
    /// When the item was purchased
    pub purchased: Option<DateTime<Utc>>,
    /// URL to download the item (from redownload_urls)
    pub download_url: String,
}

/// Track information within an album
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackInfo {
    /// Track title
    pub title: Title,
    /// Track number (1-indexed)
    pub track_num: Option<u32>,
    /// Duration in seconds
    pub duration_secs: Option<u32>,
}

/// Detailed item information with download links
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DigitalItem {
    /// Artist name
    pub artist: Artist,
    /// Album or track title
    pub title: Title,
    /// Whether this is an album or single track
    pub item_type: ItemType,
    /// Release year
    pub release_year: Option<Year>,
    /// Available download formats mapped to URLs
    pub formats: HashMap<AudioFormat, String>,
    /// Number of tracks Bandcamp reports for the item now; `None` when the
    /// page does not say (never confused with zero).
    pub live_track_count: Option<usize>,
}

/// Audio format options for download
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AudioFormat {
    Flac,
    Wav,
    AacHi,
    Mp3_320,
    AiffLossless,
    Vorbis,
    Mp3V0,
    Alac,
}

impl AudioFormat {
    /// Bandcamp's internal format name
    pub fn bandcamp_name(&self) -> &'static str {
        match self {
            AudioFormat::Flac => "flac",
            AudioFormat::Wav => "wav",
            AudioFormat::AacHi => "aac-hi",
            AudioFormat::Mp3_320 => "mp3-320",
            AudioFormat::AiffLossless => "aiff-lossless",
            AudioFormat::Vorbis => "vorbis",
            AudioFormat::Mp3V0 => "mp3-v0",
            AudioFormat::Alac => "alac",
        }
    }

    /// Parse from Bandcamp's format name
    pub fn from_bandcamp_name(name: &str) -> Option<Self> {
        match name {
            "flac" => Some(AudioFormat::Flac),
            "wav" => Some(AudioFormat::Wav),
            "aac-hi" => Some(AudioFormat::AacHi),
            "mp3-320" => Some(AudioFormat::Mp3_320),
            "aiff-lossless" => Some(AudioFormat::AiffLossless),
            "vorbis" => Some(AudioFormat::Vorbis),
            "mp3-v0" => Some(AudioFormat::Mp3V0),
            "alac" => Some(AudioFormat::Alac),
            _ => None,
        }
    }

    /// File extension for this format
    pub fn extension(&self) -> &'static str {
        match self {
            AudioFormat::Flac => "flac",
            AudioFormat::Wav => "wav",
            AudioFormat::AacHi => "m4a",
            AudioFormat::Mp3_320 | AudioFormat::Mp3V0 => "mp3",
            AudioFormat::AiffLossless => "aiff",
            AudioFormat::Vorbis => "ogg",
            AudioFormat::Alac => "m4a",
        }
    }
}

impl fmt::Display for AudioFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.bandcamp_name())
    }
}

/// Download progress information
#[derive(Debug, Clone)]
pub struct DownloadProgress {
    /// Bytes downloaded so far
    pub downloaded: u64,
    /// Total bytes (if known)
    pub total: Option<u64>,
}

impl DownloadProgress {
    pub fn percentage(&self) -> Option<f32> {
        self.total
            .map(|t| (self.downloaded as f32 / t as f32) * 100.0)
    }
}

/// Events emitted during download
#[derive(Debug, Clone)]
pub enum DownloadEvent {
    /// Download started with optional total size
    Started { total: Option<u64> },
    /// Progress update
    Progress(DownloadProgress),
    /// Download completed successfully
    Completed { path: std::path::PathBuf },
    /// Download failed
    Failed { error: String },
}

// Internal types for parsing Bandcamp's JSON responses

/// Parsed data from user's Bandcamp collection page
// Fields are present in Bandcamp's JSON response and captured for completeness;
// not all are actively read after parsing — allow dead_code for serde structs.
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
pub(crate) struct ParsedFanpageData {
    pub fan_data: FanData,
    pub collection_data: CollectionData,
    pub hidden_data: CollectionData,
    pub item_cache: ItemCache,
}

#[derive(Debug, Deserialize)]
pub(crate) struct FanData {
    pub fan_id: serde_json::Value, // Can be string or number
    pub is_own_page: Option<bool>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
pub(crate) struct CollectionData {
    pub batch_size: Option<u16>,
    pub item_count: Option<u16>,
    pub last_token: Option<String>,
    pub redownload_urls: Option<HashMap<String, String>>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ItemCache {
    pub collection: HashMap<String, CachedItem>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct CachedItem {
    pub sale_item_id: u64,
    pub sale_item_type: String,
    pub band_name: String,
    pub item_title: String,
    pub purchased: Option<String>,
}

/// Response from collection API pagination
#[derive(Debug, Deserialize)]
pub(crate) struct ParsedCollectionItems {
    pub more_available: bool,
    pub last_token: String,
    pub redownload_urls: HashMap<String, String>,
    pub items: Vec<CachedItem>,
}

/// Digital item details from download page
#[derive(Debug, Deserialize)]
pub(crate) struct ParsedDigitalItem {
    pub downloads: Option<HashMap<String, DigitalItemDownload>>,
    pub package_release_date: Option<String>,
    pub title: String,
    pub artist: String,
    /// "track" or "album"
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// "a" (album) or "t" (track); what a "package" (merch with an attached
    /// download) includes
    pub download_type: Option<String>,
    /// Present on albums, and on packages with an attached album
    pub track_count: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DigitalItemDownload {
    pub url: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL_FORMATS: [AudioFormat; 8] = [
        AudioFormat::Flac,
        AudioFormat::Wav,
        AudioFormat::AacHi,
        AudioFormat::Mp3_320,
        AudioFormat::AiffLossless,
        AudioFormat::Vorbis,
        AudioFormat::Mp3V0,
        AudioFormat::Alac,
    ];

    #[test]
    fn every_format_parses_back_from_its_bandcamp_name() {
        for format in ALL_FORMATS {
            assert_eq!(
                AudioFormat::from_bandcamp_name(format.bandcamp_name()),
                Some(format)
            );
            assert_eq!(format.to_string(), format.bandcamp_name());
        }
    }

    #[test]
    fn an_unknown_format_name_is_not_a_format() {
        assert_eq!(AudioFormat::from_bandcamp_name("mp3-128"), None);
        assert_eq!(AudioFormat::from_bandcamp_name(""), None);
    }

    #[test]
    fn formats_have_the_extension_of_their_container() {
        let extensions: Vec<_> = ALL_FORMATS.iter().map(AudioFormat::extension).collect();
        assert_eq!(
            extensions,
            ["flac", "wav", "m4a", "mp3", "aiff", "ogg", "mp3", "m4a"]
        );
    }

    #[test]
    fn item_ids_and_types_display_as_bandcamp_words() {
        let id = ItemId::new("p123");
        assert_eq!(id.as_str(), "p123");
        assert_eq!(id.to_string(), "p123");
        assert_eq!(ItemType::Album.to_string(), "album");
        assert_eq!(ItemType::Track.to_string(), "track");
    }

    #[test]
    fn progress_is_a_percentage_only_when_the_total_is_known() {
        let known = DownloadProgress {
            downloaded: 25,
            total: Some(100),
        };
        assert_eq!(known.percentage(), Some(25.0));
        let unknown = DownloadProgress {
            downloaded: 25,
            total: None,
        };
        assert_eq!(unknown.percentage(), None);
    }
}
