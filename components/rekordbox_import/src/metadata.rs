//! The metadata kind of an import (ADR-057, ADR-063): what a rekordbox track says about itself
//! that the library has a tag for, or keeps as a `rekordbox.<name>` service fact.
//!
//! The rules (ADR-063 guard):
//!
//! - Only today's shapes are written: the existing undotted family tags, as the rekordbox
//!   source, and `rekordbox.*` service facts for the fields with no family ([`service_key`]).
//!   Nothing plain comes from the stick (added date, bitrate, sample rate, duration, size,
//!   format, cover art, play count).
//! - The comparison is in the stick's form. The library track as the node projects it is
//!   turned into the tags `pioneer_export` writes for it ([`pioneer_export::stick_tags`]), so a
//!   stick MDMA wrote reads back as unchanged. The `rekordbox.*` facts are compared with the
//!   library's current ones (`GetServiceFacts`). Neither is re-folded from raw facts here.
//! - An empty rekordbox field never clears anything, and is not counted.
//! - The My Tags are one field, `rekordbox.my_tags`: the tags as a sorted JSON list
//!   ([`my_tags_text`]), so the same tags in any order are the same fact.
//! - Copies of one library track decide each field together: when every copy that states it
//!   agrees it is compared and written; when they disagree nothing is written for it.

use std::collections::{BTreeSet, HashMap};

use library_ipc_client::{ServiceFactList, TrackInfo};
use music_facts::{
    Album, Artist, DiscNumber, Isrc, MusicValue, OpaqueValue, ServiceKey, Title, TrackNumber, Year,
};
use pioneer_export::{stick_tags, StickTags, StickTrack};
use rekordbox_import_report::MetadataField;
use rekordbox_xml::{MyTag, RekordboxTrack};
use serde_json::Value;

/// The namespace of the service facts of the fields with no family.
pub(crate) const NAMESPACE: &str = "rekordbox";

/// The service key of `field` when it is kept as a `rekordbox.<name>` service fact; none for a
/// field the library has a family for. The one table of which field is which.
pub(crate) fn service_key(field: MetadataField) -> Option<ServiceKey> {
    use MetadataField as F;
    match field {
        F::Composer
        | F::Remixer
        | F::OriginalArtist
        | F::Lyricist
        | F::MixName
        | F::Colour
        | F::Message
        | F::ReleaseDate
        | F::MyTags => Some(
            ServiceKey::new(format!("{NAMESPACE}.{}", field.wire())).expect("a valid service key"),
        ),
        F::Title
        | F::Artist
        | F::Album
        | F::AlbumArtist
        | F::TrackNumber
        | F::DiscNumber
        | F::Year
        | F::Genre
        | F::Label
        | F::Comment
        | F::Isrc
        | F::Unknown => None,
    }
}

/// The fact a field is written as.
pub(crate) enum Fact {
    /// A value of an existing family, written as the rekordbox source.
    Typed(MusicValue),
    /// A `rekordbox.<name>` service fact (ADR-035, ADR-053).
    Service(ServiceKey, OpaqueValue),
}

impl From<MusicValue> for Fact {
    fn from(value: MusicValue) -> Self {
        Self::Typed(value)
    }
}

/// The My Tags as the text of the `rekordbox.my_tags` fact: each tag once, sorted by
/// category then name, as a JSON list of `{"category", "name"}`; empty for no tags.
fn my_tags_text(tags: &[MyTag]) -> String {
    let sorted: BTreeSet<&MyTag> = tags.iter().collect();
    if sorted.is_empty() {
        return String::new();
    }
    let list = sorted
        .into_iter()
        .map(|tag| serde_json::json!({ "category": tag.category, "name": tag.name }))
        .collect();
    Value::Array(list).to_string()
}

/// The JSON of the service fact of `field` that says `text`: a JSON list for the My Tags
/// (their text is one, [`my_tags_text`]), else the text as a string.
fn service_json(field: MetadataField, text: &str) -> Option<Value> {
    match field {
        MetadataField::MyTags => serde_json::from_str(text).ok(),
        _ => Some(Value::String(text.to_owned())),
    }
}

/// The text of the service fact `json` of `field`, as [`service_json`] makes it; none for a
/// value of another shape.
fn service_text(field: MetadataField, json: &Value) -> Option<String> {
    match field {
        MetadataField::MyTags => json.is_array().then(|| json.to_string()),
        _ => json.as_str().map(str::to_owned),
    }
}

/// The fact that says `text` of `field`; none when the text is no value of it.
fn fact(field: MetadataField, text: &str) -> Option<Fact> {
    use MetadataField as F;
    if let Some(key) = service_key(field) {
        let value = OpaqueValue::new(service_json(field, text)?).ok()?;
        return Some(Fact::Service(key, value));
    }
    let value = match field {
        F::Title => MusicValue::Title(Title::new(text)),
        F::Artist => MusicValue::Artist(Artist::new(text)),
        F::Album => MusicValue::Album(Album::new(text)),
        F::AlbumArtist => MusicValue::AlbumArtist(Artist::new(text)),
        F::TrackNumber => MusicValue::TrackNumber(TrackNumber::new(text.parse().ok()?)),
        F::DiscNumber => MusicValue::DiscNumber(DiscNumber::new(text.parse().ok()?)),
        F::Year => MusicValue::Year(Year::new(text.parse().ok()?)),
        // The genre family the stick export reads (`export_tags`): `MainGenre`.
        F::Genre => MusicValue::MainGenre(text.to_owned()),
        F::Label => MusicValue::Label(text.to_owned()),
        F::Comment => MusicValue::Comment(text.to_owned()),
        F::Isrc => MusicValue::Isrc(Isrc::new(text)),
        _ => return None,
    };
    Some(value.into())
}

/// What one side states of every field, as text in the stick's form; empty is none.
struct Stated {
    tags: StickTags,
    service: HashMap<MetadataField, String>,
}

impl Stated {
    /// What a rekordbox track states.
    fn of_rekordbox(track: &RekordboxTrack) -> Self {
        use MetadataField as F;
        let service = [
            (F::Composer, &track.composer),
            (F::Remixer, &track.remixer),
            (F::OriginalArtist, &track.original_artist),
            (F::Lyricist, &track.lyricist),
            (F::MixName, &track.mix_name),
            (F::Colour, &track.colour),
            (F::Message, &track.message),
            (F::ReleaseDate, &track.release_date),
        ]
        .into_iter()
        .filter_map(|(field, text)| Some((field, text.clone()?)))
        .chain(Some((F::MyTags, my_tags_text(&track.my_tags))).filter(|(_, t)| !t.is_empty()))
        .collect();
        Self {
            tags: incoming_tags(track),
            service,
        }
    }

    /// What the library shows now: the tags the stick export writes of the projected track,
    /// and the current `rekordbox.*` service facts.
    fn of_library(info: &TrackInfo, service: &ServiceFactList) -> Self {
        let service = MetadataField::ALL
            .into_iter()
            .filter_map(|field| {
                let key = service_key(field)?;
                let (_, value) = service.iter().find(|(k, _)| *k == key)?;
                Some((field, service_text(field, value.as_json())?))
            })
            .collect();
        Self {
            tags: stick_tags(&StickTrack::tagged(info.clone())),
            service,
        }
    }

    fn text(&self, field: MetadataField) -> String {
        use MetadataField as F;
        let number = |n: u32| if n == 0 { String::new() } else { n.to_string() };
        let tags = &self.tags;
        match field {
            F::Title => tags.title.clone(),
            F::Artist => tags.artist.clone(),
            F::Album => tags.album.clone(),
            F::AlbumArtist => tags.album_artist.clone(),
            F::TrackNumber => number(tags.track_number),
            F::DiscNumber => number(u32::from(tags.disc_number)),
            F::Year => number(u32::from(tags.year)),
            F::Genre => tags.genre.clone(),
            F::Label => tags.label.clone(),
            F::Comment => tags.comment.clone(),
            F::Isrc => tags.isrc.clone(),
            _ => self.service.get(&field).cloned().unwrap_or_default(),
        }
    }
}

/// The year of a rekordbox `Year`: its first four characters (`2019-05-02` is 2019).
fn year_of(text: &str) -> Option<u16> {
    text.trim().get(..4)?.parse().ok()
}

/// The tags rekordbox states, in the stick's form.
fn incoming_tags(track: &RekordboxTrack) -> StickTags {
    StickTags {
        title: track.name.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        album_artist: track.album_artist.clone().unwrap_or_default(),
        genre: track.genre.clone(),
        label: track.label.clone().unwrap_or_default(),
        comment: track.comment.clone().unwrap_or_default(),
        isrc: track.isrc.clone().unwrap_or_default(),
        year: track.year.as_deref().and_then(year_of).unwrap_or_default(),
        track_number: track.track_number.unwrap_or_default(),
        disc_number: track
            .disc_number
            .and_then(|n| u16::try_from(n).ok())
            .unwrap_or_default(),
    }
}

/// A field that differs, and what to write for it.
pub(crate) struct Field {
    pub(crate) field: MetadataField,
    /// What the library has, as text; none when it has nothing.
    pub(crate) old: Option<String>,
    pub(crate) new: String,
    pub(crate) fact: Fact,
}

/// A field the copies of one library track state differently: nothing is written for it.
pub(crate) struct Conflict {
    pub(crate) field: MetadataField,
    pub(crate) old: Option<String>,
    /// The copies that state the field.
    pub(crate) copies: usize,
}

/// What an import does about the metadata of one library track.
#[derive(Default)]
pub(crate) struct Plan {
    pub(crate) changes: Vec<Field>,
    pub(crate) conflicts: Vec<Conflict>,
    /// Fields the library already has as rekordbox states them.
    pub(crate) unchanged: usize,
    /// Fields whose stated text is no value of them (a service text over the size limit).
    pub(crate) failed: usize,
}

/// What to do about the metadata of the library track `existing` (as the node projects it),
/// stated by its rekordbox `copies`. `service` is its current `rekordbox.*` facts; with none
/// (they could not be read) the service fields are left alone.
pub(crate) fn plan(
    copies: &[&RekordboxTrack],
    existing: &TrackInfo,
    service: Option<&ServiceFactList>,
) -> Plan {
    let no_service = ServiceFactList::new();
    let current = Stated::of_library(existing, service.unwrap_or(&no_service));
    let stated: Vec<Stated> = copies.iter().map(|t| Stated::of_rekordbox(t)).collect();
    let mut plan = Plan::default();
    for field in MetadataField::ALL {
        if service.is_none() && service_key(field).is_some() {
            continue;
        }
        let texts: Vec<String> = stated
            .iter()
            .map(|s| s.text(field))
            .filter(|t| !t.is_empty())
            .collect();
        let Some(incoming) = texts.first() else {
            continue;
        };
        let old = Some(current.text(field)).filter(|c| !c.is_empty());
        if texts.iter().any(|t| t != incoming) {
            plan.conflicts.push(Conflict {
                field,
                old,
                copies: texts.len(),
            });
            continue;
        }
        if old.as_ref() == Some(incoming) {
            plan.unchanged += 1;
            continue;
        }
        match fact(field, incoming) {
            Some(fact) => plan.changes.push(Field {
                field,
                old,
                new: incoming.clone(),
                fact,
            }),
            None => plan.failed += 1,
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply::canonical_results;
    use crate::enrich::{EnrichReport, Enricher};
    use crate::precision::ImportInput;
    use crate::report;
    use crate::test_support::FakeLibrary;
    use library_ipc_client::{
        rekordbox_source, user_fact_source, ContentHash, LibraryRequest, OpenMusicValue,
    };
    use pretty_assertions::assert_eq;
    use rekordbox_import_report::{
        Change, ChangeAction, ChangeWhy, FactKind, FactTally, MetadataField,
    };
    use serde_json::json;

    fn hash() -> ContentHash {
        ContentHash::new(format!("sha256:{}", "a".repeat(64)))
    }

    /// Import the metadata of `tracks`, all matched to the one library track, as a stick.
    fn import(lib: &FakeLibrary, tracks: &[RekordboxTrack], dry_run: bool) -> EnrichReport {
        let raw: Vec<_> = tracks
            .iter()
            .map(|t| {
                (
                    t,
                    track_matcher::MatchResult::Definitive(
                        hash(),
                        track_matcher::MatchConfidence::ArtistTitleDuration,
                    ),
                )
            })
            .collect();
        let results = canonical_results(&raw, &lib.backend);
        let matched = report::matched(&results);
        let choices = report::grid_choices(&results);
        Enricher::new(
            &lib.backend,
            ImportInput::stick("test"),
            dry_run,
            rekordbox_import_report::Mode::default(),
        )
        .matched(&matched, &choices, None, &mut |_, _| {})
    }

    /// A track whose every field of the metadata kind is stated.
    fn full() -> RekordboxTrack {
        RekordboxTrack {
            name: "Sunrise".into(),
            artist: "Someone".into(),
            album: "Dawn".into(),
            genre: "Techno".into(),
            track_number: Some(3),
            disc_number: Some(2),
            year: Some("2019".into()),
            label: Some("Label".into()),
            comment: Some("Nice".into()),
            album_artist: Some("Various".into()),
            composer: Some("Comp".into()),
            remixer: Some("Remix".into()),
            original_artist: Some("Orig".into()),
            mix_name: Some("Extended".into()),
            isrc: Some("GBAAA1900001".into()),
            colour: Some("Rose".into()),
            lyricist: Some("Lyr".into()),
            release_date: Some("2019-05-02".into()),
            message: Some("Hi".into()),
            my_tags: vec![tag("Mood", "Dark"), tag("Genre", "Techno")],
            ..RekordboxTrack::default()
        }
    }

    fn tag(category: &str, name: &str) -> MyTag {
        MyTag {
            category: category.into(),
            name: name.into(),
        }
    }

    /// The `rekordbox.my_tags` fact of `full()`'s tags: sorted, as the import writes it.
    fn full_my_tags() -> serde_json::Value {
        json!([
            { "category": "Genre", "name": "Techno" },
            { "category": "Mood", "name": "Dark" },
        ])
    }

    /// The service keys of the fields with no family, from the one table.
    fn service_keys() -> Vec<String> {
        MetadataField::ALL
            .into_iter()
            .filter_map(service_key)
            .map(|key| key.as_str().to_owned())
            .collect()
    }

    /// What the library holds when it has every field of `full()` already.
    fn seeded(lib: &FakeLibrary) {
        let user = user_fact_source("0");
        let seed = |fact: MusicValue| lib.seed(&hash(), fact, user.clone());
        seed(MusicValue::Title(Title::new("Sunrise")));
        seed(MusicValue::Artist(Artist::new("Someone")));
        seed(MusicValue::Album(Album::new("Dawn")));
        seed(MusicValue::AlbumArtist(Artist::new("Various")));
        seed(MusicValue::TrackNumber(TrackNumber::new(3)));
        seed(MusicValue::DiscNumber(DiscNumber::new(2)));
        seed(MusicValue::Year(Year::new(2019)));
        seed(MusicValue::MainGenre("Techno".into()));
        seed(MusicValue::Label("Label".into()));
        seed(MusicValue::Comment("Nice".into()));
        seed(MusicValue::Isrc(Isrc::new("GBAAA1900001")));
        for (key, value) in service_keys().iter().zip([
            "Comp",
            "Remix",
            "Orig",
            "Lyr",
            "Extended",
            "Rose",
            "Hi",
            "2019-05-02",
        ]) {
            lib.seed_service(&hash(), key, json!(value));
        }
        lib.seed_service(&hash(), "rekordbox.my_tags", full_my_tags());
    }

    fn tally(applied: usize, unchanged: usize) -> FactTally {
        FactTally {
            applied,
            unchanged,
            ..FactTally::default()
        }
    }

    #[test]
    fn every_field_is_written_when_the_library_has_none() {
        let lib = FakeLibrary::new();
        let report = import(&lib, &[full()], false);
        assert_eq!(report.facts.metadata, tally(20, 0));
        assert_eq!(lib.write_count(), 20);
        assert_eq!(report.changes.len(), 20);
        let facts = lib.facts_of(&hash());
        for expected in [
            MusicValue::Title(Title::new("Sunrise")),
            MusicValue::Artist(Artist::new("Someone")),
            MusicValue::Album(Album::new("Dawn")),
            MusicValue::AlbumArtist(Artist::new("Various")),
            MusicValue::TrackNumber(TrackNumber::new(3)),
            MusicValue::DiscNumber(DiscNumber::new(2)),
            MusicValue::Year(Year::new(2019)),
            MusicValue::MainGenre("Techno".into()),
            MusicValue::Label("Label".into()),
            MusicValue::Comment("Nice".into()),
            MusicValue::Isrc(Isrc::new("GBAAA1900001")),
        ] {
            assert!(facts.contains(&expected), "{expected:?} in {facts:?}");
        }
        assert_eq!(
            lib.service_facts_of(&hash(), "rekordbox.composer"),
            vec!["\"Comp\""]
        );
        // Every write is the rekordbox source's.
        assert!(lib.writes().iter().all(|r| matches!(
            r,
            LibraryRequest::WriteFact { source: Some(s), .. } if s.same_source(&rekordbox_source("any"))
        )));
    }

    #[test]
    fn what_the_library_already_has_is_unchanged_and_writes_nothing() {
        let lib = FakeLibrary::new();
        seeded(&lib);
        let report = import(&lib, &[full()], false);
        assert_eq!(report.facts.metadata, tally(0, 20));
        assert_eq!(lib.write_count(), 0);
        assert_eq!(report.changes, vec![]);
    }

    #[test]
    fn a_rekordbox_field_that_is_empty_clears_nothing_and_counts_nothing() {
        let lib = FakeLibrary::new();
        seeded(&lib);
        let report = import(&lib, &[RekordboxTrack::default()], false);
        assert_eq!(report.facts.metadata, FactTally::default());
        assert_eq!(lib.write_count(), 0);
    }

    #[test]
    fn an_artist_changed_in_rekordbox_is_exactly_one_artist_write() {
        let lib = FakeLibrary::new();
        seeded(&lib);
        let changed = RekordboxTrack {
            artist: "Someone Else".into(),
            ..full()
        };
        let report = import(&lib, &[changed], false);
        assert_eq!(report.facts.metadata, tally(1, 19));
        let writes = lib.writes();
        assert_eq!(writes.len(), 1, "{writes:?}");
        assert!(matches!(
            &writes[0],
            LibraryRequest::WriteFact { fact: OpenMusicValue::Known(MusicValue::Artist(a)), .. }
                if a.as_str() == "Someone Else"
        ));
        assert_eq!(
            crate::words::metadata_line(&report.changes[0]).as_deref(),
            Some("Someone Else - Sunrise: Artist: \"Someone\" \u{2192} \"Someone Else\"")
        );
        // Said again, it is what the library shows.
        let again = import(
            &lib,
            &[RekordboxTrack {
                artist: "Someone Else".into(),
                ..full()
            }],
            false,
        );
        assert_eq!(again.facts.metadata, tally(0, 20));
        assert_eq!(lib.write_count(), 1);
    }

    /// One field at a time: written when the library has another value, unchanged when it
    /// has the same, and never cleared by an empty one.
    #[test]
    fn each_tag_is_written_unchanged_or_left_alone_on_its_own() {
        type Set = fn(&mut RekordboxTrack, bool);
        use MetadataField as F;
        let cases: [(MetadataField, Set); 11] = [
            (F::Title, |t, on| {
                t.name = if on { "T".into() } else { String::new() }
            }),
            (F::Artist, |t, on| {
                t.artist = if on { "A".into() } else { String::new() }
            }),
            (F::Album, |t, on| {
                t.album = if on { "Al".into() } else { String::new() }
            }),
            (F::AlbumArtist, |t, on| {
                t.album_artist = on.then(|| "AA".into())
            }),
            (F::TrackNumber, |t, on| t.track_number = on.then_some(7)),
            (F::DiscNumber, |t, on| t.disc_number = on.then_some(2)),
            (F::Year, |t, on| t.year = on.then(|| "2001".into())),
            (F::Genre, |t, on| {
                t.genre = if on { "G".into() } else { String::new() }
            }),
            (F::Label, |t, on| t.label = on.then(|| "L".into())),
            (F::Comment, |t, on| t.comment = on.then(|| "C".into())),
            (F::Isrc, |t, on| t.isrc = on.then(|| "I".into())),
        ];
        for (kind, set) in cases {
            let mut stated = RekordboxTrack::default();
            set(&mut stated, true);
            let mut empty = RekordboxTrack::default();
            set(&mut empty, false);

            // Nothing in the library: written, and then unchanged.
            let lib = FakeLibrary::new();
            let first = import(&lib, std::slice::from_ref(&stated), false);
            assert_eq!(first.facts.metadata, tally(1, 0), "{kind:?}");
            assert_eq!(first.changes.len(), 1, "{kind:?}");
            let second = import(&lib, std::slice::from_ref(&stated), false);
            assert_eq!(second.facts.metadata, tally(0, 1), "{kind:?}");
            assert_eq!(lib.write_count(), 1, "{kind:?}");

            // Empty from rekordbox: it clears nothing and says nothing.
            let third = import(&lib, std::slice::from_ref(&empty), false);
            assert_eq!(third.facts.metadata, FactTally::default(), "{kind:?}");
            assert_eq!(lib.write_count(), 1, "{kind:?}");
        }
    }

    #[test]
    fn a_service_fact_is_written_only_when_it_differs_from_the_current_one() {
        let lib = FakeLibrary::new();
        let with = |composer: &str| RekordboxTrack {
            composer: Some(composer.into()),
            ..RekordboxTrack::default()
        };
        let first = import(&lib, &[with("A")], false);
        assert_eq!(first.facts.metadata, tally(1, 0));
        assert_eq!(
            lib.service_facts_of(&hash(), "rekordbox.composer"),
            vec!["\"A\""]
        );

        let same = import(&lib, &[with("A")], false);
        assert_eq!(same.facts.metadata, tally(0, 1));
        assert_eq!(lib.write_count(), 1);

        let other = import(&lib, &[with("B")], false);
        assert_eq!(other.facts.metadata, tally(1, 0));
        assert_eq!(
            lib.service_facts_of(&hash(), "rekordbox.composer"),
            vec!["\"A\"", "\"B\""]
        );
        // Back to B once more: the latest is B, so nothing is written.
        assert_eq!(
            import(&lib, &[with("B")], false).facts.metadata,
            tally(0, 1)
        );
        assert_eq!(lib.write_count(), 2);
    }

    /// The My Tags are one `rekordbox.my_tags` fact: sorted and each tag once, so the same
    /// tags in another order are the same fact; another set is a new one; none clears nothing.
    #[test]
    fn my_tags_are_one_sorted_service_fact_written_only_when_they_differ() {
        let lib = FakeLibrary::new();
        let with = |tags: Vec<MyTag>| RekordboxTrack {
            my_tags: tags,
            ..RekordboxTrack::default()
        };
        let first = import(
            &lib,
            &[with(vec![tag("Mood", "Dark"), tag("Genre", "Techno")])],
            false,
        );
        assert_eq!(first.facts.metadata, tally(1, 0));
        let sorted = r#"[{"category":"Genre","name":"Techno"},{"category":"Mood","name":"Dark"}]"#;
        assert_eq!(
            lib.service_facts_of(&hash(), "rekordbox.my_tags"),
            vec![sorted]
        );
        assert_eq!(
            crate::words::metadata_line(&first.changes[0]),
            Some(": My Tags: (none) \u{2192} \"Genre: Techno\", \"Mood: Dark\"".to_owned())
        );

        // The same tags in another order, one of them twice: unchanged.
        let reordered = with(vec![
            tag("Genre", "Techno"),
            tag("Mood", "Dark"),
            tag("Genre", "Techno"),
        ]);
        assert_eq!(
            import(&lib, &[reordered], false).facts.metadata,
            tally(0, 1)
        );
        assert_eq!(lib.write_count(), 1);

        // Another set: written.
        let other = import(&lib, &[with(vec![tag("Mood", "Deep")])], false);
        assert_eq!(other.facts.metadata, tally(1, 0));
        assert_eq!(
            lib.service_facts_of(&hash(), "rekordbox.my_tags")
                .last()
                .map(String::as_str),
            Some(r#"[{"category":"Mood","name":"Deep"}]"#)
        );

        // No tags: nothing is cleared and nothing is counted.
        assert_eq!(
            import(&lib, &[with(Vec::new())], false).facts.metadata,
            FactTally::default()
        );
        assert_eq!(lib.write_count(), 2);
    }

    /// From a stick's `exportExt.pdb` to the `rekordbox.my_tags` fact.
    #[test]
    fn the_my_tags_of_a_stick_are_imported() {
        use cdj_media::export::{MyTagName, NewTrack};

        let name = |category: &str, name: &str| MyTagName {
            category: category.into(),
            name: name.into(),
        };
        let stick = crate::stick::stick_of(vec![NewTrack {
            title: "Tagged".into(),
            artist: "Artist".into(),
            file_name: "Tagged.aiff".into(),
            sample_rate: 44_100,
            frames: 44_100 * 240,
            sample_depth: 16,
            file_size: 1_000,
            my_tags: vec![name("Mood", "Dark"), name("Genre", "Techno")],
            ..NewTrack::default()
        }]);
        let lib = FakeLibrary::new();
        import(&lib, &[stick.tracks[0].track.clone()], false);
        assert_eq!(
            lib.service_facts_of(&hash(), "rekordbox.my_tags"),
            vec![full_my_tags().to_string()]
        );
    }

    #[test]
    fn a_dry_run_says_what_it_would_write_and_writes_nothing() {
        let lib = FakeLibrary::new();
        let report = import(&lib, &[full()], true);
        assert_eq!(report.facts.metadata, tally(20, 0));
        assert_eq!(lib.write_count(), 0);
    }

    /// Copies of one library track decide each field together: the fields they agree on are
    /// written, a field they state differently is written by none of them and is a conflict,
    /// and a copy that leaves a field empty does not disagree.
    #[test]
    fn copies_that_disagree_on_a_field_write_nothing_of_it_and_report_a_conflict() {
        let lib = FakeLibrary::new();
        let other = RekordboxTrack {
            artist: "Second".into(),
            comment: None,
            ..full()
        };
        let report = import(&lib, &[full(), other], false);
        assert_eq!(
            report.facts.metadata,
            FactTally {
                applied: 19,
                kept_local: 1,
                ..FactTally::default()
            }
        );
        assert_eq!(lib.write_count(), 19);
        assert!(!lib
            .facts_of(&hash())
            .iter()
            .any(|f| matches!(f, MusicValue::Artist(_))));
        // The comment only the first copy states is written.
        assert!(lib
            .facts_of(&hash())
            .contains(&MusicValue::Comment("Nice".into())));
        let conflict = report
            .changes
            .iter()
            .find(|c| c.action() == ChangeAction::Conflict)
            .expect("the artist conflict");
        assert!(matches!(
            conflict,
            Change::Value {
                kind: FactKind::Metadata(MetadataField::Artist),
                old: None,
                new: None,
                why: Some(ChangeWhy::CopiesDisagree { copies: 2 }),
                ..
            }
        ));
        assert_eq!(
            crate::words::metadata_line(conflict).as_deref(),
            Some("Someone - Sunrise: Artist: 2 rekordbox tracks disagree; MDMA keeps (none)")
        );
    }

    /// Copies that state the same value are one write.
    #[test]
    fn copies_that_agree_are_written_once() {
        let lib = FakeLibrary::new();
        let report = import(&lib, &[full(), full()], false);
        assert_eq!(report.facts.metadata, tally(20, 0));
        assert_eq!(lib.write_count(), 20);
    }

    /// The current value is what the node projects now, never raw history: a Comment the user
    /// retracted is no current Comment, so the same comment from rekordbox is written again.
    #[test]
    fn a_retracted_comment_equal_to_the_incoming_one_is_written() {
        let lib = FakeLibrary::new();
        let user = user_fact_source("0");
        lib.seed(&hash(), MusicValue::Comment("Nice".into()), user.clone());
        assert!(lib
            .backend
            .retract_fact_as(&hash(), MusicValue::Comment("Nice".into()), &user)
            .expect("retracts"));
        // The history still lists it; the projection does not show it.
        let (_, listed) = lib.backend.get_facts(&hash()).expect("facts");
        assert!(listed.contains(&("Comment".to_owned(), "Nice".to_owned())));
        assert_eq!(lib.backend.get_track(&hash()).unwrap().comment, None);

        let report = import(
            &lib,
            &[RekordboxTrack {
                comment: Some("Nice".into()),
                ..RekordboxTrack::default()
            }],
            false,
        );
        assert_eq!(report.facts.metadata, tally(1, 0));
        assert_eq!(
            lib.backend.get_track(&hash()).unwrap().comment.as_deref(),
            Some("Nice")
        );
    }

    /// The same for a retracted service fact: the library's current ones are compared.
    #[test]
    fn a_retracted_service_fact_equal_to_the_incoming_one_is_written() {
        let lib = FakeLibrary::new();
        lib.seed_service(&hash(), "rekordbox.composer", json!("Comp"));
        lib.retract_service(&hash(), "rekordbox.composer", json!("Comp"));
        let report = import(
            &lib,
            &[RekordboxTrack {
                composer: Some("Comp".into()),
                ..RekordboxTrack::default()
            }],
            false,
        );
        assert_eq!(report.facts.metadata, tally(1, 0));
    }

    /// When the current `rekordbox.*` facts cannot be read, the service fields are left alone
    /// with a warning; the tags are still compared.
    #[test]
    fn service_facts_that_cannot_be_read_are_left_alone_with_a_warning() {
        let lib = FakeLibrary::new();
        lib.refuse_service_facts();
        let report = import(&lib, &[full()], false);
        assert_eq!(report.facts.metadata, tally(11, 0));
        assert!(lib
            .service_facts_of(&hash(), "rekordbox.composer")
            .is_empty());
        assert!(report.warnings.iter().any(|w| matches!(
            w.kind,
            rekordbox_import_report::WarningKind::FactReadFailed {
                section: rekordbox_import_report::Section::Metadata,
                ..
            }
        )));
    }

    #[test]
    fn nothing_but_the_family_tags_and_rekordbox_service_facts_is_written() {
        let lib = FakeLibrary::new();
        let track = RekordboxTrack {
            date_added: Some("2020-01-01".into()),
            bitrate: Some(320),
            sample_rate: Some(44_100),
            size: 123,
            total_time: 300,
            kind: "AIFF File".into(),
            play_count: Some(9),
            ..full()
        };
        import(&lib, &[track], false);
        for request in lib.writes() {
            let LibraryRequest::WriteFact { fact, .. } = request else {
                panic!("not a write: {request:?}")
            };
            let tag = match &fact {
                OpenMusicValue::Known(value) => value.display_name().to_owned(),
                OpenMusicValue::Unknown(unknown) => unknown.t.clone(),
            };
            let allowed = [
                "Title",
                "Artist",
                "Album",
                "AlbumArtist",
                "TrackNumber",
                "DiscNumber",
                "Year",
                "MainGenre",
                "Label",
                "Comment",
                "ISRC",
            ];
            assert!(
                allowed.contains(&tag.as_str()) || service_keys().contains(&tag),
                "{tag}"
            );
        }
    }

    #[test]
    fn a_change_of_another_field_with_the_same_text_is_its_own_write() {
        // A dry run keys its plan by field: a title equal to the album is two writes.
        let lib = FakeLibrary::new();
        let same = RekordboxTrack {
            name: "X".into(),
            album: "X".into(),
            ..RekordboxTrack::default()
        };
        assert_eq!(
            import(&lib, &[same], true).facts.metadata,
            tally(2, 0),
            "title and album"
        );
    }

    #[test]
    fn a_metadata_change_is_listed_old_to_new() {
        let lib = FakeLibrary::new();
        let report = import(&lib, &[full()], false);
        let lines: Vec<String> = report
            .changes
            .iter()
            .filter_map(crate::words::metadata_line)
            .collect();
        assert_eq!(lines.len(), 20);
        assert!(lines.contains(&"Someone - Sunrise: Title: (none) \u{2192} \"Sunrise\"".to_owned()));
        assert!(matches!(report.changes[0], Change::Value { .. }));
    }

    fn fields(plan: &Plan) -> Vec<MetadataField> {
        plan.changes.iter().map(|f| f.field).collect()
    }

    /// The one table: the nine fields with no family are `rekordbox.<wire name>`, the rest
    /// (and a newer node's unknown field) have none.
    #[test]
    fn every_field_without_a_family_has_a_valid_rekordbox_service_key() {
        use MetadataField as F;
        let with_key: Vec<MetadataField> = MetadataField::ALL
            .into_iter()
            .filter(|f| service_key(*f).is_some())
            .collect();
        assert_eq!(
            with_key,
            [
                F::Composer,
                F::Remixer,
                F::OriginalArtist,
                F::Lyricist,
                F::MixName,
                F::Colour,
                F::Message,
                F::ReleaseDate,
                F::MyTags
            ]
        );
        for field in with_key {
            assert_eq!(
                service_key(field).unwrap().as_str(),
                format!("rekordbox.{}", field.wire())
            );
        }
        assert_eq!(service_key(F::Unknown), None);
    }

    #[test]
    fn a_track_that_states_nothing_plans_nothing() {
        let plan = plan(
            &[&RekordboxTrack::default()],
            &TrackInfo::new(hash()),
            Some(&Vec::new()),
        );
        assert_eq!((fields(&plan), plan.unchanged), (vec![], 0));
    }

    /// B2: what the export writes is what the import reads back, byte for byte, through a real
    /// stick (`map_track`, cdj-media's export in memory, `pioneer_import`'s reader). cdj-media
    /// sanitises only file and directory names; tags are stored as given.
    #[test]
    fn the_tags_the_export_writes_read_back_from_the_stick_as_given() {
        use pioneer_export::{map_track, AiffAudio, Day, KeyNotation};

        let nasty = "AC/DC: \"Live\" at Björk's \u{6771}\u{4eac} \\ * ? < > | \u{2713}";
        let mut info = TrackInfo::new(hash());
        info.title = Some(format!("{nasty} {}", "x".repeat(300)));
        info.artist = Some(format!("{nasty} artist"));
        info.album = Some(format!("{nasty} album"));
        info.album_artist = Some(format!("{nasty} album artist"));
        info.genre = Some("Drum & Bass / Jungle".into());
        info.label = Some("Label: \"Ünïcødé\"".into());
        info.comment = Some("a/b:c \"d\" \u{1f3b6}".into());
        info.isrc = Some("GB-AAA-19-00001".into());
        info.year = Some(2019);
        info.track_number = Some(3);
        info.disc_number = Some(2);
        let source = StickTrack::tagged(info);
        let mapped = map_track(
            &source,
            &AiffAudio {
                channels: 2,
                frames: 44_100 * 240,
                sample_rate: 44_100,
                depth: 16,
                file_size: 1_000,
            },
            Day {
                year: 2026,
                month: 12,
                day: 14,
            },
            KeyNotation::default(),
        )
        .expect("a track for the stick");
        let stick = crate::stick::stick_of(vec![mapped.track]);
        let [read] = stick.tracks.as_slice() else {
            panic!("one track: {:?}", stick.tracks.len())
        };
        assert_eq!(incoming_tags(&read.track), stick_tags(&source));
    }
}
