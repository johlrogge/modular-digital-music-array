use serde::{Deserialize, Serialize};

/// How the library recognised a file; the tiers are tried in this order and the
/// first hit wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchTier {
    /// A track has this very file (same ContentHash).
    Content,
    /// A track was encoded from this file (an AIFF that became FLAC, `EncodedFrom`).
    EncodedFrom,
    /// A track has the same audio payload under other tags (same AudioHash).
    Audio,
    /// A track has the same decoded samples (same PcmHash).
    Pcm,
    /// A track was exported by the node as a file with these decoded samples
    /// (`ExportedPcm`, ADR-057): rekordbox's copy of a lossy or resampled export.
    Exported,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wire_names_are_snake_case() {
        for (tier, name) in [
            (MatchTier::Content, "\"content\""),
            (MatchTier::EncodedFrom, "\"encoded_from\""),
            (MatchTier::Audio, "\"audio\""),
            (MatchTier::Pcm, "\"pcm\""),
            (MatchTier::Exported, "\"exported\""),
        ] {
            assert_eq!(serde_json::to_string(&tier).unwrap(), name);
            assert_eq!(serde_json::from_str::<MatchTier>(name).unwrap(), tier);
        }
    }
}
