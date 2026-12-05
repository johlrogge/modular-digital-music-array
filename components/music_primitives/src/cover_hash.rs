use std::fmt::Display;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{CanonicalHash, ContentHash, NotCanonical};

/// The hash of a cover image's bytes: what names the image in the cover store (ADR-042).
/// Written `sha256:` and 64 lowercase hex digits, like every canonical hash; a short form is
/// refused when it is parsed or decoded.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CoverHash(CanonicalHash);

impl CoverHash {
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// The 64 lowercase hex digits, without the `sha256:` prefix: the file stem in the store.
    pub fn hex(&self) -> &str {
        self.0.hex()
    }
}

impl From<CanonicalHash> for CoverHash {
    fn from(hash: CanonicalHash) -> Self {
        Self(hash)
    }
}

impl TryFrom<ContentHash> for CoverHash {
    type Error = NotCanonical;

    fn try_from(hash: ContentHash) -> Result<Self, Self::Error> {
        CanonicalHash::try_from(hash).map(Self)
    }
}

impl FromStr for CoverHash {
    type Err = NotCanonical;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::try_from(ContentHash::new(text))
    }
}

impl Display for CoverHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_cover_hash_is_written_as_sha256_and_hex() {
        let hash = CoverHash::from(CanonicalHash::from_sha256([0xab; 32]));
        let expected = format!("sha256:{}", "ab".repeat(32));
        assert_eq!(
            serde_json::to_string(&hash).unwrap(),
            format!("\"{expected}\"")
        );
        let back: CoverHash = serde_json::from_str(&format!("\"{expected}\"")).unwrap();
        assert_eq!(back, hash);
        assert_eq!(hash.hex(), "ab".repeat(32));
        assert_eq!(hash.to_string(), expected);
    }

    #[test]
    fn a_short_form_is_not_a_cover_hash() {
        assert!(serde_json::from_str::<CoverHash>("\"sha256:9fb4105e\"").is_err());
        assert!(serde_json::from_str::<CoverHash>("\"9fb4105e\"").is_err());
        assert!("sha256:9fb4105e".parse::<CoverHash>().is_err());
        assert!(CoverHash::try_from(ContentHash::new("9fb4105e")).is_err());
    }

    #[test]
    fn a_full_hash_parses_and_hashes_order_by_their_text() {
        let low: CoverHash = format!("sha256:{}", "01".repeat(32)).parse().unwrap();
        let high =
            CoverHash::try_from(ContentHash::new(format!("sha256:{}", "ff".repeat(32)))).unwrap();
        assert!(low < high);
        assert_eq!(low.to_string().parse::<CoverHash>(), Ok(low));
    }
}
