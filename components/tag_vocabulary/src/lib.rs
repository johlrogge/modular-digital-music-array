//! The one table between the keys audio containers store tags under and the
//! fields the library states facts from.
//!
//! The fact generator reads a file's tags through this table; the encoder that
//! writes the FLAC's Vorbis comments writes them through the same table, so
//! the tag facts of a converted file are those of its source (ADR-037, check
//! 5.4) and cannot drift apart.
//!
//! Each [`KnownField`] has a list of aliases: lofty's typed [`ItemKey`]s, which
//! carry the per-container maps (ID3v2 frame ids `TSRC` `TPUB` `TBPM` `TKEY`
//! `TENC`..., MP4 atoms `----:com.apple.iTunes:ISRC`..., RIFF INFO `ICMT`
//! `ISFT`..., AIFF `NAME` `AUTH` `COMM`, APE and Vorbis names), and free-text
//! names (`TXXX` descriptions, Vorbis names, MP4 freeform names lofty could not
//! type, with or without the iTunes namespace) matched without regard to case.
//! Blank and binary values state nothing. The Vorbis view is written under one
//! canonical name per field ([`KnownField::vorbis_key`]).
//!
//! Fields the tag accessors already cover through lofty's own maps (title,
//! artist, album, track, disc, year, genre) are not in the table: they are read
//! from the chosen tag only, not from the other tags of the file (a follow-up).

use lofty::{ItemKey, ItemValue, Tag, TagItem, TagType, TaggedFile, TaggedFileExt};

/// A field of a file's tags the library states a fact from, besides the
/// standard ones (title, artist, ...) that lofty's accessors cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KnownField {
    Bpm,
    Key,
    Isrc,
    Label,
    RecordingDate,
    TrackUrl,
    LabelUrl,
    FileOwner,
    Comment,
    EncoderSoftware,
    EncodedBy,
}

impl KnownField {
    /// Every field of the table.
    pub const ALL: [KnownField; 11] = [
        KnownField::Bpm,
        KnownField::Key,
        KnownField::Isrc,
        KnownField::Label,
        KnownField::RecordingDate,
        KnownField::TrackUrl,
        KnownField::LabelUrl,
        KnownField::FileOwner,
        KnownField::Comment,
        KnownField::EncoderSoftware,
        KnownField::EncodedBy,
    ];

    /// The one Vorbis comment name the field is written under (reading it back
    /// is one of the field's aliases; the tests pin it).
    pub fn vorbis_key(self) -> &'static str {
        match self {
            KnownField::Bpm => "BPM",
            KnownField::Key => "INITIALKEY",
            KnownField::Isrc => "ISRC",
            KnownField::Label => "LABEL",
            KnownField::RecordingDate => "recording_date",
            KnownField::TrackUrl => "track_url",
            KnownField::LabelUrl => "label_url",
            KnownField::FileOwner => "fileowner",
            KnownField::Comment => "COMMENT",
            KnownField::EncoderSoftware => "ENCODER",
            KnownField::EncodedBy => "ENCODEDBY",
        }
    }

    /// The keys the field is read from, in order of preference.
    fn aliases(self) -> &'static [Alias] {
        match self {
            KnownField::Bpm => BPM,
            KnownField::Key => KEY,
            KnownField::Isrc => ISRC,
            KnownField::Label => LABEL,
            KnownField::RecordingDate => RECORDING_DATE,
            KnownField::TrackUrl => TRACK_URL,
            KnownField::LabelUrl => LABEL_URL,
            KnownField::FileOwner => FILE_OWNER,
            KnownField::Comment => COMMENT,
            KnownField::EncoderSoftware => ENCODER_SOFTWARE,
            KnownField::EncodedBy => ENCODED_BY,
        }
    }
}

/// A key a field is stored under.
#[derive(Debug, Clone, PartialEq)]
enum Alias {
    /// A key lofty maps from the container's own (`TSRC`, `----:com.apple.iTunes:ISRC`,
    /// Vorbis `ORGANIZATION`, ...).
    Key(ItemKey),
    /// A key lofty has no typed variant for: a `TXXX` description, a Vorbis name,
    /// a freeform atom. Matched without regard to case.
    Text(&'static str),
}

impl Alias {
    fn matches(&self, key: &ItemKey) -> bool {
        match (self, key) {
            (Alias::Key(k), key) => k == key,
            (Alias::Text(t), ItemKey::Unknown(u)) => {
                without_itunes_prefix(u).eq_ignore_ascii_case(t)
            }
            _ => false,
        }
    }
}

/// The namespace of MP4 freeform atoms iTunes and most taggers write custom names in.
const ITUNES_PREFIX: &str = "----:com.apple.iTunes:";

fn without_itunes_prefix(name: &str) -> &str {
    match name.get(..ITUNES_PREFIX.len()) {
        Some(prefix) if prefix.eq_ignore_ascii_case(ITUNES_PREFIX) => &name[ITUNES_PREFIX.len()..],
        _ => name,
    }
}

// ID3v2 TBPM is lofty's IntegerBpm, MP4 `tmpo` too; Vorbis BPM and the MP4
// freeform BPM atom are Bpm; a TXXX described BPM or TBPM is unknown.
const BPM: &[Alias] = &[
    Alias::Key(ItemKey::Bpm),
    Alias::Key(ItemKey::IntegerBpm),
    Alias::Text("BPM"),
    Alias::Text("TBPM"),
];

// ID3v2 TKEY, Vorbis INITIALKEY and KEY, the MP4 freeform initialkey atom are
// InitialKey; TXXX descriptions (INITIALKEY, KEY, TKEY, initial_key) are unknown.
const KEY: &[Alias] = &[
    Alias::Key(ItemKey::InitialKey),
    Alias::Text("INITIALKEY"),
    Alias::Text("KEY"),
    Alias::Text("TKEY"),
    Alias::Text("initial_key"),
];

// ID3v2 TSRC, the MP4 freeform ISRC atom, APE and Vorbis ISRC.
const ISRC: &[Alias] = &[Alias::Key(ItemKey::Isrc), Alias::Text("ISRC")];

// ID3v2 TPUB (lofty: Label), Vorbis LABEL and ORGANIZATION (Label) and
// PUBLISHER (Publisher), the MP4 freeform LABEL atom, APE Label.
const LABEL: &[Alias] = &[
    Alias::Key(ItemKey::Label),
    Alias::Key(ItemKey::Publisher),
    Alias::Text("LABEL"),
    Alias::Text("ORGANIZATION"),
    Alias::Text("PUBLISHER"),
];

// The Beatport fields are only ever custom names. A TDRC or Vorbis DATE is the
// year, which lofty's accessor states.
const RECORDING_DATE: &[Alias] = &[Alias::Text("recording_date")];
const TRACK_URL: &[Alias] = &[Alias::Text("track_url")];
const LABEL_URL: &[Alias] = &[Alias::Text("label_url")];
const FILE_OWNER: &[Alias] = &[Alias::Text("fileowner")];

// ID3v1 and ID3v2 COMM, MP4 (c)cmt, RIFF INFO ICMT, AIFF COMM and ANNO, APE and
// Vorbis Comment.
const COMMENT: &[Alias] = &[Alias::Key(ItemKey::Comment), Alias::Text("COMMENT")];

// MP4 (c)too, RIFF INFO ISFT, Vorbis ENCODER (and the vendor string). ID3v2 TSSE
// is lofty's EncoderSettings, which is no field.
const ENCODER_SOFTWARE: &[Alias] = &[Alias::Key(ItemKey::EncoderSoftware)];

// ID3v2 TENC, MP4 (c)enc, RIFF INFO ITCH, APE EncodedBy, Vorbis ENCODEDBY.
const ENCODED_BY: &[Alias] = &[
    Alias::Key(ItemKey::EncodedBy),
    Alias::Text("ENCODEDBY"),
    Alias::Text("ENCODED-BY"),
    Alias::Text("ENCODED_BY"),
];

/// The tag every reader of the library looks at: the file type's primary tag,
/// else the first one.
pub fn choose_tag(file: &TaggedFile) -> Option<&Tag> {
    file.primary_tag().or_else(|| file.first_tag())
}

fn rank(tag_type: TagType) -> u8 {
    match tag_type {
        TagType::Id3v2 => 0,
        TagType::VorbisComments => 1,
        TagType::Mp4Ilst => 2,
        TagType::Ape => 3,
        TagType::RiffInfo | TagType::AiffText => 4,
        TagType::Id3v1 => 5,
        _ => 6,
    }
}

/// The tags of `tags` in the order fields are looked up: the `chosen` one, then
/// ID3v2 > Vorbis > MP4 > APE > RIFF INFO / AIFF text > ID3v1.
fn ordered<'a>(chosen: Option<&'a Tag>, tags: &'a [Tag]) -> Vec<&'a Tag> {
    let mut rest: Vec<&Tag> = tags
        .iter()
        .filter(|t| !chosen.is_some_and(|c| std::ptr::eq(c, *t)))
        .collect();
    rest.sort_by_key(|t| rank(t.tag_type()));
    chosen.into_iter().chain(rest).collect()
}

fn tags_of(file: &TaggedFile) -> Vec<&Tag> {
    ordered(choose_tag(file), file.tags())
}

/// The text an item states: none for a binary item or a blank one, so that an
/// empty value does not mask a later alias or a lower-ranked tag.
fn item_text(item: &TagItem) -> Option<&str> {
    match item.value() {
        ItemValue::Text(s) | ItemValue::Locator(s) if !s.trim().is_empty() => Some(s.as_str()),
        _ => None,
    }
}

/// What one tag states for `field`.
pub fn text(tag: &Tag, field: KnownField) -> Option<&str> {
    field.aliases().iter().find_map(|alias| {
        tag.items()
            .filter(|i| alias.matches(i.key()))
            .find_map(item_text)
    })
}

fn text_in<'a>(tags: &[&'a Tag], field: KnownField) -> Option<&'a str> {
    tags.iter().find_map(|tag| text(tag, field))
}

/// What a file's tags state for `field`: the chosen tag's, else the first
/// other tag's that states it (ID3v2 > Vorbis > MP4 > APE > RIFF INFO / AIFF
/// text > ID3v1).
pub fn field_text(file: &TaggedFile, field: KnownField) -> Option<&str> {
    text_in(&tags_of(file), field)
}

/// Every field a file's tags state, in the order of [`KnownField::ALL`].
pub fn fields(file: &TaggedFile) -> Vec<(KnownField, &str)> {
    let tags = tags_of(file);
    KnownField::ALL
        .iter()
        .filter_map(|&f| text_in(&tags, f).map(|t| (f, t)))
        .collect()
}

/// Whether an item under `key`, written to Vorbis comments and read back, would be
/// read as `field`.
fn reads_back_as(field: KnownField, key: &ItemKey) -> bool {
    let Some(name) = key.map_key(TagType::VorbisComments, true) else {
        return false;
    };
    let read = ItemKey::from_key(TagType::VorbisComments, name);
    field.aliases().iter().any(|alias| alias.matches(&read))
}

fn vorbis_view_of(tags: &[&Tag]) -> Option<Tag> {
    let mut view = (*tags.first()?).clone();
    view.re_map(TagType::VorbisComments);
    for field in KnownField::ALL {
        let Some(value) = text_in(tags, field) else {
            continue;
        };
        // Every item the Vorbis reader would take for this field goes, so that the
        // canonical one written below is the only one it finds.
        view.retain(|i| !reads_back_as(field, i.key()));
        view.push_unchecked(TagItem::new(
            ItemKey::from_key(TagType::VorbisComments, field.vorbis_key()),
            ItemValue::Text(value.to_owned()),
        ));
    }
    Some(view)
}

/// The file's chosen tag as Vorbis comments, with every field the file's tags
/// state written under its canonical Vorbis name, so that reading the Vorbis
/// comments states the same [`fields`]. `None` when the file has no tag.
pub fn vorbis_view(file: &TaggedFile) -> Option<Tag> {
    vorbis_view_of(&tags_of(file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_fixtures::testkit::{id3, id3::Id3Version, AiffBuilder, WavBuilder};
    use lofty::{Probe, TagExt};
    use pretty_assertions::assert_eq;
    use rstest::rstest;
    use std::io::Write;

    use KnownField as F;

    /// A tag of `tag_type` whose items carry the container's own keys.
    fn native(tag_type: TagType, items: &[(&str, &str)]) -> Tag {
        let mut tag = Tag::new(tag_type);
        for (key, value) in items {
            tag.push_unchecked(TagItem::new(
                ItemKey::from_key(tag_type, key),
                ItemValue::Text((*value).to_owned()),
            ));
        }
        tag
    }

    fn read_bytes(suffix: &str, bytes: &[u8]) -> (tempfile::NamedTempFile, TaggedFile) {
        let mut tmp = tempfile::NamedTempFile::with_suffix(suffix).unwrap();
        tmp.write_all(bytes).unwrap();
        tmp.flush().unwrap();
        let file = Probe::open(tmp.path()).unwrap().read().unwrap();
        (tmp, file)
    }

    // -----------------------------------------------------------------------
    // Characterisation: how lofty 0.18 exposes the containers' keys
    // -----------------------------------------------------------------------

    #[rstest]
    #[case(TagType::Id3v2, "TSRC", ItemKey::Isrc)]
    #[case(TagType::Id3v2, "TPUB", ItemKey::Label)]
    #[case(TagType::Id3v2, "TENC", ItemKey::EncodedBy)]
    #[case(TagType::Id3v2, "TBPM", ItemKey::IntegerBpm)]
    #[case(TagType::Id3v2, "TKEY", ItemKey::InitialKey)]
    #[case(TagType::Id3v2, "COMM", ItemKey::Comment)]
    #[case(TagType::Id3v2, "TDRC", ItemKey::RecordingDate)]
    // two keys of lofty's map share TSSE; the later one wins: it is no EncoderSoftware
    #[case(TagType::Id3v2, "TSSE", ItemKey::EncoderSettings)]
    // TOWN is the owner of the file, not Beatport's fileowner
    #[case(TagType::Id3v2, "TOWN", ItemKey::FileOwner)]
    #[case(TagType::VorbisComments, "ISRC", ItemKey::Isrc)]
    #[case(TagType::VorbisComments, "isrc", ItemKey::Isrc)]
    #[case(TagType::VorbisComments, "LABEL", ItemKey::Label)]
    #[case(TagType::VorbisComments, "ORGANIZATION", ItemKey::Label)]
    #[case(TagType::VorbisComments, "PUBLISHER", ItemKey::Publisher)]
    #[case(TagType::VorbisComments, "ENCODED-BY", ItemKey::EncodedBy)]
    #[case(TagType::VorbisComments, "ENCODER", ItemKey::EncoderSoftware)]
    #[case(TagType::VorbisComments, "BPM", ItemKey::Bpm)]
    #[case(TagType::VorbisComments, "KEY", ItemKey::InitialKey)]
    #[case(TagType::VorbisComments, "INITIALKEY", ItemKey::InitialKey)]
    #[case(TagType::VorbisComments, "COMMENT", ItemKey::Comment)]
    #[case(TagType::Mp4Ilst, "\u{a9}nam", ItemKey::TrackTitle)]
    #[case(TagType::Mp4Ilst, "\u{a9}cmt", ItemKey::Comment)]
    #[case(TagType::Mp4Ilst, "\u{a9}enc", ItemKey::EncodedBy)]
    #[case(TagType::Mp4Ilst, "\u{a9}too", ItemKey::EncoderSoftware)]
    #[case(TagType::Mp4Ilst, "tmpo", ItemKey::IntegerBpm)]
    #[case(TagType::Mp4Ilst, "----:com.apple.iTunes:ISRC", ItemKey::Isrc)]
    #[case(TagType::Mp4Ilst, "----:com.apple.iTunes:LABEL", ItemKey::Label)]
    #[case(TagType::Mp4Ilst, "----:com.apple.iTunes:BPM", ItemKey::Bpm)]
    #[case(
        TagType::Mp4Ilst,
        "----:com.apple.iTunes:initialkey",
        ItemKey::InitialKey
    )]
    #[case(TagType::Ape, "ISRC", ItemKey::Isrc)]
    #[case(TagType::Ape, "Label", ItemKey::Label)]
    #[case(TagType::Ape, "EncodedBy", ItemKey::EncodedBy)]
    #[case(TagType::Ape, "Comment", ItemKey::Comment)]
    #[case(TagType::RiffInfo, "INAM", ItemKey::TrackTitle)]
    #[case(TagType::RiffInfo, "ICMT", ItemKey::Comment)]
    #[case(TagType::RiffInfo, "ISFT", ItemKey::EncoderSoftware)]
    #[case(TagType::RiffInfo, "ITCH", ItemKey::EncodedBy)]
    #[case(TagType::AiffText, "NAME", ItemKey::TrackTitle)]
    #[case(TagType::AiffText, "AUTH", ItemKey::TrackArtist)]
    #[case(TagType::AiffText, "COMM", ItemKey::Comment)]
    fn lofty_maps_the_containers_own_keys_to_item_keys(
        #[case] tag_type: TagType,
        #[case] key: &str,
        #[case] expected: ItemKey,
    ) {
        assert_eq!(ItemKey::from_key(tag_type, key), expected);
    }

    #[rstest]
    #[case(TagType::Id3v2, "recording_date")]
    #[case(TagType::Id3v2, "Track_URL")]
    #[case(TagType::Id3v2, "isrc")]
    #[case(TagType::Id3v2, "ISRC")]
    #[case(TagType::Id3v2, "BPM")]
    #[case(TagType::VorbisComments, "recording_date")]
    #[case(TagType::VorbisComments, "TRACK_URL")]
    #[case(TagType::Mp4Ilst, "----:com.apple.iTunes:fileowner")]
    fn the_fields_without_a_typed_key_are_unknown_keys_in_their_original_case(
        #[case] tag_type: TagType,
        #[case] key: &str,
    ) {
        assert_eq!(
            ItemKey::from_key(tag_type, key),
            ItemKey::Unknown(key.to_owned())
        );
    }

    /// A `TXXX` frame is an unknown key named by its description, in the case it
    /// was written in; a `COMM` frame with a description is no item at all.
    #[test]
    fn a_txxx_frame_of_an_aiff_is_an_unknown_key_named_by_its_description() {
        let version = Id3Version::V24;
        let frames = [
            id3::text_frame(version, b"TIT2", "T"),
            id3::txxx_frame(version, "Recording_Date", "2023-05-05"),
            id3::txxx_frame(version, "isrc", "US83Z2314590"),
        ];
        let bytes = AiffBuilder::new().id3(id3::tag(version, &frames)).build();
        let (_tmp, file) = read_bytes(".aiff", &bytes);
        let tag = choose_tag(&file).unwrap();
        assert_eq!(tag.tag_type(), TagType::Id3v2);
        assert_eq!(
            tag.get_string(&ItemKey::Unknown("Recording_Date".into())),
            Some("2023-05-05")
        );
        assert_eq!(
            tag.get_string(&ItemKey::Unknown("isrc".into())),
            Some("US83Z2314590")
        );
        assert_eq!(tag.get_string(&ItemKey::Isrc), None);
    }

    /// RIFF INFO of a WAV is exposed with lofty's typed keys.
    #[test]
    fn the_info_list_of_a_wav_is_a_riff_info_tag() {
        let mut info = b"INFO".to_vec();
        info.extend(audio_fixtures::chunk(b"ICMT", b"a comment\0"));
        info.extend(audio_fixtures::chunk(b"ISFT", b"Some Encoder\0"));
        info.extend(audio_fixtures::chunk(b"ITCH", b"Some Technician\0"));
        let bytes = WavBuilder::new().chunk(b"LIST", info).build();
        let (_tmp, file) = read_bytes(".wav", &bytes);
        let tag = choose_tag(&file).unwrap();
        assert_eq!(tag.tag_type(), TagType::RiffInfo);
        assert_eq!(text(tag, F::Comment), Some("a comment"));
        assert_eq!(text(tag, F::EncoderSoftware), Some("Some Encoder"));
        assert_eq!(text(tag, F::EncodedBy), Some("Some Technician"));
    }

    // -----------------------------------------------------------------------
    // The table, per field and per container
    // -----------------------------------------------------------------------

    #[rstest]
    // ID3v2 frames
    #[case(TagType::Id3v2, "TSRC", F::Isrc)]
    #[case(TagType::Id3v2, "TPUB", F::Label)]
    #[case(TagType::Id3v2, "TENC", F::EncodedBy)]
    #[case(TagType::Id3v2, "TBPM", F::Bpm)]
    #[case(TagType::Id3v2, "TKEY", F::Key)]
    #[case(TagType::Id3v2, "COMM", F::Comment)]
    // TXXX descriptions, in any case
    #[case(TagType::Id3v2, "isrc", F::Isrc)]
    #[case(TagType::Id3v2, "ISRC", F::Isrc)]
    #[case(TagType::Id3v2, "label", F::Label)]
    #[case(TagType::Id3v2, "Organization", F::Label)]
    #[case(TagType::Id3v2, "publisher", F::Label)]
    #[case(TagType::Id3v2, "label_url", F::LabelUrl)]
    #[case(TagType::Id3v2, "LABEL_URL", F::LabelUrl)]
    #[case(TagType::Id3v2, "track_url", F::TrackUrl)]
    #[case(TagType::Id3v2, "Track_Url", F::TrackUrl)]
    #[case(TagType::Id3v2, "recording_date", F::RecordingDate)]
    #[case(TagType::Id3v2, "RECORDING_DATE", F::RecordingDate)]
    #[case(TagType::Id3v2, "fileowner", F::FileOwner)]
    #[case(TagType::Id3v2, "FileOwner", F::FileOwner)]
    #[case(TagType::Id3v2, "comment", F::Comment)]
    #[case(TagType::Id3v2, "BPM", F::Bpm)]
    #[case(TagType::Id3v2, "TBPM", F::Bpm)]
    #[case(TagType::Id3v2, "INITIALKEY", F::Key)]
    #[case(TagType::Id3v2, "initial_key", F::Key)]
    #[case(TagType::Id3v2, "KEY", F::Key)]
    #[case(TagType::Id3v2, "ENCODEDBY", F::EncodedBy)]
    // Vorbis names, in any case
    #[case(TagType::VorbisComments, "ISRC", F::Isrc)]
    #[case(TagType::VorbisComments, "LABEL", F::Label)]
    #[case(TagType::VorbisComments, "ORGANIZATION", F::Label)]
    #[case(TagType::VorbisComments, "PUBLISHER", F::Label)]
    #[case(TagType::VorbisComments, "recording_date", F::RecordingDate)]
    #[case(TagType::VorbisComments, "RECORDING_DATE", F::RecordingDate)]
    #[case(TagType::VorbisComments, "track_url", F::TrackUrl)]
    #[case(TagType::VorbisComments, "label_url", F::LabelUrl)]
    #[case(TagType::VorbisComments, "fileowner", F::FileOwner)]
    #[case(TagType::VorbisComments, "FILEOWNER", F::FileOwner)]
    #[case(TagType::VorbisComments, "COMMENT", F::Comment)]
    #[case(TagType::VorbisComments, "BPM", F::Bpm)]
    #[case(TagType::VorbisComments, "INITIALKEY", F::Key)]
    #[case(TagType::VorbisComments, "KEY", F::Key)]
    #[case(TagType::VorbisComments, "ENCODED-BY", F::EncodedBy)]
    #[case(TagType::VorbisComments, "ENCODER", F::EncoderSoftware)]
    // MP4 atoms
    #[case(TagType::Mp4Ilst, "----:com.apple.iTunes:ISRC", F::Isrc)]
    #[case(TagType::Mp4Ilst, "----:com.apple.iTunes:LABEL", F::Label)]
    #[case(TagType::Mp4Ilst, "\u{a9}cmt", F::Comment)]
    #[case(TagType::Mp4Ilst, "\u{a9}enc", F::EncodedBy)]
    #[case(TagType::Mp4Ilst, "\u{a9}too", F::EncoderSoftware)]
    #[case(TagType::Mp4Ilst, "tmpo", F::Bpm)]
    #[case(TagType::Mp4Ilst, "----:com.apple.iTunes:initialkey", F::Key)]
    // APE
    #[case(TagType::Ape, "ISRC", F::Isrc)]
    #[case(TagType::Ape, "Label", F::Label)]
    #[case(TagType::Ape, "EncodedBy", F::EncodedBy)]
    #[case(TagType::Ape, "Comment", F::Comment)]
    // RIFF INFO and AIFF text
    #[case(TagType::RiffInfo, "ICMT", F::Comment)]
    #[case(TagType::RiffInfo, "ISFT", F::EncoderSoftware)]
    #[case(TagType::RiffInfo, "ITCH", F::EncodedBy)]
    #[case(TagType::AiffText, "COMM", F::Comment)]
    fn a_container_key_states_its_field(
        #[case] tag_type: TagType,
        #[case] key: &str,
        #[case] field: KnownField,
    ) {
        let tag = native(tag_type, &[(key, "a value")]);
        assert_eq!(text(&tag, field), Some("a value"), "{tag_type:?} {key}");
        for other in KnownField::ALL.into_iter().filter(|f| *f != field) {
            assert_eq!(text(&tag, other), None, "{key} is no {other:?}");
        }
    }

    /// Several keys of one field in a tag: the first alias is the one that counts.
    #[test]
    fn within_a_tag_the_alias_order_decides() {
        let tag = native(
            TagType::Id3v2,
            &[
                ("TBPM", "128"),
                ("BPM", "130"),
                ("key", "2"),
                ("TKEY", "Am"),
            ],
        );
        assert_eq!(text(&tag, F::Bpm), Some("128"));
        assert_eq!(text(&tag, F::Key), Some("Am"));
        let tag = native(TagType::Id3v2, &[("publisher", "p"), ("organization", "o")]);
        assert_eq!(text(&tag, F::Label), Some("o"));
    }

    // -----------------------------------------------------------------------
    // Precedence between the tags of one file
    // -----------------------------------------------------------------------

    fn tag_types(tags: &[&Tag]) -> Vec<TagType> {
        tags.iter().map(|t| t.tag_type()).collect()
    }

    #[test]
    fn the_chosen_tag_comes_first_then_id3v2_vorbis_mp4_ape_riff_id3v1() {
        let tags = [
            native(TagType::Id3v1, &[]),
            native(TagType::RiffInfo, &[]),
            native(TagType::Ape, &[]),
            native(TagType::Mp4Ilst, &[]),
            native(TagType::VorbisComments, &[]),
            native(TagType::Id3v2, &[]),
            native(TagType::AiffText, &[]),
        ];
        assert_eq!(
            tag_types(&ordered(Some(&tags[0]), &tags)),
            [
                TagType::Id3v1,
                TagType::Id3v2,
                TagType::VorbisComments,
                TagType::Mp4Ilst,
                TagType::Ape,
                TagType::RiffInfo,
                TagType::AiffText,
            ]
        );
        assert_eq!(
            tag_types(&ordered(Some(&tags[3]), &tags))[..3],
            [TagType::Mp4Ilst, TagType::Id3v2, TagType::VorbisComments]
        );
        assert_eq!(ordered(None, &[]).len(), 0);
    }

    #[test]
    fn other_tags_fill_only_what_the_chosen_tag_lacks() {
        let tags = [
            native(TagType::Id3v2, &[("TPUB", "chosen label")]),
            native(
                TagType::VorbisComments,
                &[("LABEL", "vorbis label"), ("ISRC", "VORBIS1")],
            ),
            native(TagType::Id3v1, &[("COMM", "v1 comment")]),
        ];
        let tags = ordered(Some(&tags[0]), &tags);
        assert_eq!(text_in(&tags, F::Label), Some("chosen label"));
        assert_eq!(text_in(&tags, F::Isrc), Some("VORBIS1"));
        assert_eq!(text_in(&tags, F::Bpm), None);
    }

    #[test]
    fn the_fields_of_a_file_are_those_of_its_chosen_tag() {
        let version = Id3Version::V24;
        let frames = [
            id3::text_frame(version, b"TIT2", "T"),
            id3::txxx_frame(version, "isrc", "US83Z2314590"),
            id3::txxx_frame(version, "Track_URL", "https://example.com/t"),
        ];
        let bytes = AiffBuilder::new().id3(id3::tag(version, &frames)).build();
        let (_tmp, file) = read_bytes(".aiff", &bytes);
        assert_eq!(
            fields(&file),
            vec![
                (F::Isrc, "US83Z2314590"),
                (F::TrackUrl, "https://example.com/t")
            ]
        );
        assert_eq!(field_text(&file, F::Isrc), Some("US83Z2314590"));
        assert_eq!(field_text(&file, F::Label), None);
    }

    // -----------------------------------------------------------------------
    // The round-trip law: the Vorbis view states the fields of its source
    // -----------------------------------------------------------------------

    // audio-fixtures builds no FLAC, so the one the repository bundles is the
    // container the view is written into.
    const SILENCE_FLAC: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../audio_decoder/benches/test_data/silence.flac"
    );

    /// `view` written into a FLAC and read back.
    fn through_a_flac(view: &Tag) -> (tempfile::NamedTempFile, TaggedFile) {
        let bytes = std::fs::read(SILENCE_FLAC).unwrap();
        let (tmp, _) = read_bytes(".flac", &bytes);
        view.save_to_path(tmp.path()).unwrap();
        let file = Probe::open(tmp.path()).unwrap().read().unwrap();
        (tmp, file)
    }

    fn assert_the_view_states_the_fields_of(source: &Tag, expected: &[KnownField]) {
        let view = vorbis_view_of(&[source]).expect("a view");
        assert_eq!(view.tag_type(), TagType::VorbisComments);
        let (_tmp, flac) = through_a_flac(&view);
        for field in expected {
            assert!(
                text(source, *field).is_some(),
                "the source states no {field:?}"
            );
        }
        for field in KnownField::ALL {
            // the vendor string reads back as an EncoderSoftware the source did not state
            if field == F::EncoderSoftware && text(source, field).is_none() {
                continue;
            }
            assert_eq!(
                field_text(&flac, field),
                text(source, field),
                "{field:?} of a {:?} tag",
                source.tag_type()
            );
        }
    }

    #[rstest]
    #[case::id3v2_frames(TagType::Id3v2, &[("TSRC", "US1"), ("TPUB", "Lab"), ("TENC", "Enc"), ("TBPM", "128"), ("TKEY", "Am"), ("COMM", "A comment")], &[F::Isrc, F::Label, F::EncodedBy, F::Bpm, F::Key, F::Comment])]
    #[case::id3v2_txxx(TagType::Id3v2, &[("isrc", "US1"), ("Label", "Lab"), ("label_url", "https://l"), ("recording_date", "2023-05-05"), ("Track_URL", "https://t"), ("fileowner", "99"), ("comment", "Purchased"), ("BPM", "120.00"), ("INITIALKEY", "G# Minor"), ("ENCODEDBY", "Beatport")], &[F::Isrc, F::Label, F::LabelUrl, F::RecordingDate, F::TrackUrl, F::FileOwner, F::Comment, F::Bpm, F::Key, F::EncodedBy])]
    #[case::id3v2_organization(TagType::Id3v2, &[("ORGANIZATION", "Org")], &[F::Label])]
    #[case::id3v2_tbpm_description(TagType::Id3v2, &[("TBPM", "120"), ("TKEY", "Abm")], &[F::Bpm, F::Key])]
    #[case::vorbis(TagType::VorbisComments, &[("isrc", "US1"), ("ORGANIZATION", "Org"), ("recording_date", "2023-05-05"), ("TRACK_URL", "https://t"), ("label_url", "https://l"), ("FILEOWNER", "99"), ("COMMENT", "c"), ("BPM", "128"), ("KEY", "Am"), ("ENCODED-BY", "me")], &[F::Isrc, F::Label, F::RecordingDate, F::TrackUrl, F::LabelUrl, F::FileOwner, F::Comment, F::Bpm, F::Key, F::EncodedBy])]
    #[case::vorbis_publisher(TagType::VorbisComments, &[("PUBLISHER", "Pub")], &[F::Label])]
    #[case::mp4(TagType::Mp4Ilst, &[("----:com.apple.iTunes:ISRC", "US1"), ("----:com.apple.iTunes:LABEL", "Lab"), ("\u{a9}cmt", "c"), ("\u{a9}enc", "e"), ("\u{a9}too", "Tool 1.0"), ("tmpo", "128"), ("----:com.apple.iTunes:initialkey", "Am")], &[F::Isrc, F::Label, F::Comment, F::EncodedBy, F::EncoderSoftware, F::Bpm, F::Key])]
    #[case::ape(TagType::Ape, &[("ISRC", "US1"), ("Label", "Lab"), ("EncodedBy", "e"), ("Comment", "c")], &[F::Isrc, F::Label, F::EncodedBy, F::Comment])]
    #[case::riff_info(TagType::RiffInfo, &[("ICMT", "c"), ("ISFT", "Tool 1.0"), ("ITCH", "tech")], &[F::Comment, F::EncoderSoftware, F::EncodedBy])]
    #[case::aiff_text(TagType::AiffText, &[("COMM", "c")], &[F::Comment])]
    #[case::conflicting_key(TagType::Id3v2, &[("KEY", "2"), ("TKEY", "Am")], &[F::Key])]
    #[case::conflicting_label(TagType::Id3v2, &[("TPUB", "y"), ("ORGANIZATION", "x")], &[F::Label])]
    #[case::conflicting_bpm(TagType::Id3v2, &[("TBPM", "128"), ("BPM", "130")], &[F::Bpm])]
    #[case::conflicting_vorbis_label(TagType::VorbisComments, &[("PUBLISHER", "p"), ("ORGANIZATION", "o"), ("LABEL", "l")], &[F::Label])]
    #[case::mp4_freeform(TagType::Mp4Ilst, &[("----:com.apple.iTunes:recording_date", "2023-05-05"), ("----:com.apple.iTunes:track_url", "https://t"), ("----:com.apple.iTunes:label_url", "https://l"), ("----:com.apple.iTunes:fileowner", "99")], &[F::RecordingDate, F::TrackUrl, F::LabelUrl, F::FileOwner])]
    fn converting_to_vorbis_comments_keeps_every_field(
        #[case] tag_type: TagType,
        #[case] items: &[(&str, &str)],
        #[case] expected: &[KnownField],
    ) {
        assert_the_view_states_the_fields_of(&native(tag_type, items), expected);
    }

    #[test]
    fn a_field_stated_by_another_tag_is_written_too() {
        let other = [("ISRC", "US1"), ("LABEL", "other")];
        let tags = [
            native(TagType::Id3v2, &[("TPUB", "chosen")]),
            native(TagType::VorbisComments, &other),
        ];
        let view = vorbis_view_of(&ordered(Some(&tags[0]), &tags)).unwrap();
        let (_tmp, flac) = through_a_flac(&view);
        assert_eq!(field_text(&flac, F::Label), Some("chosen"));
        assert_eq!(field_text(&flac, F::Isrc), Some("US1"));
    }

    /// The same field under several spellings makes one Vorbis comment, not
    /// several that differ only in case or in key.
    #[test]
    fn a_field_is_written_under_its_canonical_name_only() {
        let items = [
            ("TPUB", "Lab"),
            ("label", "Lab"),
            ("COMM", "c"),
            ("comment", "d"),
        ];
        let source = native(TagType::Id3v2, &items);
        let view = vorbis_view_of(&[&source]).unwrap();
        let names: Vec<String> = view
            .items()
            .filter_map(|i| i.key().map_key(TagType::VorbisComments, true))
            .map(str::to_ascii_uppercase)
            .collect();
        let count = |name: &str| names.iter().filter(|n| *n == name).count();
        assert_eq!(count("LABEL"), 1, "{names:?}");
        assert_eq!(count("COMMENT"), 1, "{names:?}");
    }

    /// Items of a field the view does not write over (a Vorbis tag with the
    /// field under two names) never survive next to the canonical one.
    #[test]
    fn items_that_read_back_as_the_field_do_not_survive_next_to_the_canonical_one() {
        let items = [("publisher", "p"), ("ORGANIZATION", "o"), ("LABEL", "l")];
        let source = native(TagType::VorbisComments, &items);
        let view = vorbis_view_of(&[&source]).unwrap();
        let labels = view.items().filter(|i| reads_back_as(F::Label, i.key()));
        assert_eq!(labels.count(), 1);
        assert_eq!(text(&view, F::Label), text(&source, F::Label));
    }

    #[test]
    fn a_file_without_a_tag_has_no_view() {
        assert!(vorbis_view_of(&[]).is_none());
    }

    // -----------------------------------------------------------------------
    // The table itself
    // -----------------------------------------------------------------------

    /// An exhaustive match: a new field cannot be added without this test (and so
    /// `ALL`) being looked at.
    fn index(field: KnownField) -> usize {
        match field {
            F::Bpm => 0,
            F::Key => 1,
            F::Isrc => 2,
            F::Label => 3,
            F::RecordingDate => 4,
            F::TrackUrl => 5,
            F::LabelUrl => 6,
            F::FileOwner => 7,
            F::Comment => 8,
            F::EncoderSoftware => 9,
            F::EncodedBy => 10,
        }
    }

    #[test]
    fn all_lists_every_field_once() {
        let mut indexes: Vec<usize> = KnownField::ALL.iter().map(|f| index(*f)).collect();
        indexes.sort_unstable();
        let expected: Vec<usize> = (0..=index(F::EncodedBy)).collect();
        assert_eq!(indexes, expected);
    }

    /// The canonical Vorbis name of a field is read back as that field and as no
    /// other.
    #[test]
    fn the_vorbis_key_of_a_field_reads_back_as_that_field_only() {
        for field in KnownField::ALL {
            let name = field.vorbis_key();
            let key = ItemKey::from_key(TagType::VorbisComments, name);
            for other in KnownField::ALL {
                let reads = other.aliases().iter().any(|a| a.matches(&key));
                assert_eq!(reads, other == field, "{name} as {other:?}");
            }
        }
    }

    // -----------------------------------------------------------------------
    // Blank and binary values state nothing
    // -----------------------------------------------------------------------

    fn push(tag: &mut Tag, key: ItemKey, value: ItemValue) {
        tag.push_unchecked(TagItem::new(key, value));
    }

    #[test]
    fn a_blank_or_binary_value_does_not_mask_a_later_alias() {
        let mut tag = Tag::new(TagType::Id3v2);
        push(&mut tag, ItemKey::Isrc, ItemValue::Text("".into()));
        push(&mut tag, ItemKey::Isrc, ItemValue::Binary(vec![1, 2]));
        let unknown = ItemKey::Unknown("isrc".into());
        push(&mut tag, unknown, ItemValue::Text("US1".into()));
        assert_eq!(text(&tag, F::Isrc), Some("US1"));

        let mut blank = Tag::new(TagType::Id3v2);
        push(&mut blank, ItemKey::Isrc, ItemValue::Text(" \t".into()));
        assert_eq!(text(&blank, F::Isrc), None);
    }

    #[test]
    fn a_blank_value_does_not_mask_a_lower_ranked_tag() {
        let tags = [
            native(TagType::Id3v2, &[("TSRC", " ")]),
            native(TagType::VorbisComments, &[("ISRC", "US2")]),
        ];
        let tags = ordered(Some(&tags[0]), &tags);
        assert_eq!(text_in(&tags, F::Isrc), Some("US2"));
    }

    // -----------------------------------------------------------------------
    // MP4 freeform atoms
    // -----------------------------------------------------------------------

    #[rstest]
    #[case("----:com.apple.iTunes:recording_date", F::RecordingDate)]
    #[case("----:com.apple.iTunes:track_url", F::TrackUrl)]
    #[case("----:com.apple.iTunes:label_url", F::LabelUrl)]
    #[case("----:com.apple.iTunes:fileowner", F::FileOwner)]
    #[case("----:com.apple.itunes:FileOwner", F::FileOwner)]
    fn an_mp4_freeform_atom_states_the_beatport_fields(
        #[case] atom: &str,
        #[case] field: KnownField,
    ) {
        let tag = native(TagType::Mp4Ilst, &[(atom, "a value")]);
        assert_eq!(text(&tag, field), Some("a value"));
    }
}
