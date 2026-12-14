use music_primitives::{ContentHash, MatchTier};

/// Metadata from an external source (Rekordbox, Serato, etc.)
#[derive(Debug, Clone, PartialEq)]
pub struct CandidateTrack {
    pub isrc: Option<String>,
    pub artist: Option<String>,
    pub title: Option<String>,
    pub duration_secs: Option<u32>,
}

/// How confident we are in a definitive match
#[derive(Debug, Clone, PartialEq)]
pub enum MatchConfidence {
    Isrc,
    ArtistTitleDuration,
    ArtistTitleOnly,
    /// No artist on one side: the title matched and both durations agree (ADR-047).
    TitleDuration,
    /// "artist title" is the same word sequence on both sides, split at a different place
    /// or a file name for a title, and both durations agree (ADR-047 amendment).
    WordsDuration,
    /// The library already has this very file (found by hashing it, not by its metadata):
    /// definitive, and the metadata ladder is not asked (ADR-057 decision 4).
    SameFile(MatchTier),
}

/// The word for how the library recognised a file, as `same file (<word>)` says it.
fn tier_word(tier: MatchTier) -> &'static str {
    match tier {
        MatchTier::Content => "content",
        MatchTier::EncodedFrom => "converted",
        MatchTier::Audio => "audio",
        MatchTier::Pcm => "pcm",
        MatchTier::Exported => "MDMA export",
    }
}

impl std::fmt::Display for MatchConfidence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::SameFile(tier) => return write!(f, "same file ({})", tier_word(*tier)),
            Self::Isrc => "matched by ISRC",
            Self::ArtistTitleDuration => "matched by artist+title and duration",
            Self::ArtistTitleOnly => "matched by artist+title",
            Self::TitleDuration => "matched by title and duration",
            Self::WordsDuration => "matched by artist+title words and duration",
        };
        f.write_str(text)
    }
}

/// Why nothing matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoMatchReason {
    /// Nothing to look up: no artist or no title (and no ISRC hit).
    NoArtistOrTitle,
    /// The library has no track with this artist and title.
    NoTrackWithArtistTitle,
    /// The source gave no artist, so the title alone was looked up, and no track has it
    /// with a duration that agrees.
    NoTrackWithTitle,
    /// Title only, and a duration is unknown on one side, so nothing confirms the title.
    NoDurationToConfirmTitle,
}

impl std::fmt::Display for NoMatchReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoTrackWithTitle => {
                write!(
                    f,
                    "no artist given, and no track with this title and duration"
                )
            }
            Self::NoDurationToConfirmTitle => {
                write!(
                    f,
                    "no artist given, and no duration to confirm a title match"
                )
            }
            Self::NoArtistOrTitle => write!(f, "no artist or title to match on"),
            Self::NoTrackWithArtistTitle => write!(f, "no track with this artist+title"),
        }
    }
}

/// Why several tracks matched and none could be chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmbiguityReason {
    /// Several tracks share the ISRC.
    Isrc,
    /// Several tracks with this artist+title are within [`DURATION_TOLERANCE_SECS`].
    WithinTolerance,
    /// Several tracks with this artist+title and the source gave no duration.
    NoDurationToCompare,
    /// Several tracks with this artist+title, none within tolerance; the closest
    /// is off by `closest_offset_secs`.
    DurationOff { closest_offset_secs: u32 },
    /// Several tracks have the same artist+title words, within [`DURATION_TOLERANCE_SECS`].
    WordsWithinTolerance,
}

impl AmbiguityReason {
    /// A sentence for `count` candidates.
    pub fn describe(&self, count: usize) -> String {
        match self {
            Self::Isrc => format!("{count} candidates with this ISRC"),
            Self::WithinTolerance => {
                format!("{count} candidates within {DURATION_TOLERANCE_SECS} s duration tolerance")
            }
            Self::NoDurationToCompare => {
                format!("{count} candidates with this title, no duration to tell them apart")
            }
            Self::WordsWithinTolerance => format!(
                "{count} candidates match artist+title words and duration \
                 (within {DURATION_TOLERANCE_SECS} s)"
            ),
            Self::DurationOff {
                closest_offset_secs,
            } => format!(
                "{count} candidates with this title, none within \
                 {DURATION_TOLERANCE_SECS} s duration (closest off by {closest_offset_secs} s)"
            ),
        }
    }
}

/// The match outcome
#[derive(Debug, Clone, PartialEq)]
pub enum MatchResult {
    Definitive(ContentHash, MatchConfidence),
    /// Exactly one track has this artist+title and both durations are known, but
    /// the library's is outside [`DURATION_TOLERANCE_SECS`]: probably another
    /// version (a radio edit, say).
    Weak {
        hash: ContentHash,
        library_secs: u32,
    },
    Ambiguous(Vec<ContentHash>, AmbiguityReason),
    NoMatch(NoMatchReason),
}

/// Caller-provided lookup — keeps this component free of IPC/network deps
pub trait TrackLookup {
    fn find_by_isrc(&self, isrc: &str) -> Vec<ContentHash>;
    /// Returns (content_hash, duration_secs) pairs for duration filtering.
    ///
    /// Both `artist` and `title` are pre-normalized via [`normalize`] before
    /// this method is called. Implementors should store and compare normalized
    /// values to guarantee consistent matching behaviour.
    ///
    /// An empty `artist` is a wildcard ("any artist"): the title alone is looked up,
    /// and `match_track` applies the title-only rules (ADR-047) to the result.
    fn find_by_artist_title(&self, artist: &str, title: &str) -> Vec<(ContentHash, Option<u32>)>;
    /// The library tracks that have no artist and exactly this (normalised) title, as
    /// (content_hash, duration_secs). Used when an artist was given and found nothing.
    /// Data only: the matching policy is in `match_track`.
    fn find_artistless_by_title(&self, title: &str) -> Vec<(ContentHash, Option<u32>)>;
    /// The library tracks whose [`words`] of artist and title are exactly `words`, as
    /// (content_hash, duration_secs). The last rung (ADR-047 amendment). Data only: the
    /// matching policy is in `match_track`.
    fn find_by_words(&self, words: &[String]) -> Vec<(ContentHash, Option<u32>)>;
}

pub const DURATION_TOLERANCE_SECS: u32 = 2;

/// The words rung is skipped unless its longest word has at least this many characters.
const MIN_LONGEST_WORD_CHARS: usize = 3;

/// Normalize a string for lookup comparison: lowercase, trim leading/trailing
/// whitespace, and collapse internal whitespace runs to a single space.
///
/// Implementors of [`TrackLookup::find_by_artist_title`] should use this
/// function when storing and comparing artist/title keys so that the same
/// normalization is applied on both sides.
pub fn normalize(s: &str) -> String {
    let lowered = s.to_lowercase();
    let trimmed = lowered.trim();
    // Collapse internal whitespace runs to single space
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "artist title" as one word sequence: [`normalize`]d, then split at everything that is
/// not a letter or digit (`-`, `_`, `–`, `'`, punctuation, whitespace). Where the split
/// between artist and title falls, and how a file name spells its separators, is lost on
/// purpose. Implementors of [`TrackLookup::find_by_words`] compare with this function.
pub fn words(artist: &str, title: &str) -> Vec<String> {
    normalize(&format!("{artist} {title}"))
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn duration_matches(a: u32, b: u32, tolerance: u32) -> bool {
    a.abs_diff(b) <= tolerance
}

/// The tracks whose known duration is within [`DURATION_TOLERANCE_SECS`] of `wanted`.
fn within_tolerance(wanted: u32, found: &[(ContentHash, Option<u32>)]) -> Vec<ContentHash> {
    found
        .iter()
        .filter(|(_, d)| d.is_some_and(|d| duration_matches(wanted, d, DURATION_TOLERANCE_SECS)))
        .map(|(h, _)| h.clone())
        .collect()
}

/// The words rung (ADR-047 amendment): the same "artist title" word sequence, however it
/// is split, confirmed by both durations known and within tolerance. One track is
/// definitive, several are ambiguous, never `Weak`. `None`: nothing to say.
fn match_words(candidate: &CandidateTrack, lookup: &impl TrackLookup) -> Option<MatchResult> {
    let wanted = candidate.duration_secs?;
    let words = words(
        candidate.artist.as_deref().unwrap_or(""),
        candidate.title.as_deref().unwrap_or(""),
    );
    // Short words ("a", "dj", "1") say too little: the whole sequence would match anything.
    // An empty sequence has a longest word of 0 and is skipped too.
    let longest = words.iter().map(|w| w.chars().count()).max().unwrap_or(0);
    if longest < MIN_LONGEST_WORD_CHARS {
        return None;
    }
    let within = within_tolerance(wanted, &lookup.find_by_words(&words));
    match within.len() {
        0 => None,
        1 => Some(MatchResult::Definitive(
            within.into_iter().next().unwrap(),
            MatchConfidence::WordsDuration,
        )),
        _ => Some(MatchResult::Ambiguous(
            within,
            AmbiguityReason::WordsWithinTolerance,
        )),
    }
}

/// The title-only rules (ADR-047): a title alone is weak evidence, so the duration must
/// confirm it. Both durations must be known and within [`DURATION_TOLERANCE_SECS`]; one
/// such track is a definitive match, several are ambiguous. Never `Weak`, and never a
/// library track of unknown duration. `Err` says why nothing matched.
fn match_title_only(
    source_secs: Option<u32>,
    found: Vec<(ContentHash, Option<u32>)>,
) -> Result<MatchResult, NoMatchReason> {
    if found.is_empty() {
        return Err(NoMatchReason::NoTrackWithTitle);
    }
    let Some(wanted) = source_secs else {
        return Err(NoMatchReason::NoDurationToConfirmTitle);
    };
    let within = within_tolerance(wanted, &found);
    match within.len() {
        0 => {}
        1 => {
            return Ok(MatchResult::Definitive(
                within.into_iter().next().unwrap(),
                MatchConfidence::TitleDuration,
            ))
        }
        _ => {
            return Ok(MatchResult::Ambiguous(
                within,
                AmbiguityReason::WithinTolerance,
            ))
        }
    }
    // Nothing within tolerance, however many candidates: a duration that disagrees is
    // evidence against the match, and some callers write every Ambiguous candidate.
    if found.iter().any(|(_, d)| d.is_some()) {
        Err(NoMatchReason::NoTrackWithTitle)
    } else {
        Err(NoMatchReason::NoDurationToConfirmTitle)
    }
}

pub fn match_track(candidate: &CandidateTrack, lookup: &impl TrackLookup) -> MatchResult {
    // Phase 1: ISRC lookup
    if let Some(ref isrc) = candidate.isrc {
        let results = lookup.find_by_isrc(isrc);
        match results.len() {
            0 => { /* fall through */ }
            1 => {
                return MatchResult::Definitive(
                    results.into_iter().next().unwrap(),
                    MatchConfidence::Isrc,
                );
            }
            _ => {
                return MatchResult::Ambiguous(results, AmbiguityReason::Isrc);
            }
        }
    }

    // Phase 2: Artist + title lookup (ADR-047). Only when it finds nothing is the same
    // "artist title" tried as one word sequence, whatever the split.
    match match_artist_title(candidate, lookup) {
        MatchResult::NoMatch(reason) if reason != NoMatchReason::NoArtistOrTitle => {
            match_words(candidate, lookup).unwrap_or(MatchResult::NoMatch(reason))
        }
        result => result,
    }
}

/// The artist+title rungs and the title-only rungs (ADR-047).
fn match_artist_title(candidate: &CandidateTrack, lookup: &impl TrackLookup) -> MatchResult {
    let artist = candidate
        .artist
        .as_deref()
        .map(normalize)
        .unwrap_or_default();
    let title = candidate
        .title
        .as_deref()
        .map(normalize)
        .unwrap_or_default();
    if !title.is_empty() {
        // No artist: the title alone, under the title-only rules.
        if artist.is_empty() {
            let found = lookup.find_by_artist_title("", &title);
            return match_title_only(candidate.duration_secs, found)
                .unwrap_or_else(MatchResult::NoMatch);
        }
        let raw_results = lookup.find_by_artist_title(&artist, &title);
        // The artist finds nothing: a library track with no artist may still be this one.
        if raw_results.is_empty() {
            let found = lookup.find_artistless_by_title(&title);
            return match_title_only(candidate.duration_secs, found)
                .unwrap_or(MatchResult::NoMatch(NoMatchReason::NoTrackWithArtistTitle));
        }

        if let Some(candidate_duration) = candidate.duration_secs {
            // Not `within_tolerance`: here a library track of unknown duration passes, as the
            // artist+title already agrees. The words rung needs both durations known.
            // Filter by duration — include entries where track duration is unknown
            let duration_filtered: Vec<ContentHash> = raw_results
                .iter()
                .filter(|(_, track_dur)| match track_dur {
                    Some(d) => duration_matches(candidate_duration, *d, DURATION_TOLERANCE_SECS),
                    None => true, // can't filter what we don't have
                })
                .map(|(hash, _)| hash.clone())
                .collect();

            match duration_filtered.len() {
                0 => {
                    // Duration filter produced nothing — fall through
                }
                1 => {
                    return MatchResult::Definitive(
                        duration_filtered.into_iter().next().unwrap(),
                        MatchConfidence::ArtistTitleDuration,
                    );
                }
                _ => {
                    return MatchResult::Ambiguous(
                        duration_filtered,
                        AmbiguityReason::WithinTolerance,
                    );
                }
            }
        }

        // Artist+title only (no duration supplied, or the duration filter removed
        // every candidate, so every library duration is known and off).
        let closest_offset = candidate.duration_secs.and_then(|wanted| {
            raw_results
                .iter()
                .filter_map(|(_, d)| d.map(|d| d.abs_diff(wanted)))
                .min()
        });
        // `raw_results` is not empty here: the empty case returned above.
        if raw_results.len() == 1 {
            let (hash, library_secs) = raw_results.into_iter().next().unwrap();
            return match (candidate.duration_secs, library_secs) {
                (Some(_), Some(library_secs)) => MatchResult::Weak { hash, library_secs },
                _ => MatchResult::Definitive(hash, MatchConfidence::ArtistTitleOnly),
            };
        }
        let reason = match closest_offset {
            Some(closest_offset_secs) => AmbiguityReason::DurationOff {
                closest_offset_secs,
            },
            None => AmbiguityReason::NoDurationToCompare,
        };
        return MatchResult::Ambiguous(raw_results.into_iter().map(|(h, _)| h).collect(), reason);
    }

    // Phase 3: Nothing to search for
    MatchResult::NoMatch(NoMatchReason::NoArtistOrTitle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    // ---------------------------------------------------------------------------
    // MockLookup
    // ---------------------------------------------------------------------------

    struct MockLookup {
        isrc_entries: Vec<(String, ContentHash)>,
        artist_title_entries: Vec<(String, String, ContentHash, Option<u32>)>,
        /// Library tracks that have no artist: (title, hash, duration).
        artistless_entries: Vec<(String, ContentHash, Option<u32>)>,
    }

    impl MockLookup {
        fn new() -> Self {
            Self {
                isrc_entries: Vec::new(),
                artist_title_entries: Vec::new(),
                artistless_entries: Vec::new(),
            }
        }

        fn with_artistless(mut self, title: &str, hash: &str, duration: Option<u32>) -> Self {
            self.artistless_entries
                .push((title.to_string(), ContentHash::new(hash), duration));
            self
        }

        fn with_isrc(mut self, isrc: &str, hash: &str) -> Self {
            self.isrc_entries
                .push((isrc.to_string(), ContentHash::new(hash)));
            self
        }

        fn with_artist_title(mut self, artist: &str, title: &str, hash: &str) -> Self {
            self.artist_title_entries.push((
                artist.to_string(),
                title.to_string(),
                ContentHash::new(hash),
                None,
            ));
            self
        }

        fn with_artist_title_duration(
            mut self,
            artist: &str,
            title: &str,
            hash: &str,
            duration: u32,
        ) -> Self {
            self.artist_title_entries.push((
                artist.to_string(),
                title.to_string(),
                ContentHash::new(hash),
                Some(duration),
            ));
            self
        }
    }

    impl TrackLookup for MockLookup {
        fn find_by_isrc(&self, isrc: &str) -> Vec<ContentHash> {
            self.isrc_entries
                .iter()
                .filter(|(i, _)| i == isrc)
                .map(|(_, h)| h.clone())
                .collect()
        }

        fn find_by_artist_title(
            &self,
            artist: &str,
            title: &str,
        ) -> Vec<(ContentHash, Option<u32>)> {
            self.artist_title_entries
                .iter()
                .filter(|(a, t, _, _)| (artist.is_empty() || a == artist) && t == title)
                .map(|(_, _, h, d)| (h.clone(), *d))
                .collect()
        }

        fn find_artistless_by_title(&self, title: &str) -> Vec<(ContentHash, Option<u32>)> {
            self.artistless_entries
                .iter()
                .filter(|(t, _, _)| t == title)
                .map(|(_, h, d)| (h.clone(), *d))
                .collect()
        }

        fn find_by_words(&self, wanted: &[String]) -> Vec<(ContentHash, Option<u32>)> {
            let with_artist = self
                .artist_title_entries
                .iter()
                .filter(|(a, t, _, _)| words(a, t) == wanted)
                .map(|(_, _, h, d)| (h.clone(), *d));
            let artistless = self
                .artistless_entries
                .iter()
                .filter(|(t, _, _)| words("", t) == wanted)
                .map(|(_, h, d)| (h.clone(), *d));
            with_artist.chain(artistless).collect()
        }
    }

    fn cand(artist: Option<&str>, title: Option<&str>, secs: Option<u32>) -> CandidateTrack {
        CandidateTrack {
            isrc: None,
            artist: artist.map(str::to_string),
            title: title.map(str::to_string),
            duration_secs: secs,
        }
    }

    fn at(secs: Option<u32>) -> CandidateTrack {
        cand(Some("artist"), Some("title"), secs)
    }

    fn h(s: &str) -> ContentHash {
        ContentHash::new(s)
    }

    // ---------------------------------------------------------------------------
    // Normalization tests
    // ---------------------------------------------------------------------------

    #[test]
    fn normalize_lowercases() {
        assert_eq!(normalize("Hello World"), "hello world");
    }

    #[test]
    fn normalize_trims_whitespace() {
        assert_eq!(normalize("  hello  "), "hello");
    }

    #[test]
    fn normalize_collapses_internal_whitespace() {
        assert_eq!(normalize("hello   world"), "hello world");
    }

    #[test]
    fn normalize_handles_tabs_and_newlines() {
        assert_eq!(normalize("hello\t\nworld"), "hello world");
    }

    // ---------------------------------------------------------------------------
    // ISRC tests
    // ---------------------------------------------------------------------------

    #[test]
    fn isrc_exact_match_returns_definitive() {
        let lookup = MockLookup::new().with_isrc("USRC12345678", "hash1");
        let mut c = cand(None, None, None);
        c.isrc = Some("USRC12345678".to_string());
        assert_eq!(
            match_track(&c, &lookup),
            MatchResult::Definitive(h("hash1"), MatchConfidence::Isrc)
        );
    }

    #[test]
    fn isrc_no_match_falls_through_to_no_match() {
        let lookup = MockLookup::new().with_isrc("USRC99999999", "hash1");
        let mut c = cand(None, None, None);
        c.isrc = Some("USRC12345678".to_string());
        assert_eq!(
            match_track(&c, &lookup),
            MatchResult::NoMatch(NoMatchReason::NoArtistOrTitle)
        );
    }

    #[test]
    fn isrc_ambiguous_returns_ambiguous() {
        let lookup = MockLookup::new()
            .with_isrc("X", "hash1")
            .with_isrc("X", "hash2");
        let mut c = cand(None, None, None);
        c.isrc = Some("X".to_string());
        assert_eq!(
            match_track(&c, &lookup),
            MatchResult::Ambiguous(vec![h("hash1"), h("hash2")], AmbiguityReason::Isrc)
        );
    }

    #[test]
    fn candidate_without_isrc_skips_isrc_phase() {
        let lookup = MockLookup::new()
            .with_isrc("USRC12345678", "isrc_hash")
            .with_artist_title("artist", "title", "meta_hash");
        assert_eq!(
            match_track(&at(None), &lookup),
            MatchResult::Definitive(h("meta_hash"), MatchConfidence::ArtistTitleOnly)
        );
    }

    // ---------------------------------------------------------------------------
    // Artist + title + duration tests
    // ---------------------------------------------------------------------------

    #[test]
    fn artist_title_duration_exact_match() {
        let lookup = MockLookup::new().with_artist_title_duration("artist", "title", "hash1", 300);
        assert_eq!(
            match_track(&at(Some(300)), &lookup),
            MatchResult::Definitive(h("hash1"), MatchConfidence::ArtistTitleDuration)
        );
    }

    #[test]
    fn artist_title_duration_within_tolerance() {
        let lookup = MockLookup::new().with_artist_title_duration("artist", "title", "hash1", 300);
        assert_eq!(
            match_track(&at(Some(302)), &lookup),
            MatchResult::Definitive(h("hash1"), MatchConfidence::ArtistTitleDuration)
        );
    }

    #[test]
    fn single_candidate_outside_tolerance_is_weak() {
        let lookup = MockLookup::new().with_artist_title_duration("artist", "title", "hash1", 300);
        assert_eq!(
            match_track(&at(Some(305)), &lookup),
            MatchResult::Weak {
                hash: h("hash1"),
                library_secs: 300
            }
        );
    }

    #[test]
    fn artist_title_duration_multiple_within_tolerance_ambiguous() {
        let lookup = MockLookup::new()
            .with_artist_title_duration("artist", "title", "hash1", 300)
            .with_artist_title_duration("artist", "title", "hash2", 301);
        assert_eq!(
            match_track(&at(Some(300)), &lookup),
            MatchResult::Ambiguous(
                vec![h("hash1"), h("hash2")],
                AmbiguityReason::WithinTolerance
            )
        );
    }

    #[test]
    fn library_track_with_no_duration_passes_the_duration_filter() {
        let lookup = MockLookup::new().with_artist_title("artist", "title", "hash_no_dur");
        assert_eq!(
            match_track(&at(Some(300)), &lookup),
            MatchResult::Definitive(h("hash_no_dur"), MatchConfidence::ArtistTitleDuration)
        );
    }

    #[test]
    fn duration_filter_keeps_unknown_and_drops_far_away() {
        let lookup = MockLookup::new()
            .with_artist_title_duration("artist", "title", "far_away", 400)
            .with_artist_title("artist", "title", "no_duration_hash");
        assert_eq!(
            match_track(&at(Some(300)), &lookup),
            MatchResult::Definitive(h("no_duration_hash"), MatchConfidence::ArtistTitleDuration)
        );
    }

    // ---------------------------------------------------------------------------
    // Artist + title only tests
    // ---------------------------------------------------------------------------

    #[test]
    fn artist_title_only_single_match_definitive() {
        let lookup = MockLookup::new().with_artist_title("artist", "title", "hash1");
        assert_eq!(
            match_track(&at(None), &lookup),
            MatchResult::Definitive(h("hash1"), MatchConfidence::ArtistTitleOnly)
        );
    }

    #[test]
    fn artist_title_only_with_a_library_duration_is_still_definitive() {
        // The source gave no duration, so there is nothing to disagree with.
        let lookup = MockLookup::new().with_artist_title_duration("artist", "title", "hash1", 300);
        assert_eq!(
            match_track(&at(None), &lookup),
            MatchResult::Definitive(h("hash1"), MatchConfidence::ArtistTitleOnly)
        );
    }

    #[test]
    fn no_duration_to_compare_is_ambiguous_with_every_candidate() {
        let lookup = MockLookup::new()
            .with_artist_title("artist", "title", "hash1")
            .with_artist_title("artist", "title", "hash2")
            .with_artist_title("artist", "title", "hash3");
        assert_eq!(
            match_track(&at(None), &lookup),
            MatchResult::Ambiguous(
                vec![h("hash1"), h("hash2"), h("hash3")],
                AmbiguityReason::NoDurationToCompare
            )
        );
    }

    #[test]
    fn all_candidates_off_in_duration_report_the_closest() {
        let lookup = MockLookup::new()
            .with_artist_title_duration("artist", "title", "h1", 310)
            .with_artist_title_duration("artist", "title", "h2", 296);
        assert_eq!(
            match_track(&at(Some(300)), &lookup),
            MatchResult::Ambiguous(
                vec![h("h1"), h("h2")],
                AmbiguityReason::DurationOff {
                    closest_offset_secs: 4
                }
            )
        );
    }

    // ---------------------------------------------------------------------------
    // NoMatch tests
    // ---------------------------------------------------------------------------

    #[test]
    fn no_artist_or_title_is_no_match() {
        let lookup = MockLookup::new();
        for c in [
            cand(Some("a"), None, None),
            cand(Some("a"), Some(""), None),
            cand(None, None, None),
        ] {
            assert_eq!(
                match_track(&c, &lookup),
                MatchResult::NoMatch(NoMatchReason::NoArtistOrTitle)
            );
        }
    }

    // ---------------------------------------------------------------------------
    // Empty artist: match on title (+ duration) alone when unambiguous
    // ---------------------------------------------------------------------------

    #[test]
    fn empty_artist_matches_on_title_and_duration_when_unambiguous() {
        // The lookup is asked with an empty artist: "any artist". The library row has
        // a real artist, so this proves the wildcard.
        let lookup = MockLookup::new().with_artist_title_duration("someone", "title", "hash1", 300);
        for artist in [None, Some(""), Some("   ")] {
            assert_eq!(
                match_track(&cand(artist, Some("Title"), Some(301)), &lookup),
                MatchResult::Definitive(h("hash1"), MatchConfidence::TitleDuration),
                "artist {artist:?}"
            );
        }
    }

    #[test]
    fn empty_artist_with_several_candidates_is_ambiguous() {
        let lookup = MockLookup::new()
            .with_artist_title_duration("a", "title", "hash1", 300)
            .with_artist_title_duration("b", "title", "hash2", 301);
        assert_eq!(
            match_track(&cand(None, Some("title"), Some(300)), &lookup),
            MatchResult::Ambiguous(
                vec![h("hash1"), h("hash2")],
                AmbiguityReason::WithinTolerance
            )
        );
    }

    #[test]
    fn title_only_never_yields_weak_a_single_known_duration_off_is_no_match() {
        // XML "Intro" at 90 s against the only library "Intro" at 240 s.
        let lookup = MockLookup::new().with_artist_title_duration("someone", "intro", "h1", 240);
        assert_eq!(
            match_track(&cand(None, Some("Intro"), Some(90)), &lookup),
            MatchResult::NoMatch(NoMatchReason::NoTrackWithTitle)
        );
    }

    #[test]
    fn title_only_with_several_known_durations_all_off_is_no_match() {
        // Some callers write every Ambiguous candidate (ADR-032): a duration that
        // disagrees is evidence against a title-only match, not a list of candidates.
        let lookup = MockLookup::new()
            .with_artist_title_duration("a", "intro", "h1", 240)
            .with_artist_title_duration("b", "intro", "h2", 100);
        assert_eq!(
            match_track(&cand(None, Some("Intro"), Some(90)), &lookup),
            MatchResult::NoMatch(NoMatchReason::NoTrackWithTitle)
        );
    }

    #[test]
    fn title_only_needs_both_durations_known() {
        let unknown_library = MockLookup::new().with_artist_title("someone", "intro", "h1");
        assert_eq!(
            match_track(&cand(None, Some("Intro"), Some(90)), &unknown_library),
            MatchResult::NoMatch(NoMatchReason::NoDurationToConfirmTitle)
        );
        let known_library = MockLookup::new().with_artist_title_duration("a", "intro", "h1", 90);
        assert_eq!(
            match_track(&cand(None, Some("Intro"), None), &known_library),
            MatchResult::NoMatch(NoMatchReason::NoDurationToConfirmTitle)
        );
    }

    #[test]
    fn empty_artist_and_nothing_found_says_why() {
        let lookup = MockLookup::new();
        let result = match_track(&cand(None, Some("title"), Some(300)), &lookup);
        assert_eq!(
            result,
            MatchResult::NoMatch(NoMatchReason::NoTrackWithTitle)
        );
        assert_eq!(
            NoMatchReason::NoTrackWithTitle.to_string(),
            "no artist given, and no track with this title and duration"
        );
        assert_eq!(
            NoMatchReason::NoDurationToConfirmTitle.to_string(),
            "no artist given, and no duration to confirm a title match"
        );
    }

    // ---------------------------------------------------------------------------
    // Artist given, none found: only library tracks with no artist, title + duration
    // ---------------------------------------------------------------------------

    #[test]
    fn an_artist_that_finds_nothing_matches_an_artistless_track_by_title_and_duration() {
        let lookup = MockLookup::new().with_artistless("title", "h1", Some(300));
        assert_eq!(
            match_track(&cand(Some("Someone"), Some("Title"), Some(301)), &lookup),
            MatchResult::Definitive(h("h1"), MatchConfidence::TitleDuration)
        );
    }

    #[test]
    fn the_artistless_fallback_is_as_strict_as_title_only() {
        let off = MockLookup::new().with_artistless("title", "h1", Some(100));
        let unknown = MockLookup::new().with_artistless("title", "h1", None);
        let two_off = MockLookup::new()
            .with_artistless("title", "h1", Some(100))
            .with_artistless("title", "h2", Some(500));
        for lookup in [off, unknown, two_off] {
            assert_eq!(
                match_track(&cand(Some("Someone"), Some("Title"), Some(300)), &lookup),
                MatchResult::NoMatch(NoMatchReason::NoTrackWithArtistTitle)
            );
        }
        let two = MockLookup::new()
            .with_artistless("title", "h1", Some(300))
            .with_artistless("title", "h2", Some(300));
        assert_eq!(
            match_track(&cand(Some("Someone"), Some("Title"), Some(300)), &two),
            MatchResult::Ambiguous(vec![h("h1"), h("h2")], AmbiguityReason::WithinTolerance)
        );
    }

    #[test]
    fn an_artist_that_finds_a_track_is_not_second_guessed() {
        let lookup = MockLookup::new()
            .with_artist_title_duration("someone", "title", "by_artist", 300)
            .with_artistless("title", "artistless", Some(300));
        assert_eq!(
            match_track(&cand(Some("Someone"), Some("Title"), Some(300)), &lookup),
            MatchResult::Definitive(h("by_artist"), MatchConfidence::ArtistTitleDuration)
        );
    }

    #[test]
    fn empty_title_is_still_no_match() {
        let lookup = MockLookup::new().with_artist_title("", "", "hash1");
        assert_eq!(
            match_track(&cand(None, Some(" "), None), &lookup),
            MatchResult::NoMatch(NoMatchReason::NoArtistOrTitle)
        );
    }

    #[test]
    fn no_track_with_artist_title_is_no_match() {
        let lookup = MockLookup::new().with_artist_title("other", "t", "h1");
        assert_eq!(
            match_track(&cand(Some("a"), Some("t"), Some(100)), &lookup),
            MatchResult::NoMatch(NoMatchReason::NoTrackWithArtistTitle)
        );
    }

    #[test]
    fn isrc_miss_with_empty_lookup_is_no_match() {
        let lookup = MockLookup::new();
        let mut c = at(None);
        c.isrc = Some("USRC12345678".to_string());
        assert_eq!(
            match_track(&c, &lookup),
            MatchResult::NoMatch(NoMatchReason::NoTrackWithArtistTitle)
        );
    }

    #[test]
    fn isrc_miss_falls_through_to_metadata_match() {
        let lookup = MockLookup::new()
            .with_isrc("USRC99999999", "wrong_hash")
            .with_artist_title("artist", "title", "correct_hash");
        let mut c = at(None);
        c.isrc = Some("USRC12345678".to_string());
        assert_eq!(
            match_track(&c, &lookup),
            MatchResult::Definitive(h("correct_hash"), MatchConfidence::ArtistTitleOnly)
        );
    }

    // ---------------------------------------------------------------------------
    // Last rung: the same "artist title" words, split elsewhere (ADR-047 amendment)
    // ---------------------------------------------------------------------------

    const SOULECTRO: (&str, &str) = ("Soulectro Music", "A.K.D - Purifying Release");
    const ELEVE: &str = "Eleve, Mahaputra, Galexis, Dean fuel, MOKX, Stil & Bense";

    fn words_match(
        lookup: &MockLookup,
        artist: Option<&str>,
        title: &str,
        secs: Option<u32>,
    ) -> MatchResult {
        match_track(&cand(artist, Some(title), secs), lookup)
    }

    fn is_words_match(r: &MatchResult) -> bool {
        matches!(
            r,
            MatchResult::Definitive(_, MatchConfidence::WordsDuration)
                | MatchResult::Ambiguous(_, AmbiguityReason::WordsWithinTolerance)
        )
    }

    #[test]
    fn words_are_split_at_separators_and_punctuation() {
        assert_eq!(
            words("Slimmah Sound, Danny Red", "It's Your  Choice"),
            vec!["slimmah", "sound", "danny", "red", "it", "s", "your", "choice"]
        );
        assert_eq!(
            words("", "Slimmah-Sound_-Danny-Red-It_s-Your-Choice"),
            vec!["slimmah", "sound", "danny", "red", "it", "s", "your", "choice"]
        );
        assert_eq!(words("A – B", "C"), vec!["a", "b", "c"]);
        assert!(words(" ", "-_").is_empty());
    }

    #[test]
    fn a_split_at_another_place_matches_by_words_and_duration() {
        let lookup = MockLookup::new().with_artist_title_duration(
            SOULECTRO.0,
            SOULECTRO.1,
            "soulectro",
            300,
        );
        assert_eq!(
            words_match(
                &lookup,
                Some("Soulectro Music - A.K.D"),
                "Purifying Release",
                Some(301)
            ),
            MatchResult::Definitive(h("soulectro"), MatchConfidence::WordsDuration)
        );
    }

    #[test]
    fn a_long_artist_list_split_at_another_place_matches() {
        let lookup = MockLookup::new().with_artist_title_duration(
            ELEVE,
            "Aphoteosis - Good Time",
            "eleve",
            300,
        );
        let rekordbox_artist = format!("{ELEVE} - Aphoteosis");
        assert_eq!(
            words_match(&lookup, Some(&rekordbox_artist), "Good Time", Some(300)),
            MatchResult::Definitive(h("eleve"), MatchConfidence::WordsDuration)
        );
    }

    #[test]
    fn the_split_may_fall_the_other_way_too() {
        let lookup = MockLookup::new().with_artist_title_duration(
            "Soulectro Music - A.K.D",
            "Purifying Release",
            "soulectro",
            300,
        );
        assert_eq!(
            words_match(&lookup, Some(SOULECTRO.0), SOULECTRO.1, Some(300)),
            MatchResult::Definitive(h("soulectro"), MatchConfidence::WordsDuration)
        );
    }

    #[test]
    fn a_file_name_as_the_title_matches_by_words_and_duration() {
        let lookup = MockLookup::new().with_artist_title_duration(
            "Slimmah Sound, Danny Red",
            "It's Your  Choice",
            "slimmah",
            214,
        );
        for artist in [None, Some("")] {
            assert_eq!(
                words_match(
                    &lookup,
                    artist,
                    "Slimmah-Sound_-Danny-Red-It_s-Your-Choice",
                    Some(214)
                ),
                MatchResult::Definitive(h("slimmah"), MatchConfidence::WordsDuration),
                "artist {artist:?}"
            );
        }
    }

    #[test]
    fn a_file_name_matches_an_artistless_library_track_too() {
        let lookup = MockLookup::new().with_artistless("Purifying Release", "h1", Some(300));
        assert_eq!(
            words_match(&lookup, None, "Purifying_Release", Some(300)),
            MatchResult::Definitive(h("h1"), MatchConfidence::WordsDuration)
        );
    }

    #[test]
    fn words_need_both_durations_known_and_within_tolerance() {
        let lookup = MockLookup::new().with_artist_title_duration(
            SOULECTRO.0,
            SOULECTRO.1,
            "soulectro",
            300,
        );
        let unknown_library = MockLookup::new().with_artist_title(SOULECTRO.0, SOULECTRO.1, "u");
        let rb_artist = Some("Soulectro Music - A.K.D");
        let no_match = |r: MatchResult| matches!(r, MatchResult::NoMatch(_));
        assert!(no_match(words_match(
            &lookup,
            rb_artist,
            "Purifying Release",
            Some(303)
        )));
        assert!(no_match(words_match(
            &lookup,
            rb_artist,
            "Purifying Release",
            None
        )));
        assert!(no_match(words_match(
            &unknown_library,
            rb_artist,
            "Purifying Release",
            Some(300)
        )));
    }

    #[test]
    fn several_tracks_with_the_same_words_are_ambiguous_never_weak() {
        let lookup = MockLookup::new()
            .with_artist_title_duration(SOULECTRO.0, SOULECTRO.1, "h1", 300)
            .with_artist_title_duration("Soulectro", "Music - A.K.D - Purifying Release", "h2", 301)
            .with_artist_title_duration(SOULECTRO.0, SOULECTRO.1, "far", 400);
        assert_eq!(
            words_match(
                &lookup,
                Some("Soulectro Music - A.K.D"),
                "Purifying Release",
                Some(300)
            ),
            MatchResult::Ambiguous(
                vec![h("h1"), h("h2")],
                AmbiguityReason::WordsWithinTolerance
            )
        );
        assert_eq!(
            AmbiguityReason::WordsWithinTolerance.describe(2),
            "2 candidates match artist+title words and duration (within 2 s)"
        );
        assert_eq!(
            MatchConfidence::WordsDuration.to_string(),
            "matched by artist+title words and duration"
        );
    }

    #[test]
    fn the_exact_artist_title_rung_still_wins_first() {
        let lookup = MockLookup::new()
            .with_artist_title_duration("artist", "title", "exact", 300)
            // The same words, but not the same artist: the words rung would call it
            // ambiguous with "exact" if it ran.
            .with_artist_title_duration("artist!", "title", "same_words", 300);
        assert_eq!(
            match_track(&at(Some(300)), &lookup),
            MatchResult::Definitive(h("exact"), MatchConfidence::ArtistTitleDuration)
        );
        // Found by artist+title but another version: Weak stays Weak, no words rung.
        assert_eq!(
            match_track(&at(Some(350)), &lookup),
            MatchResult::Weak {
                hash: h("exact"),
                library_secs: 300
            }
        );
    }

    #[test]
    fn a_short_title_is_not_a_substring_match() {
        let lookup = MockLookup::new()
            .with_artist_title_duration("Someone", "Dub Time", "h1", 300)
            .with_artist_title_duration("Someone", "Dub", "h2", 300)
            .with_artist_title_duration("Other", "Time", "h3", 300);
        // Neither "dub" nor "time" alone is the whole sequence of the other tracks.
        for (artist, title) in [(None, "Dub"), (None, "Time"), (Some("Someone"), "Time")] {
            let result = words_match(&lookup, artist, title, Some(300));
            assert!(!is_words_match(&result), "{artist:?} {title}: {result:?}");
        }
        // "Someone - Dub Time" has the words of ("Someone Dub", "Time") and no others.
        let result = words_match(&lookup, Some("Someone Dub"), "Time", Some(300));
        assert!(is_words_match(&result), "{result:?}");
        assert_eq!(
            result,
            MatchResult::Definitive(h("h1"), MatchConfidence::WordsDuration)
        );
    }

    #[test]
    fn the_words_rung_needs_a_word_of_at_least_three_characters() {
        let lookup = MockLookup::new()
            .with_artist_title_duration("DJ", "A", "short", 300)
            .with_artist_title_duration("Xy", "Dub", "long", 300);
        // "dj a" matches the library words exactly, but every word is too short to trust.
        assert_eq!(
            words_match(&lookup, Some("DJ A"), "-", Some(300)),
            MatchResult::NoMatch(NoMatchReason::NoTrackWithArtistTitle)
        );
        // Only separators: no words at all.
        assert_eq!(
            words_match(&lookup, Some("-"), "_", Some(300)),
            MatchResult::NoMatch(NoMatchReason::NoTrackWithArtistTitle)
        );
        // A three-character word is enough.
        assert_eq!(
            words_match(&lookup, Some("Xy"), "-Dub", Some(300)),
            MatchResult::Definitive(h("long"), MatchConfidence::WordsDuration)
        );
    }

    #[test]
    fn the_longest_word_may_be_only_in_the_artist() {
        let lookup = MockLookup::new().with_artist_title_duration("Soulectro A", "B", "h1", 300);
        assert_eq!(
            words_match(&lookup, Some("Soulectro"), "A B", Some(300)),
            MatchResult::Definitive(h("h1"), MatchConfidence::WordsDuration)
        );
    }

    // ---------------------------------------------------------------------------
    // Reasons read as sentences
    // ---------------------------------------------------------------------------

    #[test]
    fn confidences_read_as_sentences() {
        for (confidence, text) in [
            (MatchConfidence::Isrc, "matched by ISRC"),
            (
                MatchConfidence::ArtistTitleDuration,
                "matched by artist+title and duration",
            ),
            (MatchConfidence::ArtistTitleOnly, "matched by artist+title"),
            (
                MatchConfidence::TitleDuration,
                "matched by title and duration",
            ),
            (
                MatchConfidence::WordsDuration,
                "matched by artist+title words and duration",
            ),
        ] {
            assert_eq!(confidence.to_string(), text);
        }
    }

    #[test]
    fn a_same_file_match_names_the_tier_that_found_it() {
        for (tier, text) in [
            (MatchTier::Content, "same file (content)"),
            (MatchTier::EncodedFrom, "same file (converted)"),
            (MatchTier::Audio, "same file (audio)"),
            (MatchTier::Pcm, "same file (pcm)"),
            (MatchTier::Exported, "same file (MDMA export)"),
        ] {
            assert_eq!(MatchConfidence::SameFile(tier).to_string(), text);
        }
    }

    #[test]
    fn reasons_read_as_sentences() {
        assert_eq!(
            NoMatchReason::NoArtistOrTitle.to_string(),
            "no artist or title to match on"
        );
        assert_eq!(
            NoMatchReason::NoTrackWithArtistTitle.to_string(),
            "no track with this artist+title"
        );
        assert_eq!(
            AmbiguityReason::WithinTolerance.describe(2),
            "2 candidates within 2 s duration tolerance"
        );
        assert_eq!(
            AmbiguityReason::NoDurationToCompare.describe(3),
            "3 candidates with this title, no duration to tell them apart"
        );
        assert_eq!(
            AmbiguityReason::DurationOff {
                closest_offset_secs: 4
            }
            .describe(2),
            "2 candidates with this title, none within 2 s duration (closest off by 4 s)"
        );
        assert_eq!(
            AmbiguityReason::Isrc.describe(2),
            "2 candidates with this ISRC"
        );
    }

    // ---------------------------------------------------------------------------
    // Normalization integration: lookup keys are normalized before lookup
    // ---------------------------------------------------------------------------

    #[test]
    fn artist_title_normalized_before_lookup() {
        let lookup = MockLookup::new().with_artist_title("daft punk", "get lucky", "hash1");
        let c = cand(Some("  Daft   Punk  "), Some("GET LUCKY"), None);
        assert!(matches!(
            match_track(&c, &lookup),
            MatchResult::Definitive(_, _)
        ));
    }
}
