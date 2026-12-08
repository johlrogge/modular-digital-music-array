//! Library-backed [`TrackLookup`].

use library_ipc_client::{ContentHash, TrackInfo};
use library_search::{StringQuery, TrackQuery};
use track_matcher::{normalize, words, TrackLookup};

/// A library lookup failed; the import must stop before writing.
#[derive(Debug, thiserror::Error)]
#[error("Library lookup failed: {0}. Aborting before anything was written.")]
pub struct LookupError(String);

/// Remembers the first library lookup failure.
///
/// [`TrackLookup`] is infallible, so a failed search cannot be returned from
/// the lookup itself. Treating it as "not in library" would let an import
/// overwrite a good playlist with a partial one, so callers must check
/// [`LibraryTrackLookup::check`] after matching and abort.
#[derive(Default)]
struct LookupErrors(std::cell::RefCell<Option<String>>);

impl LookupErrors {
    fn record(&self, message: String) {
        let mut slot = self.0.borrow_mut();
        if slot.is_none() {
            *slot = Some(message);
        }
    }

    fn take(&self) -> Option<String> {
        self.0.borrow_mut().take()
    }
}

/// [`TrackLookup`] over a library search function.
///
/// `search` is the library's `search` call: `LibraryBackend::search` in the
/// CLI, `LibraryClient::search` in services.
///
/// The search may fail with any error that can be shown: a `ClientError` for the
/// library clients, a `FactsError` where the search reads the replica or the node.
pub struct LibraryTrackLookup<S> {
    search: S,
    errors: LookupErrors,
    /// Title-only results, by normalised title.
    title_cache: std::cell::RefCell<std::collections::HashMap<String, Vec<TitleHit>>>,
}

/// A library track found by its title alone.
#[derive(Clone)]
struct TitleHit {
    hash: ContentHash,
    duration: Option<u32>,
    /// The track has no artist.
    artistless: bool,
}

impl<S, E> LibraryTrackLookup<S>
where
    S: Fn(&TrackQuery) -> Result<Vec<TrackInfo>, E>,
    E: std::fmt::Display,
{
    pub fn new(search: S) -> Self {
        Self {
            search,
            errors: LookupErrors::default(),
            title_cache: Default::default(),
        }
    }

    /// The search; a failure is recorded for [`Self::check`] and gives no tracks.
    fn search_or_record(&self, query: &TrackQuery) -> Vec<TrackInfo> {
        (self.search)(query).unwrap_or_else(|e| {
            self.errors.record(e.to_string());
            vec![]
        })
    }

    /// The tracks with exactly this normalised title, whoever the artist. Fetched once
    /// per title for the lifetime of the lookup: an import asks for the same title
    /// (`Intro`) again and again.
    fn title_hits(&self, title: &str) -> Vec<TitleHit> {
        if let Some(hits) = self.title_cache.borrow().get(title) {
            return hits.clone();
        }
        let query = TrackQuery {
            title: Some(StringQuery::Contains(title.to_string())),
            ..Default::default()
        };
        let tracks = match (self.search)(&query) {
            Ok(tracks) => tracks,
            Err(e) => {
                // A failed search is not "no such title": record it, and do not cache it.
                self.errors.record(e.to_string());
                return vec![];
            }
        };
        let hits: Vec<TitleHit> = tracks
            .into_iter()
            .filter(|t| t.title.as_deref().map(normalize).as_deref() == Some(title))
            .map(|t| TitleHit {
                artistless: t.artist.as_deref().is_none_or(|a| normalize(a).is_empty()),
                duration: t.duration.map(|d| d.value()),
                hash: t.content_hash,
            })
            .collect();
        self.title_cache
            .borrow_mut()
            .insert(title.to_string(), hits.clone());
        hits
    }

    /// Fail if any lookup errored; the import must stop before writing.
    pub fn check(&self) -> Result<(), LookupError> {
        match self.errors.take() {
            None => Ok(()),
            Some(e) => Err(LookupError(e)),
        }
    }
}

impl<S, E> TrackLookup for LibraryTrackLookup<S>
where
    S: Fn(&TrackQuery) -> Result<Vec<TrackInfo>, E>,
    E: std::fmt::Display,
{
    fn find_by_isrc(&self, _isrc: &str) -> Vec<ContentHash> {
        // TODO: ISRC search is not available via TrackQuery — no ISRC field in library_search.
        // HasFact could be used but returns bool, not ContentHash.
        // For now, return empty and rely on artist+title matching.
        vec![]
    }

    /// An empty `artist` is "any artist": the tracks with exactly this title (a
    /// `Contains` search would find every title that has the words, so "Intro" would be
    /// every intro). The matching policy is `match_track`'s, not the lookup's.
    fn find_by_artist_title(&self, artist: &str, title: &str) -> Vec<(ContentHash, Option<u32>)> {
        if artist.is_empty() {
            return self
                .title_hits(title)
                .into_iter()
                .map(|h| (h.hash, h.duration))
                .collect();
        }
        let query = TrackQuery {
            artist: Some(StringQuery::Contains(artist.to_string())),
            title: Some(StringQuery::Contains(title.to_string())),
            ..Default::default()
        };
        self.search_or_record(&query)
            .into_iter()
            .map(|t| (t.content_hash, t.duration.map(|d| d.value())))
            .collect()
    }

    fn find_artistless_by_title(&self, title: &str) -> Vec<(ContentHash, Option<u32>)> {
        self.title_hits(title)
            .into_iter()
            .filter(|h| h.artistless)
            .map(|h| (h.hash, h.duration))
            .collect()
    }

    /// Searches every text field for the longest of the words (a track with these words
    /// has that word whole in one field), then keeps the tracks whose words are exactly
    /// these.
    fn find_by_words(&self, wanted: &[String]) -> Vec<(ContentHash, Option<u32>)> {
        let Some(longest) = wanted.iter().max_by_key(|w| w.chars().count()) else {
            return vec![];
        };
        let query = TrackQuery {
            any_text: Some(StringQuery::Contains(longest.clone())),
            ..Default::default()
        };
        self.search_or_record(&query)
            .into_iter()
            .filter(|t| {
                let artist = t.artist.as_deref().unwrap_or("");
                let title = t.title.as_deref().unwrap_or("");
                words(artist, title) == wanted
            })
            .map(|t| (t.content_hash, t.duration.map(|d| d.value())))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use library_ipc_client::{ClientError, ProtocolError};
    use pretty_assertions::assert_eq;
    use track_matcher::{match_track, CandidateTrack, MatchConfidence, MatchResult, NoMatchReason};

    #[test]
    fn lookup_errors_are_recorded_for_the_caller() {
        let errors = LookupErrors::default();
        assert_eq!(errors.take(), None);
        errors.record("boom".to_string());
        errors.record("second".to_string());
        assert_eq!(errors.take(), Some("boom".to_string()));
        assert_eq!(errors.take(), None);
    }

    #[test]
    fn failed_search_is_not_treated_as_not_in_library() {
        let lookup = LibraryTrackLookup::new(|_: &TrackQuery| {
            Err(ClientError::Protocol(ProtocolError::Internal {
                message: "gateway hiccup".to_string(),
            }))
        });
        assert!(lookup.find_by_artist_title("a", "b").is_empty());
        let err = lookup.check().unwrap_err();
        assert!(err.to_string().contains("gateway hiccup"), "got: {err}");
        assert!(lookup.check().is_ok(), "check consumes the recorded error");
    }

    fn lib_track(hash: &str, artist: Option<&str>, title: &str, secs: u32) -> TrackInfo {
        let mut t = TrackInfo::new(ContentHash::new(hash));
        t.artist = artist.map(str::to_string);
        t.title = Some(title.to_string());
        t.duration = Some(library_ipc_client::DurationSeconds::new(secs));
        t
    }

    /// A search over `tracks` that answers like the library: every word of a
    /// `Contains` is in the field, and a track with no artist has no artist to find.
    fn fake_search(
        tracks: Vec<TrackInfo>,
    ) -> impl Fn(&TrackQuery) -> Result<Vec<TrackInfo>, String> {
        let has = |q: &Option<StringQuery>, field: &Option<String>| match (q, field) {
            (None, _) => true,
            (Some(StringQuery::Contains(w)), Some(f)) => {
                f.to_lowercase().contains(&w.to_lowercase())
            }
            _ => false,
        };
        move |q: &TrackQuery| {
            Ok(tracks
                .iter()
                .filter(|t| has(&q.artist, &t.artist) && has(&q.title, &t.title))
                .filter(|t| {
                    q.any_text.is_none()
                        || has(&q.any_text, &t.artist)
                        || has(&q.any_text, &t.title)
                })
                .cloned()
                .collect())
        }
    }

    fn hashes(found: Vec<(ContentHash, Option<u32>)>) -> Vec<String> {
        found
            .into_iter()
            .map(|(h, _)| h.as_str().to_string())
            .collect()
    }

    #[test]
    fn an_empty_artist_looks_up_the_exact_title_whatever_the_artist() {
        let lookup = LibraryTrackLookup::new(fake_search(vec![
            lib_track("h1", Some("Someone"), "Sunrise", 300),
            lib_track("h2", Some("Other"), "Sunrise (Remix)", 300),
        ]));
        assert_eq!(
            hashes(lookup.find_by_artist_title("", "sunrise")),
            vec!["h1"]
        );
    }

    #[test]
    fn artist_title_is_a_plain_lookup_and_artistless_tracks_have_their_own() {
        let lookup = LibraryTrackLookup::new(fake_search(vec![
            lib_track("h1", None, "Sunrise", 300),
            lib_track("h2", Some("Other"), "Sunrise", 300),
        ]));
        assert!(
            lookup.find_by_artist_title("someone", "sunrise").is_empty(),
            "no fallback inside the lookup: the policy is match_track's"
        );
        assert_eq!(
            hashes(lookup.find_by_artist_title("other", "sunrise")),
            vec!["h2"]
        );
        assert_eq!(
            hashes(lookup.find_artistless_by_title("sunrise")),
            vec!["h1"],
            "only the track with no artist: Other is a different artist"
        );
    }

    #[test]
    fn title_only_results_are_fetched_once_per_title() {
        let calls = std::cell::Cell::new(0);
        let inner = fake_search(vec![lib_track("h1", None, "Sunrise", 300)]);
        let lookup = LibraryTrackLookup::new(|q: &TrackQuery| {
            calls.set(calls.get() + 1);
            inner(q)
        });
        lookup.find_by_artist_title("", "sunrise");
        lookup.find_artistless_by_title("sunrise");
        lookup.find_by_artist_title("", "sunrise");
        assert_eq!(calls.get(), 1);
        lookup.find_artistless_by_title("other");
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn a_failed_title_search_is_not_cached() {
        let calls = std::cell::Cell::new(0);
        let inner = fake_search(vec![lib_track("h1", None, "Sunrise", 300)]);
        let lookup = LibraryTrackLookup::new(|q: &TrackQuery| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                Err("hiccup".to_string())
            } else {
                inner(q)
            }
        });
        assert!(lookup.find_artistless_by_title("sunrise").is_empty());
        assert!(lookup.check().is_err());
        assert_eq!(
            hashes(lookup.find_artistless_by_title("sunrise")),
            vec!["h1"]
        );
        assert_eq!(calls.get(), 2);
    }

    // ── the lookup and the matcher together ──────────────────────────────────

    fn match_with(
        tracks: Vec<TrackInfo>,
        artist: Option<&str>,
        title: &str,
        secs: u32,
    ) -> MatchResult {
        let lookup = LibraryTrackLookup::new(fake_search(tracks));
        let candidate = CandidateTrack {
            isrc: None,
            artist: artist.map(str::to_string),
            title: Some(title.to_string()),
            duration_secs: Some(secs),
        };
        let result = match_track(&candidate, &lookup);
        lookup.check().unwrap();
        result
    }

    #[test]
    fn no_artist_same_title_and_duration_is_a_definitive_title_duration_match() {
        let tracks = vec![lib_track("h1", Some("Someone"), "Sunrise", 300)];
        assert_eq!(
            match_with(tracks, None, "Sunrise", 301),
            MatchResult::Definitive(ContentHash::new("h1"), MatchConfidence::TitleDuration)
        );
    }

    #[test]
    fn a_common_title_with_another_duration_is_rejected_not_weak() {
        let tracks = vec![lib_track("h1", Some("Someone"), "Intro", 240)];
        assert_eq!(
            match_with(tracks, None, "Intro", 90),
            MatchResult::NoMatch(NoMatchReason::NoTrackWithTitle)
        );
    }

    #[test]
    fn a_named_artist_matches_an_artistless_track_but_never_another_artist() {
        let artistless = vec![lib_track("h1", None, "Sunrise", 300)];
        assert_eq!(
            match_with(artistless, Some("Someone"), "Sunrise", 300),
            MatchResult::Definitive(ContentHash::new("h1"), MatchConfidence::TitleDuration)
        );
        let other = vec![lib_track("h2", Some("Other"), "Sunrise", 300)];
        assert_eq!(
            match_with(other, Some("Someone"), "Sunrise", 300),
            MatchResult::NoMatch(NoMatchReason::NoTrackWithArtistTitle)
        );
    }

    #[test]
    fn a_split_at_another_place_matches_by_words_through_the_library() {
        let tracks = vec![
            lib_track(
                "h1",
                Some("Soulectro Music"),
                "A.K.D - Purifying Release",
                300,
            ),
            lib_track("h2", Some("Soulectro Music"), "Another Track", 300),
        ];
        assert_eq!(
            match_with(
                tracks,
                Some("Soulectro Music - A.K.D"),
                "Purifying Release",
                301
            ),
            MatchResult::Definitive(ContentHash::new("h1"), MatchConfidence::WordsDuration)
        );
    }

    #[test]
    fn a_file_name_title_matches_by_words_through_the_library() {
        let tracks = vec![lib_track(
            "h1",
            Some("Slimmah Sound, Danny Red"),
            "It's Your  Choice",
            214,
        )];
        assert_eq!(
            match_with(
                tracks.clone(),
                None,
                "Slimmah-Sound_-Danny-Red-It_s-Your-Choice",
                214
            ),
            MatchResult::Definitive(ContentHash::new("h1"), MatchConfidence::WordsDuration)
        );
        assert_eq!(
            match_with(
                tracks,
                None,
                "Slimmah-Sound_-Danny-Red-It_s-Your-Choice",
                230
            ),
            MatchResult::NoMatch(NoMatchReason::NoTrackWithTitle)
        );
    }

    #[test]
    fn a_failed_words_search_is_recorded() {
        let lookup = LibraryTrackLookup::new(|_: &TrackQuery| -> Result<Vec<TrackInfo>, String> {
            Err("down".to_string())
        });
        assert!(lookup.find_by_words(&["a".to_string()]).is_empty());
        assert!(lookup.check().is_err());
        assert!(lookup.find_by_words(&[]).is_empty());
        assert!(lookup.check().is_ok());
    }

    #[test]
    fn a_search_may_fail_with_any_error_that_can_be_shown() {
        let lookup = LibraryTrackLookup::new(|_: &TrackQuery| -> Result<Vec<TrackInfo>, String> {
            Err("no replica yet".to_string())
        });
        assert!(lookup.find_by_artist_title("a", "b").is_empty());
        let err = lookup.check().unwrap_err();
        assert!(err.to_string().contains("no replica yet"), "got: {err}");
    }
}
