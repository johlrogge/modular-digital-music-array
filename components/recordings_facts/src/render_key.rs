//! The keys of a recording's renders (ADR-039 §7, §9.1): what names a file in `cache/`.
//!
//! A render is a two-stage job: a FLAC master of the parts (with the gain applied), then an
//! export of the master in the format asked for. Each stage's file is named by a key that is a
//! canonical digest of everything that decides its bytes, so a second identical request finds the
//! file and does no work, and any change of an input is a new name and never a stale hit.
//!
//! The digest is SHA-256 over tagged, length-prefixed fields written here, byte by byte. It is
//! never `derive(Hash)` and never the `Debug` text of a type: those can change with a compiler or
//! a refactor, and a key that changed would orphan every cached render.
//!
//! The keys know nothing of audio: the caller hands them the numbers and tokens (the gain in dB,
//! the format's `key_token`, the versions of the renderer and the transcoder).

use crate::facts::RecordingMetadata;
use music_primitives::{CanonicalHash, ContentHash};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// A digest of tagged, length-prefixed fields.
struct Canon(Sha256);

impl Canon {
    /// `kind` says what is hashed, so that two kinds of key never collide on equal fields.
    fn new(kind: &str) -> Self {
        let mut canon = Canon(Sha256::new());
        canon.text(kind);
        canon
    }

    fn text(&mut self, text: &str) -> &mut Self {
        self.0.update((text.len() as u64).to_be_bytes());
        self.0.update(text.as_bytes());
        self
    }

    fn number(&mut self, number: u64) -> &mut Self {
        self.0.update(number.to_be_bytes());
        self
    }

    /// Present or absent, then the text if present: `None` and `Some("")` differ.
    fn optional(&mut self, text: Option<&str>) -> &mut Self {
        match text {
            Some(text) => {
                self.0.update([1u8]);
                self.text(text)
            }
            None => {
                self.0.update([0u8]);
                self
            }
        }
    }

    fn finish(self) -> CanonicalHash {
        CanonicalHash::from_sha256(self.0.finalize().into())
    }
}

macro_rules! key_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(CanonicalHash);

        impl $name {
            pub fn hash(&self) -> &CanonicalHash {
                &self.0
            }

            /// The 64 hex digits that name the file.
            pub fn hex(&self) -> &str {
                self.0.hex()
            }

            /// The key whose file name is `hex`: 64 lowercase hex digits, or `None`.
            pub fn from_hex(hex: &str) -> Option<Self> {
                CanonicalHash::try_from(ContentHash::new(format!("sha256:{hex}")))
                    .ok()
                    .map(Self)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.hex())
            }
        }
    };
}

key_type!(
    /// What the parts of a recording are: a digest of their content hashes in order. A different
    /// join, a part added or a part replaced is a different key.
    PartsKey
);
key_type!(
    /// Names the FLAC master of a render: the parts, the gain applied and the renderer's version.
    MasterKey
);
key_type!(
    /// Names an exported file: the master, the format it was made in, the tags and cover written
    /// into it and the transcoder's version.
    ExportKey
);

impl PartsKey {
    /// The key of `parts`, the content hashes of the takes in chain order.
    pub fn of(parts: &[CanonicalHash]) -> Self {
        let mut canon = Canon::new("recordings.parts/v1");
        canon.number(parts.len() as u64);
        for part in parts {
            canon.text(part.as_str());
        }
        Self(canon.finish())
    }
}

impl MasterKey {
    /// The master of `parts` with `gain_db` applied, rendered by renderer `renderer_version`.
    ///
    /// The gain goes in as the bits of the `f64` (a zero of either sign is the same zero), never
    /// as text that rounds.
    pub fn of(parts: &PartsKey, gain_db: f64, renderer_version: u32) -> Self {
        let gain_db = if gain_db == 0.0 { 0.0 } else { gain_db };
        let mut canon = Canon::new("recordings.master/v1");
        canon
            .text(parts.hex())
            .number(gain_db.to_bits())
            .number(u64::from(renderer_version));
        Self(canon.finish())
    }

    /// The seed of the master's dither: the same key gives the same samples, on every machine.
    pub fn seed(&self) -> u64 {
        let hex = self.hex();
        u64::from_str_radix(&hex[..16], 16).expect("a canonical hash is hex")
    }
}

impl ExportKey {
    /// The export of `master` in the format `format_token` names (the transcoder's `key_token`,
    /// which holds the resolved rate, depth and bit rate), with `metadata` written into it (its
    /// date already resolved, and its cover the image embedded) by transcoder `transcoder_version`.
    pub fn of(
        master: &MasterKey,
        format_token: &str,
        metadata: &RecordingMetadata,
        transcoder_version: u32,
    ) -> Self {
        // Every field is named: a field added to the metadata does not compile until it is
        // decided here whether it is in the file (and so in the key).
        let RecordingMetadata {
            title,
            artist,
            genre,
            date,
            description,
            cover,
        } = metadata;
        let mut canon = Canon::new("recordings.export/v1");
        canon
            .text(master.hex())
            .text(format_token)
            .optional(title.as_ref().map(|v| v.as_str()))
            .optional(artist.as_ref().map(|v| v.as_str()))
            .optional(genre.as_ref().map(|v| v.as_str()))
            .optional(date.map(|v| v.to_string()).as_deref())
            .optional(description.as_ref().map(|v| v.as_str()))
            .optional(cover.as_ref().map(|v| v.0.as_str()))
            .number(u64::from(transcoder_version));
        Self(canon.finish())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        RecordingArtist, RecordingCover, RecordingDate, RecordingDescription, RecordingGenre,
        RecordingTitle,
    };
    use pretty_assertions::assert_eq;

    fn take(byte: &str) -> CanonicalHash {
        CanonicalHash::try_from(ContentHash::new(format!("sha256:{}", byte.repeat(32)))).unwrap()
    }

    fn parts() -> PartsKey {
        PartsKey::of(&[take("01"), take("02")])
    }

    fn master() -> MasterKey {
        MasterKey::of(&parts(), -2.5, 1)
    }

    fn metadata() -> RecordingMetadata {
        RecordingMetadata {
            title: Some(RecordingTitle::new("Friday night").unwrap()),
            artist: Some(RecordingArtist::new("DJ Roger").unwrap()),
            genre: Some(RecordingGenre::new("Techno").unwrap()),
            date: Some("2026-03-14".parse::<RecordingDate>().unwrap()),
            description: Some(RecordingDescription::new("Two hours").unwrap()),
            cover: Some(RecordingCover(take("cd").into())),
        }
    }

    fn export(token: &str, metadata: &RecordingMetadata, version: u32) -> ExportKey {
        ExportKey::of(&master(), token, metadata, version)
    }

    #[test]
    fn a_key_is_stable_and_the_same_inputs_give_the_same_key() {
        assert_eq!(parts(), PartsKey::of(&[take("01"), take("02")]));
        assert_eq!(master(), MasterKey::of(&parts(), -2.5, 1));
        assert_eq!(
            export("flac-48000-24", &metadata(), 1),
            export("flac-48000-24", &metadata(), 1)
        );
    }

    #[test]
    fn the_keys_are_pinned_so_a_refactor_cannot_orphan_the_cache() {
        assert_eq!(
            (
                parts().hex().to_string(),
                master().hex().to_string(),
                export("flac-48000-24", &metadata(), 1).hex().to_string()
            ),
            (
                "9687d350545fc6c72b28dd5bad5f9766f5bc13c1ae225be2697abfee4170e8c8".to_string(),
                "95006a3bbb5a87e7da7fc9a4a9d1e424752cdd8e75eeb7c8c945ab57ff19c6bb".to_string(),
                "706f494fbbd1b447fe2c15cf5475e16e622fe80fd7837abd25e9cd4c3cb03ad5".to_string()
            ),
            "the canonical encoding of a key changed: every cached render would be orphaned"
        );
    }

    #[test]
    fn the_parts_key_follows_the_parts_their_order_and_their_number() {
        let key = parts();
        assert_ne!(key, PartsKey::of(&[take("02"), take("01")]));
        assert_ne!(key, PartsKey::of(&[take("01")]));
        assert_ne!(key, PartsKey::of(&[take("01"), take("02"), take("03")]));
        assert_ne!(key, PartsKey::of(&[take("01"), take("03")]));
        assert_ne!(PartsKey::of(&[]), PartsKey::of(&[take("01")]));
    }

    #[test]
    fn the_master_key_follows_the_parts_the_gain_and_the_renderer() {
        let key = master();
        assert_ne!(key, MasterKey::of(&PartsKey::of(&[take("01")]), -2.5, 1));
        assert_ne!(key, MasterKey::of(&parts(), -2.5000000001, 1));
        assert_ne!(key, MasterKey::of(&parts(), 0.0, 1));
        assert_ne!(key, MasterKey::of(&parts(), -2.5, 2));
    }

    #[test]
    fn a_gain_of_zero_has_one_key_whichever_sign_it_has() {
        assert_eq!(
            MasterKey::of(&parts(), 0.0, 1),
            MasterKey::of(&parts(), -0.0, 1)
        );
    }

    #[test]
    fn the_export_key_follows_the_master_the_format_the_transcoder_and_each_tag() {
        let base = export("flac-48000-24", &metadata(), 1);
        assert_ne!(
            base,
            ExportKey::of(
                &MasterKey::of(&parts(), -3.0, 1),
                "flac-48000-24",
                &metadata(),
                1
            )
        );
        assert_ne!(base, export("flac-44100-24", &metadata(), 1));
        assert_ne!(base, export("flac-48000-24", &metadata(), 2));

        let changed = [
            RecordingMetadata {
                title: Some(RecordingTitle::new("Saturday").unwrap()),
                ..metadata()
            },
            RecordingMetadata {
                artist: Some(RecordingArtist::new("DJ Other").unwrap()),
                ..metadata()
            },
            RecordingMetadata {
                genre: Some(RecordingGenre::new("House").unwrap()),
                ..metadata()
            },
            RecordingMetadata {
                date: Some("2026-03-15".parse().unwrap()),
                ..metadata()
            },
            RecordingMetadata {
                description: Some(RecordingDescription::new("Three hours").unwrap()),
                ..metadata()
            },
            RecordingMetadata {
                cover: Some(RecordingCover(take("ab").into())),
                ..metadata()
            },
            RecordingMetadata {
                title: None,
                ..metadata()
            },
            RecordingMetadata {
                cover: None,
                ..metadata()
            },
        ];
        for metadata in changed {
            assert_ne!(base, export("flac-48000-24", &metadata, 1), "{metadata:?}");
        }
    }

    #[test]
    fn a_field_that_is_absent_is_not_a_field_that_is_empty_text() {
        // The same text under another field is another key: the fields are told apart.
        let as_title = RecordingMetadata {
            title: Some(RecordingTitle::new("Set").unwrap()),
            ..Default::default()
        };
        let as_artist = RecordingMetadata {
            artist: Some(RecordingArtist::new("Set").unwrap()),
            ..Default::default()
        };
        assert_ne!(export("t", &as_title, 1), export("t", &as_artist, 1));
        assert_ne!(
            export("t", &RecordingMetadata::default(), 1),
            export("t", &as_title, 1)
        );
    }

    #[test]
    fn a_master_key_and_an_export_key_of_the_same_digits_are_different_things() {
        // The kinds are hashed in: the master and the export of equal fields cannot collide.
        let master = master();
        let export = export("", &RecordingMetadata::default(), 0);
        assert_ne!(master.hex(), export.hex());
    }

    #[test]
    fn the_seed_comes_from_the_key_and_follows_it() {
        let key = master();
        assert_eq!(key.seed(), master().seed());
        assert_eq!(
            key.seed(),
            u64::from_str_radix(&key.hex()[..16], 16).unwrap()
        );
        assert_ne!(key.seed(), MasterKey::of(&parts(), -2.5, 2).seed());
    }

    #[test]
    fn a_key_goes_over_the_wire_as_its_hash_and_reads_back_from_hex() {
        let key = export("flac-48000-24", &metadata(), 1);
        let json = serde_json::to_string(&key).unwrap();
        assert_eq!(json, format!("\"sha256:{}\"", key.hex()));
        assert_eq!(serde_json::from_str::<ExportKey>(&json).unwrap(), key);
        assert_eq!(ExportKey::from_hex(key.hex()), Some(key));
        for bad in [
            String::new(),
            "abc".to_string(),
            "g".repeat(64),
            "A".repeat(64),
            "a".repeat(63),
        ] {
            assert_eq!(ExportKey::from_hex(&bad), None, "{bad}");
        }
    }
}
