//! Library wire types for the new web UI.
//!
//! `ApiTrack` is the one track shape the browser sees. Its field names are exactly the ones
//! `static/js/logic.js` reads.

use super::{fail, gw, json_or_failure, lib, library, unexpected_library_response};
use crate::AppState;
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::Response,
};
use gateway_client::{GatewayClient, LibraryRequest, LibraryResponse};
use library_ipc_client::{
    track_hashes, unresolved_entries, ClientError, ContentHash, EntryError, Key, Mark, Mode,
    PlaylistEntry, PlaylistName, PlaylistSnapshot, PlaylistVersion, ProtocolError, StringQuery,
    TrackInfo, TrackQuery,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// The text and range filters of `/api/tracks/match`.
#[derive(Debug, Default, Deserialize)]
pub struct SearchParams {
    pub q: Option<String>,
    pub artist: Option<String>,
    pub bpm: Option<String>,
    pub key: Option<String>,
    /// Energy level 1-10 (`7`, `5..8`, `7+-2`).
    pub energy: Option<String>,
    pub added: Option<String>,
    /// A mark's name: "liked" is the default mark.
    pub mark: Option<String>,
    /// `true`: only tracks without a beat grid.
    pub unanalysed: Option<bool>,
    /// `<hash>[,<hash>]`: the cursor's neighbours, which relative `bpm` and `key` resolve against
    /// (`/api/library/match` only; empty means no neighbours).
    pub near: Option<String>,
}

/// Build the library query for `params`. Empty values count as absent; a value the library's
/// query syntax rejects is an error message for a 400.
pub fn track_query_from(params: &SearchParams) -> Result<TrackQuery, String> {
    let given = |v: &Option<String>| {
        v.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    let mut query = TrackQuery::default();
    if let Some(q) = given(&params.q) {
        query.any_text = Some(library_search::parse_string_query(&q));
    }
    if let Some(artist) = given(&params.artist) {
        query.artist = Some(library_search::parse_string_query(&artist));
    }
    if let Some(bpm) = given(&params.bpm) {
        query.bpm = Some(
            library_search::parse_bpm_query(&bpm)
                .map_err(|e| e.to_string())?
                .0,
        );
    }
    if let Some(energy) = given(&params.energy) {
        query.energy = Some(
            library_search::parse_energy_query(&energy)
                .map_err(|e| e.to_string())?
                .0,
        );
    }
    if let Some(key) = given(&params.key) {
        query.key = Some(library_search::parse_key_query(&key).map_err(|e| e.to_string())?);
    }
    if let Some(added) = given(&params.added) {
        query.added = Some(library_search::parse_date_query(&added).map_err(|e| e.to_string())?);
    }
    query.mark = mark_param(params.mark.as_deref())?;
    query.unanalysed = params.unanalysed.unwrap_or(false);
    Ok(query)
}

/// The mark a request names: blank or absent is none, "liked" the default mark, any other valid
/// name a named one; a bad name is the message for a 400 or 422.
pub fn mark_param(name: Option<&str>) -> Result<Option<Mark>, String> {
    match name.map(str::trim).filter(|n| !n.is_empty()) {
        None => Ok(None),
        Some(n) => n.parse::<Mark>().map(Some).map_err(|e| e.to_string()),
    }
}

/// `GET /api/tracks`: the whole catalogue in one response.
pub async fn tracks(State(state): State<Arc<AppState>>) -> Response {
    json_or_failure(
        gw(&state, |client| {
            match library(client, &LibraryRequest::ListTracks { limit: None })? {
                LibraryResponse::Tracks(tracks) => {
                    Ok(tracks.iter().map(ApiTrack::from).collect::<Vec<_>>())
                }
                _ => Err(unexpected_library_response()),
            }
        })
        .await,
    )
}

/// A playlist for the cards and counts: the full hash of every entry the library resolved, in
/// file order with duplicates, and how many entries it could not resolve.
#[derive(Debug, Serialize)]
struct ApiPlaylist {
    name: String,
    hashes: Vec<String>,
    unavailable: usize,
}

impl ApiPlaylist {
    fn new(name: &PlaylistName, entries: &[PlaylistEntry]) -> Self {
        Self {
            name: name.as_str().to_owned(),
            hashes: track_hashes(entries)
                .iter()
                .map(|h| h.as_str().to_owned())
                .collect(),
            unavailable: unresolved_entries(entries).count(),
        }
    }
}

/// One line of a playlist page, tagged by `status` for the browser.
#[derive(Debug, Serialize)]
#[serde(tag = "status")]
enum ApiEntry {
    /// The line resolved to this track.
    Track { hash: String },
    /// The line did not resolve: the token as stored, and why (`reason` is a sentence, `reason_kind`
    /// the tag to decide on: "unknown", "ambiguous", "not_canonical", "purged" or "other").
    Unresolved {
        token: String,
        reason: String,
        reason_kind: &'static str,
    },
}

/// The tag of why a line did not resolve, for the browser to decide on without reading the sentence.
fn reason_kind(error: &EntryError) -> &'static str {
    match error {
        EntryError::Unknown { .. } => "unknown",
        EntryError::Ambiguous { .. } => "ambiguous",
        EntryError::NotCanonical { .. } => "not_canonical",
        EntryError::Purged { .. } => "purged",
        EntryError::Other { .. } => "other",
    }
}

impl From<&PlaylistEntry> for ApiEntry {
    fn from(entry: &PlaylistEntry) -> Self {
        match entry {
            PlaylistEntry::Track { hash } => ApiEntry::Track {
                hash: hash.as_str().to_owned(),
            },
            PlaylistEntry::Unresolved { error } => ApiEntry::Unresolved {
                token: error.hash().as_str().to_owned(),
                reason: error.to_string(),
                reason_kind: reason_kind(error),
            },
        }
    }
}

/// A playlist's lines with the version they were read at: the one shape every playlist read and
/// edit answer carries (`snapshot`, `current`), so the browser redraws from any of them.
#[derive(Debug, Serialize)]
pub struct ApiSnapshot {
    version: PlaylistVersion,
    entries: Vec<ApiEntry>,
}

impl From<&PlaylistSnapshot> for ApiSnapshot {
    fn from(snapshot: &PlaylistSnapshot) -> Self {
        Self {
            version: snapshot.version.clone(),
            entries: snapshot.entries.iter().map(ApiEntry::from).collect(),
        }
    }
}

/// The body of `GET /api/playlists/{name}`.
#[derive(Debug, Serialize)]
struct ApiPlaylistPage {
    name: String,
    #[serde(flatten)]
    snapshot: ApiSnapshot,
}

/// The playlist `name` from a path, or the 400 response for a name no playlist can have (the
/// library is not asked). A bad name in a create body is 422 instead.
#[allow(clippy::result_large_err)]
pub fn playlist_name(name: &str) -> Result<PlaylistName, Response> {
    PlaylistName::new(name).map_err(|e| fail(StatusCode::BAD_REQUEST, e.to_string()))
}

/// `GET /api/playlists`: every playlist with the full hashes of its resolved entries and the
/// count of unresolved ones, over one gateway connection.
pub async fn playlists(State(state): State<Arc<AppState>>) -> Response {
    json_or_failure(
        lib(&state, |library| {
            library
                .playlist_list()?
                .iter()
                .map(|name| Ok(ApiPlaylist::new(name, &library.playlist_entries(name)?)))
                .collect::<Result<Vec<_>, ClientError>>()
        })
        .await,
    )
}

/// `GET /api/playlists/{name}`: every line of the playlist in file order, duplicates kept, an
/// unresolved line in its place, and the version they were read at (ADR-027 §9). 404 for a
/// playlist that does not exist. A name no playlist can have is 400 ([`playlist_name`]). A library
/// that does not know `PlaylistSnapshot` (an old node) is a 502: there is no fallback.
pub async fn playlist(State(state): State<Arc<AppState>>, Path(name): Path<String>) -> Response {
    let name = match playlist_name(&name) {
        Ok(n) => n,
        Err(response) => return response,
    };
    json_or_failure(
        gw(&state, move |client| {
            match library(
                client,
                &LibraryRequest::PlaylistSnapshot { name: name.clone() },
            )? {
                LibraryResponse::PlaylistSnapshot(snapshot) => Ok(ApiPlaylistPage {
                    name: name.as_str().to_owned(),
                    snapshot: ApiSnapshot::from(&snapshot),
                }),
                _ => Err(unexpected_library_response()),
            }
        })
        .await,
    )
}

/// `GET /api/tracks/match?bpm=&energy=&key=&added=&mark=&unanalysed=&q=&artist=` (`unanalysed=true`: only tracks without a beat grid): hashes of the tracks the library says
/// match. 400 for a filter the library cannot parse, and for no filter at all (an empty match
/// would otherwise look like "nothing matches").
pub async fn tracks_match(
    State(state): State<Arc<AppState>>,
    Query(params): Query<SearchParams>,
) -> Response {
    let query = match required_query(&params) {
        Ok(q) => q,
        Err(response) => return response,
    };
    json_or_failure(gw(&state, move |client| track_search(client, query)).await)
}

/// The query for `params`, or the 400 response for a filter the library cannot parse and for no
/// text or filter at all (an empty match would otherwise look like "nothing matches").
#[allow(clippy::result_large_err)]
fn required_query(params: &SearchParams) -> Result<TrackQuery, Response> {
    match track_query_from(params) {
        Ok(q) if q.is_empty() => Err(fail(StatusCode::BAD_REQUEST, "no filter given".to_string())),
        Ok(q) => Ok(q),
        Err(message) => Err(fail(StatusCode::BAD_REQUEST, message)),
    }
}

/// Hashes of the tracks matching `query`, as the library finds them.
fn track_search(client: &GatewayClient, query: TrackQuery) -> Result<Vec<String>, ClientError> {
    match library(client, &LibraryRequest::Search { query })? {
        LibraryResponse::SearchResults(tracks) => Ok(tracks
            .iter()
            .map(|t| t.content_hash.as_str().to_owned())
            .collect()),
        _ => Err(unexpected_library_response()),
    }
}

/// Names of the playlists the library matches by name. The matching is the library's.
fn playlist_search(client: &GatewayClient, query: StringQuery) -> Result<Vec<String>, ClientError> {
    match library(client, &LibraryRequest::PlaylistSearch { query })? {
        LibraryResponse::PlaylistNames(names) => {
            Ok(names.iter().map(|n| n.as_str().to_owned()).collect())
        }
        _ => Err(unexpected_library_response()),
    }
}

/// The body of `GET /api/library/match`.
#[derive(Debug, Serialize)]
struct LibraryMatch {
    /// Tracks matching the text and the filters together; null when `everything`.
    tracks: Option<Vec<String>>,
    /// Nothing narrows: the relative filters were all dropped and no text or other filter is
    /// given, so every track matches and `tracks` is not listed. Omitted otherwise.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    everything: bool,
    /// Tracks matching the filters alone; null unless both text and filters are given.
    filter_tracks: Option<Vec<String>>,
    /// Playlists whose name matches the text; null without text.
    playlists: Option<Vec<String>>,
    /// What the relative filters resolved to (ADR-062 section 3.6); present exactly when the
    /// request had `near`.
    #[serde(skip_serializing_if = "Option::is_none")]
    resolved: Option<ApiResolved>,
}

/// The absolute filters the relative ones resolved to, as the browser shows them.
#[derive(Debug, Serialize)]
struct ApiResolved {
    /// The BPM window as `parse_bpm_query` reads it (`126.505+-5`); null when not asked for or dropped.
    bpm: Option<String>,
    /// The key query as `parse_key_query` reads it (`8A+-1&9A+-1`); null when not asked for or dropped.
    key: Option<String>,
    dropped: Vec<ApiDropped>,
}

/// A relative dimension that does not filter, and why.
#[derive(Debug, Serialize)]
struct ApiDropped {
    dimension: library_search::Dimension,
    /// `no_bpm`, `no_key` or `no_reference_tracks`.
    reason: &'static str,
    /// The neighbour lacking the value; null for `no_reference_tracks`.
    track: Option<String>,
}

impl From<&library_search::Resolution<ContentHash>> for ApiResolved {
    fn from(r: &library_search::Resolution<ContentHash>) -> Self {
        Self {
            bpm: r.bpm.map(|b| b.to_string()),
            key: r.key.as_ref().map(ToString::to_string),
            dropped: r
                .dropped
                .iter()
                .map(|d| ApiDropped {
                    dimension: d.dimension,
                    reason: d.reason_word(),
                    track: d.track().map(|h| h.as_str().to_owned()),
                })
                .collect(),
        }
    }
}

/// The relative (centreless) BPM and key of `params`, parsed, and `params` without them. A value
/// is relative when it starts with a sign: an absolute one starts with its centre.
fn split_relative(
    mut params: SearchParams,
) -> Result<(SearchParams, library_search::Relative), String> {
    let relative_value = |v: &Option<String>| {
        v.as_deref()
            .map(str::trim)
            .filter(|s| s.starts_with(['+', '-', '±'])) // the prefixes parse_key_reach accepts
            .map(str::to_owned)
    };
    let mut relative = library_search::Relative::default();
    if let Some(bpm) = relative_value(&params.bpm) {
        relative.bpm = Some(library_search::parse_relative_bpm(&bpm).map_err(|e| e.to_string())?);
        params.bpm = None;
    }
    if let Some(key) = relative_value(&params.key) {
        relative.key = Some(library_search::parse_key_reach(&key).map_err(|e| e.to_string())?);
        params.key = None;
    }
    Ok((params, relative))
}

/// The most neighbours a cursor has: the track before the gap and the one after it.
const MAX_NEAR: usize = 2;

/// The hashes of `near=<hash>[,<hash>]`: none for an empty value; more than two or a blank one
/// is the message for a 400.
fn parse_near(near: &str) -> Result<Vec<ContentHash>, String> {
    let near = near.trim();
    if near.is_empty() {
        return Ok(vec![]);
    }
    let hashes = near
        .split(',')
        .map(|h| match h.trim() {
            "" => Err("near has a blank hash".to_string()),
            h => Ok(ContentHash::new(h)),
        })
        .collect::<Result<Vec<_>, _>>()?;
    if hashes.len() > MAX_NEAR {
        return Err(format!(
            "near takes at most {MAX_NEAR} hashes, got {}",
            hashes.len()
        ));
    }
    Ok(hashes)
}

/// What a `near` entry is prefixed with when the playlist line did not resolve (unknown, ambiguous,
/// purged ...): the neighbour counts as having neither BPM nor key (ADR-062 section 3.5) and the
/// library is not asked about it, since a purged track still has facts it must not lend.
const UNRESOLVED_PREFIX: &str = "unresolved:";

/// The neighbours of the cursor as far as the filters care, read from the library with one
/// `GetTrack` per neighbour (the protocol has no batch read) over the one connection. An
/// `unresolved:` entry is not read. A hash the library does not know (or cannot pin to one
/// track) is a neighbour with neither BPM nor key; any other failure is the caller's to answer.
fn read_neighbours(
    client: &GatewayClient,
    near: &[ContentHash],
) -> Result<library_search::Neighbours<ContentHash>, ClientError> {
    use library_search::{Neighbour, Neighbours};
    let mut read = near
        .iter()
        .map(|hash| {
            if hash.as_str().starts_with(UNRESOLVED_PREFIX) {
                return Ok(Neighbour {
                    id: hash.clone(),
                    bpm: None,
                    key: None,
                });
            }
            let (bpm, key) = match library(client, &LibraryRequest::GetTrack { hash: hash.clone() })
            {
                Ok(LibraryResponse::Track(t)) => (t.bpm, t.key),
                Ok(_) => return Err(unexpected_library_response()),
                Err(ClientError::Protocol(
                    ProtocolError::TrackNotFound { .. }
                    | ProtocolError::AmbiguousHash { .. }
                    | ProtocolError::HashNotCanonical { .. },
                )) => (None, None),
                Err(e) => return Err(e),
            };
            Ok(Neighbour {
                id: hash.clone(),
                bpm,
                key,
            })
        })
        .collect::<Result<Vec<_>, ClientError>>()?
        .into_iter();
    Ok(match (read.next(), read.next()) {
        (None, _) => Neighbours::None,
        (Some(a), None) => Neighbours::One(a),
        (Some(a), Some(b)) => Neighbours::Two(a, b),
    })
}

/// `GET /api/library/match?q=&bpm=&energy=&key=&added=&mark=&unanalysed=&artist=&near=`: everything the Library view needs for
/// one narrowing state, over one gateway connection: the matching tracks, the tracks passing the
/// filters alone (only when text and filters are both given) and the playlists whose name
/// matches the text (only with text). 400 for a filter the library cannot parse and for no
/// filter or text at all.
///
/// `bpm` and `key` may be relative (ADR-062): centreless (`+-5`, `+-1`) and resolved against the
/// cursor's neighbours, `near=<hash>[,<hash>]` (none, one or two). A relative filter without
/// `near` is 400, as is a third hash. A neighbour the library does not know has neither BPM nor
/// key, and so has one written `unresolved:<token>` (a playlist line that did not resolve),
/// which is not read at all. The answer then also says what the filters resolved to
/// (`resolved`), and a dimension that could not be resolved does not filter; when that leaves
/// no text or filter, it says `everything: true` and lists no tracks. The neighbours are read
/// with one `GetTrack` each, over the one gateway connection.
///
/// `/api/tracks/match` has no `near`: it ignores it, and a relative filter there is a 400
/// (`parse_bpm_query` and `parse_key_query` do not read the centreless forms).
pub async fn library_match(
    State(state): State<Arc<AppState>>,
    Query(params): Query<SearchParams>,
) -> Response {
    let bad = |message: String| fail(StatusCode::BAD_REQUEST, message);
    let near = match params.near.as_deref().map(parse_near).transpose() {
        Ok(near) => near,
        Err(message) => return bad(message),
    };
    let (params, relative) = match split_relative(params) {
        Ok(split) => split,
        Err(message) => return bad(message),
    };
    let relative_on = relative.bpm.is_some() || relative.key.is_some();
    if relative_on && near.is_none() {
        return bad("a relative bpm or key needs near=<hash>[,<hash>]".to_string());
    }
    let mut query = match track_query_from(&params) {
        Ok(q) => q,
        Err(message) => return bad(message),
    };
    if query.is_empty() && !relative_on {
        return bad("no filter given".to_string());
    }
    json_or_failure(
        gw(&state, move |client| {
            let resolved = match near {
                Some(near) if relative_on => {
                    let neighbours = read_neighbours(client, &near)?;
                    Some(library_search::resolve(&relative, &neighbours))
                }
                // `near` with nothing relative to resolve: nothing read, nothing resolved.
                Some(_) => Some(library_search::Resolution {
                    bpm: None,
                    key: None,
                    dropped: vec![],
                }),
                None => None,
            };
            if let Some(r) = &resolved {
                if let Some(bpm) = r.bpm {
                    query.bpm = Some(bpm.query().0);
                }
                if let Some(key) = &r.key {
                    query.key = Some(key.clone());
                }
            }
            let resolved = resolved.as_ref().map(ApiResolved::from);
            if query.is_empty() {
                // Every relative dimension was dropped and nothing else filters: everything
                // matches, which the browser knows without a list of the whole library.
                return Ok::<_, ClientError>(LibraryMatch {
                    tracks: None,
                    everything: true,
                    filter_tracks: None,
                    playlists: None,
                    resolved,
                });
            }
            let filters = TrackQuery {
                any_text: None,
                ..query.clone()
            };
            let text = query.any_text.clone();
            let tracks = track_search(client, query)?;
            let filter_tracks = match &text {
                Some(_) if !filters.is_empty() => Some(track_search(client, filters)?),
                _ => None,
            };
            let playlists = match text {
                Some(text) => Some(playlist_search(client, text)?),
                None => None,
            };
            Ok(LibraryMatch {
                tracks: Some(tracks),
                everything: false,
                filter_tracks,
                playlists,
                resolved,
            })
        })
        .await,
    )
}

/// A key in all three notations, so the browser picks one and never converts.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApiKey {
    /// `Key`'s Display form, e.g. "A Minor".
    pub musical: String,
    /// Camelot wheel, e.g. "8A".
    pub camelot: String,
    /// Open Key, e.g. "1m".
    pub open_key: String,
}

impl From<Key> for ApiKey {
    fn from(k: Key) -> Self {
        Self {
            musical: k.to_string(),
            camelot: k.to_camelot(),
            open_key: k.to_open_key(),
        }
    }
}

/// The mode as the filter stores it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum ApiMode {
    #[serde(rename = "min")]
    Minor,
    #[serde(rename = "maj")]
    Major,
}

impl From<Mode> for ApiMode {
    fn from(m: Mode) -> Self {
        match m {
            Mode::Minor => ApiMode::Minor,
            Mode::Major => ApiMode::Major,
        }
    }
}

/// One key of the filter sheet: the three notations plus the `note` (sharp spelling) and `mode`
/// the filter stores and sends on; `parse_key_query` takes them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApiFilterKey {
    #[serde(flatten)]
    pub key: ApiKey,
    pub note: &'static str,
    pub mode: ApiMode,
    /// Whether the requested reach includes this key; absent from the plain list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub included: Option<bool>,
}

impl From<Key> for ApiFilterKey {
    fn from(k: Key) -> Self {
        Self {
            key: ApiKey::from(k),
            note: k.pitch().as_sharp(),
            mode: k.mode().into(),
            included: None,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct KeysParams {
    /// A key query (`8A+-2d,+7`): marks the keys it includes.
    pub reach: Option<String>,
}

/// `GET /api/keys`: the 24 keys the filter sheet offers, in wheel order (`Key::camelot_wheel`:
/// 1A..12A, then 1B..12B, so the sheet's two rows line up and a relative pair shares a column).
/// They never change, so the plain list is cached for a day; the browser asks with `?v=wheel`
/// (ignored here) so a change of order gets a new URL. With `?reach=<key query>` every entry also says whether
/// the query includes it (`KeyQuery::matches`, so the browser never works the wheel out itself);
/// a query `parse_key_query` rejects is a 400.
pub async fn keys(Query(params): Query<KeysParams>) -> Response {
    use axum::{http::header::CACHE_CONTROL, response::IntoResponse, Json};
    let reach = params
        .reach
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty());
    let Some(reach) = reach else {
        let keys = Key::camelot_wheel()
            .map(ApiFilterKey::from)
            .collect::<Vec<_>>();
        return ([(CACHE_CONTROL, "public, max-age=86400")], Json(keys)).into_response();
    };
    match library_search::parse_key_query(reach) {
        Ok(query) => {
            let keys = Key::camelot_wheel()
                .map(|k| ApiFilterKey {
                    included: Some(query.matches(k)),
                    ..ApiFilterKey::from(k)
                })
                .collect::<Vec<_>>();
            ([(CACHE_CONTROL, "private, max-age=60")], Json(keys)).into_response()
        }
        Err(e) => fail(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

/// One catalogue entry, as served by `GET /api/tracks`.
///
/// Absent facts are `null`, never omitted, so the JS can rely on every key being present.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApiTrack {
    /// Content hash with its prefix, e.g. "sha256:ab12...". The identity used everywhere.
    pub hash: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub track_number: Option<u32>,
    pub disc: Option<u32>,
    /// Beats per minute as a plain number (hundredths preserved), or null.
    pub bpm: Option<f32>,
    /// The key in every notation the console can show, or null.
    pub key: Option<ApiKey>,
    /// Energy level 1-10 as a plain number, or null.
    pub energy: Option<u8>,
    pub duration_secs: Option<u32>,
    /// When the track was added, as the library stores it (ISO 8601 / RFC 3339), or null.
    pub added: Option<String>,
    /// Where the browser gets the track's cover, or null when it has none: `/covers/<hex>`
    /// (cover store, ADR-042) when the library states the image's hash, else the legacy
    /// `/cover/<url-encoded track hash>` when it only knows the old path.
    pub cover_url: Option<String>,
    /// Where the browser gets the track's spectrum (ADR-054 §4.6): `/spectra/v1/<hex>` of its
    /// AudioHash, or null when the library has none. Whether the file is there is asked of
    /// `<spectrum_url>/meta` (404 when it is not).
    pub spectrum_url: Option<String>,
    /// The marks the track carries live: "liked" for the default mark, then named marks.
    pub marks: Vec<String>,
}

impl From<&TrackInfo> for ApiTrack {
    fn from(t: &TrackInfo) -> Self {
        Self {
            hash: t.content_hash.as_str().to_owned(),
            title: t.title.clone(),
            artist: t.artist.clone(),
            album: t.album.clone(),
            track_number: t.track_number,
            disc: t.disc_number,
            bpm: t.bpm.map(|b| b.as_f32()),
            key: t.key.map(ApiKey::from),
            energy: t.energy.map(|e| e.value()),
            duration_secs: t.duration.map(|d| d.value()),
            added: t.added.clone(),
            cover_url: cover_url(t),
            spectrum_url: t.audio_hash.as_ref().map(crate::spectra::spectrum_url_for),
            marks: t.marks.iter().map(Mark::to_string).collect(),
        }
    }
}

/// Where the browser gets the image `cover` names: the cover store's route (ADR-042). The one
/// rule for every cover the console shows, a track's or a recording's.
pub fn cover_url_for(cover: &cover_store::CoverHash) -> String {
    format!("/covers/{}", cover.hex())
}

/// The URL of `t`'s cover: the cover store's when the image hash is known, else the legacy
/// per-track route, else none. The one place the console picks between the two.
fn cover_url(t: &TrackInfo) -> Option<String> {
    match (&t.cover, &t.cover_art_path) {
        (Some(cover), _) => Some(cover_url_for(cover)),
        (None, Some(_)) => Some(format!(
            "/cover/{}",
            encode_segment(t.content_hash.as_str())
        )),
        (None, None) => None,
    }
}

/// `s` as one URL path segment: everything but unreserved characters percent-encoded.
fn encode_segment(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::bare_track as bare;
    use library_ipc_client::{Bpm, DurationSeconds};

    #[test]
    fn a_segment_keeps_unreserved_characters_and_encodes_the_rest() {
        assert_eq!(encode_segment("sha256:ab-_.~Z9"), "sha256%3Aab-_.~Z9");
        assert_eq!(encode_segment("a/b c"), "a%2Fb%20c");
    }

    fn keys(v: &serde_json::Value) -> Vec<String> {
        let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    }

    /// The JS contract (static/js/logic.js): exactly these keys, always all present.
    const KEYS: [&str; 14] = [
        "added",
        "album",
        "artist",
        "bpm",
        "cover_url",
        "disc",
        "duration_secs",
        "energy",
        "hash",
        "key",
        "marks",
        "spectrum_url",
        "title",
        "track_number",
    ];

    #[test]
    fn full_track_has_exactly_the_js_keys() {
        let mut t = bare("sha256:abc123");
        t.title = Some("Bloom".into());
        t.artist = Some("Carbon".into());
        t.album = Some("Twentythree".into());
        t.duration = Some(DurationSeconds::new(180));
        t.bpm = Some(Bpm::from_u32(128).unwrap());
        t.key = Some(Key::from_traditional("C Major").unwrap());
        t.cover_art_path = Some("cover-art/abc123.jpg".into());
        t.energy = Some(library_ipc_client::EnergyLevel::new(7).unwrap());
        t.track_number = Some(3);
        t.disc_number = Some(2);
        t.added = Some("2026-11-01T10:00:00+00:00".into());
        t.marks = vec![Mark::Default, "banger".parse().unwrap()];

        let json = serde_json::to_value(ApiTrack::from(&t)).unwrap();
        assert_eq!(keys(&json), KEYS);
        assert_eq!(json["hash"], "sha256:abc123");
        assert_eq!(json["title"], "Bloom");
        assert_eq!(json["track_number"], 3);
        assert_eq!(json["disc"], 2);
        assert_eq!(json["bpm"], 128.0);
        assert_eq!(json["energy"], 7);
        assert_eq!(json["duration_secs"], 180);
        assert_eq!(json["added"], "2026-11-01T10:00:00+00:00");
        assert_eq!(
            json["cover_url"], "/cover/sha256%3Aabc123",
            "a legacy cover is asked by the track hash, url-encoded"
        );
        assert_eq!(json["marks"], json!(["liked", "banger"]));
    }

    #[test]
    fn a_cover_hash_is_served_from_the_cover_store_even_beside_a_legacy_path() {
        let hex = "ab".repeat(32);
        let mut t = bare("sha256:abc123");
        t.cover = Some(format!("sha256:{hex}").parse().unwrap());
        let json = serde_json::to_value(ApiTrack::from(&t)).unwrap();
        assert_eq!(json["cover_url"], format!("/covers/{hex}"));

        t.cover_art_path = Some("cover-art/abc123.jpg".into());
        let json = serde_json::to_value(ApiTrack::from(&t)).unwrap();
        assert_eq!(json["cover_url"], format!("/covers/{hex}"));
    }

    #[test]
    fn a_spectrum_url_is_the_audio_hash_under_spectra_v1_and_null_without_one() {
        let hash = music_primitives::AudioHash::from_sha256_v1([0xab; 32]);
        let mut t = bare("sha256:abc123");
        let json = serde_json::to_value(ApiTrack::from(&t)).unwrap();
        assert!(json["spectrum_url"].is_null());

        t.audio_hash = Some(hash);
        let json = serde_json::to_value(ApiTrack::from(&t)).unwrap();
        assert_eq!(
            json["spectrum_url"],
            format!("/spectra/v1/{}", "ab".repeat(32))
        );
    }

    #[test]
    fn a_track_without_a_cover_has_a_null_cover_url() {
        let json = serde_json::to_value(ApiTrack::from(&bare("sha256:abc123"))).unwrap();
        assert!(json["cover_url"].is_null());
    }

    #[test]
    fn key_carries_all_three_notations() {
        let mut t = bare("sha256:abc123");
        t.key = Some(Key::from_traditional("A Minor").unwrap());
        let json = serde_json::to_value(ApiTrack::from(&t)).unwrap();
        assert_eq!(
            json["key"],
            json!({
                "musical": "A Minor",
                "camelot": "8A",
                "open_key": "1m",
            })
        );
    }

    #[test]
    fn minimal_track_keeps_every_key_as_null_or_false() {
        let json = serde_json::to_value(ApiTrack::from(&bare("sha256:dead"))).unwrap();
        assert_eq!(keys(&json), KEYS);
        for k in KEYS.iter().filter(|k| !["hash", "marks"].contains(k)) {
            assert!(json[*k].is_null(), "{k} should be null");
        }
        assert_eq!(json["marks"], json!([]));
    }

    #[test]
    fn query_takes_a_mark_and_rejects_a_bad_name() {
        let given = |mark: &str| {
            track_query_from(&SearchParams {
                mark: Some(mark.into()),
                ..Default::default()
            })
        };
        assert_eq!(
            given("banger").unwrap().mark,
            Some("banger".parse().unwrap())
        );
        assert_eq!(given("liked").unwrap().mark, Some(Mark::Default));
        assert_eq!(given(" ").unwrap().mark, None);
        assert!(given("a\u{200B}b").is_err());
        assert!(!given("banger").unwrap().is_empty());
    }

    #[test]
    fn query_takes_the_unanalysed_filter() {
        let given = |unanalysed: Option<bool>| {
            track_query_from(&SearchParams {
                unanalysed,
                ..Default::default()
            })
            .unwrap()
        };
        assert!(given(Some(true)).unanalysed);
        assert!(!given(Some(true)).is_empty());
        assert!(!given(Some(false)).unanalysed);
        assert!(!given(None).unanalysed);
        assert!(given(Some(false)).is_empty());
    }

    #[test]
    fn query_ignores_empty_params_and_rejects_bad_ones() {
        let q = track_query_from(&SearchParams {
            bpm: Some(String::new()),
            ..Default::default()
        })
        .unwrap();
        assert!(q.is_empty());

        let q = track_query_from(&SearchParams {
            bpm: Some("120..130".into()),
            key: Some("Am+-1".into()),
            added: Some(">2026-10-01".into()),
            ..Default::default()
        })
        .unwrap();
        assert!(q.bpm.is_some() && q.key.is_some() && q.added.is_some());

        for bad in [
            SearchParams {
                bpm: Some("fast".into()),
                ..Default::default()
            },
            SearchParams {
                key: Some("H#".into()),
                ..Default::default()
            },
            // The `~` suffix is gone from the key grammar: `+-1` already means the mixes-well set.
            SearchParams {
                key: Some("Am+-1~".into()),
                ..Default::default()
            },
            SearchParams {
                added: Some("whenever".into()),
                ..Default::default()
            },
        ] {
            assert!(track_query_from(&bad).is_err(), "{bad:?}");
        }
    }

    /// Every format the narrow bar sends (lanes M3): ranges with open ends as 0 or 999,
    /// traditional key notation with every reach `keyReach` writes, and `>date`.
    #[test]
    fn query_accepts_every_format_the_narrow_bar_sends() {
        let param = |bpm: Option<&str>, key: Option<&str>, added: Option<&str>| SearchParams {
            bpm: bpm.map(String::from),
            key: key.map(String::from),
            added: added.map(String::from),
            ..Default::default()
        };
        for bpm in ["120..130", "0..130", "120..999", "0..999"] {
            let q = track_query_from(&param(Some(bpm), None, None))
                .unwrap_or_else(|e| panic!("bpm {bpm}: {e}"));
            assert!(q.bpm.is_some(), "bpm {bpm}");
        }
        for note in [
            "C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
        ] {
            for mode in ["", "m"] {
                for suffix in [
                    "", "+-1", "+-1d", "+-2", "+-3", "+-2d", "+-3d", ",+7", "+-1,+7", "+-3d,+7",
                ] {
                    let key = format!("{note}{mode}{suffix}");
                    let q = track_query_from(&param(None, Some(&key), None))
                        .unwrap_or_else(|e| panic!("key {key}: {e}"));
                    assert!(q.key.is_some(), "key {key}");
                }
            }
        }
        let q = track_query_from(&param(None, None, Some(">2026-10-01"))).unwrap();
        assert!(q.added.is_some());
        for energy in ["7", "1..10", "5..8", "1..6", "6..10", "7+-2"] {
            let q = track_query_from(&SearchParams {
                energy: Some(energy.into()),
                ..Default::default()
            })
            .unwrap_or_else(|e| panic!("energy {energy}: {e}"));
            assert!(q.energy.is_some(), "energy {energy}");
        }
    }

    /// The golden strings `bpmParam` (logic.js) writes, shared with tests-js/logic.test.js:
    /// the server parses each to the query the fixture says (ADR-040 section 3).
    #[test]
    fn bpm_params_the_console_writes_parse_to_the_golden_queries() {
        let golden: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../tests-js/fixtures/bpm_params.json")).unwrap();
        assert!(!golden.is_empty());
        for case in golden {
            let param = case["param"].as_str().unwrap();
            let q = track_query_from(&SearchParams {
                bpm: Some(param.into()),
                ..Default::default()
            })
            .unwrap_or_else(|e| panic!("bpm {param}: {e}"));
            let want = &case["query"];
            let close = |got: f32, key: &str| {
                let w = want[key].as_f64().unwrap() as f32;
                assert!((got - w).abs() < 1e-3, "bpm {param}: {key} {got} != {w}");
            };
            match q.bpm.unwrap_or_else(|| panic!("bpm {param}: no query")) {
                library_search::NumericQuery::Tolerance { value, up, down } => {
                    close(value, "value");
                    close(up, "up");
                    close(down, "down");
                }
                library_search::NumericQuery::Exact(v) => close(v, "exact"),
                library_search::NumericQuery::Range(lo, hi) => {
                    close(lo, "lo");
                    close(hi, "hi");
                }
            }
        }
    }

    #[test]
    fn energy_out_of_range_or_garbage_is_rejected() {
        for bad in ["0", "11", "0..5", "5..11", "loud", "7.5"] {
            let r = track_query_from(&SearchParams {
                energy: Some(bad.into()),
                ..Default::default()
            });
            assert!(r.is_err(), "energy {bad}");
        }
    }

    // ---- handlers, against a fake gateway ----

    use crate::test_support::{
        body_json, library_ok, playback_ok, send_get, test_app, test_app_with, FakeGateway,
    };
    use gateway_client::{GatewayRequest, GatewayResponse, LibraryRequest, LibraryResponse};
    use library_ipc_client::{
        CanonicalHash, ContentHash, EntryError, PlaylistEntry, PlaylistName, PlaylistSnapshot,
        PlaylistVersion, ProtocolError,
    };
    use serde_json::json;

    #[tokio::test]
    async fn api_tracks_lists_everything_with_the_js_keys() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::ListTracks { limit: None },
            } => {
                let mut t = bare("sha256:a");
                t.title = Some("Bloom".into());
                library_ok(LibraryResponse::Tracks(vec![t, bare("sha256:b")]))
            }
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        let res = send_get(test_app_with(gw.addr()), "/api/tracks", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let json = body_json(res).await;
        let list = json.as_array().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(keys(&list[0]), KEYS);
        assert_eq!(list[0]["title"], "Bloom");
        assert_eq!(list[1]["hash"], "sha256:b");
    }

    #[tokio::test]
    async fn api_tracks_library_error_is_502() {
        // A gateway error other than its "library service unreachable" is a lasting fault: 502.
        let gw = FakeGateway::start(|_| GatewayResponse::Error {
            message: "down".into(),
        });
        let res = send_get(test_app_with(gw.addr()), "/api/tracks", None).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        assert!(body_json(res).await["error"]
            .as_str()
            .unwrap()
            .contains("down"));
    }

    #[tokio::test]
    async fn api_tracks_with_an_unreadable_library_answer_is_503() {
        let gw = FakeGateway::start_unreadable_when(|_| true, |_| playback_ok(None));
        let res = send_get(test_app_with(gw.addr()), "/api/tracks", None).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    /// A full canonical hash made of `c`.
    fn full(c: char) -> String {
        format!("sha256:{}", c.to_string().repeat(64))
    }

    fn track_entry(c: char) -> PlaylistEntry {
        PlaylistEntry::Track {
            hash: CanonicalHash::try_from(ContentHash::new(full(c))).unwrap(),
        }
    }

    fn unresolved_entry(token: &str) -> PlaylistEntry {
        PlaylistEntry::Unresolved {
            error: EntryError::Unknown {
                hash: ContentHash::new(token),
            },
        }
    }

    /// A library with `playlists`, each answered as `PlaylistEntries` the way the real one does;
    /// any other playlist is not found.
    fn playlist_gateway(playlists: Vec<(&'static str, Vec<PlaylistEntry>)>) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::PlaylistList,
            } => library_ok(LibraryResponse::PlaylistNames(
                playlists
                    .iter()
                    .map(|(name, _)| PlaylistName::new(name).unwrap())
                    .collect(),
            )),
            GatewayRequest::Library {
                request: LibraryRequest::PlaylistEntries { name },
            } => library_ok(match playlists.iter().find(|(n, _)| *n == name.as_str()) {
                Some((_, entries)) => LibraryResponse::PlaylistEntries(entries.clone()),
                None => LibraryResponse::Error(ProtocolError::PlaylistNotFound {
                    name: name.as_str().to_owned(),
                }),
            }),
            GatewayRequest::Library {
                request: LibraryRequest::PlaylistSnapshot { name },
            } => library_ok(match playlists.iter().find(|(n, _)| *n == name.as_str()) {
                Some((n, entries)) => LibraryResponse::PlaylistSnapshot(PlaylistSnapshot {
                    version: PlaylistVersion::of(n.as_bytes()),
                    entries: entries.clone(),
                }),
                None => LibraryResponse::Error(ProtocolError::PlaylistNotFound {
                    name: name.as_str().to_owned(),
                }),
            }),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    /// Short-ID lines arrive resolved: the page gets full hashes, in file order, duplicates kept,
    /// over one gateway connection (a list request, then one entries request per playlist).
    #[tokio::test]
    async fn api_playlists_serves_full_hashes_for_short_lines() {
        let gw = playlist_gateway(vec![
            (
                "warmup",
                vec![
                    track_entry('a'),
                    track_entry('b'),
                    track_entry('a'),
                    track_entry('c'),
                ],
            ),
            ("peak", vec![track_entry('c')]),
        ]);
        let res = send_get(test_app_with(gw.addr()), "/api/playlists", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!([
                {"name": "warmup", "hashes": [full('a'), full('b'), full('a'), full('c')],
                 "unavailable": 0},
                {"name": "peak", "hashes": [full('c')], "unavailable": 0},
            ])
        );
        assert_eq!(gw.requests().len(), 3);
    }

    #[tokio::test]
    async fn api_playlists_counts_unavailable_entries() {
        let gw = playlist_gateway(vec![(
            "set",
            vec![
                track_entry('a'),
                unresolved_entry("0badc0de"),
                unresolved_entry("deadbeef"),
                track_entry('b'),
            ],
        )]);
        let res = send_get(test_app_with(gw.addr()), "/api/playlists", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!([{"name": "set", "hashes": [full('a'), full('b')], "unavailable": 2}])
        );
    }

    #[tokio::test]
    async fn api_playlist_keeps_unavailable_rows_in_place_and_duplicates() {
        let gw = playlist_gateway(vec![(
            "set",
            vec![
                track_entry('a'),
                unresolved_entry("0badc0de"),
                track_entry('b'),
                track_entry('a'),
            ],
        )]);
        let res = send_get(test_app_with(gw.addr()), "/api/playlists/set", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!({
                "name": "set",
                "version": PlaylistVersion::of(b"set").as_str(),
                "entries": [
                    {"status": "Track", "hash": full('a')},
                    {"status": "Unresolved", "token": "0badc0de",
                     "reason": "unknown track 0badc0de", "reason_kind": "unknown"},
                    {"status": "Track", "hash": full('b')},
                    {"status": "Track", "hash": full('a')},
                ],
            })
        );
    }

    #[tokio::test]
    async fn api_playlist_says_why_a_purged_line_is_unavailable_as_a_tag() {
        let purged = PlaylistEntry::Unresolved {
            error: EntryError::Purged {
                hash: ContentHash::new(full('a')),
            },
        };
        let gw = playlist_gateway(vec![("set", vec![purged])]);
        let res = send_get(test_app_with(gw.addr()), "/api/playlists/set", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["entries"][0]["reason_kind"], "purged");
        assert!(body["entries"][0]["reason"]
            .as_str()
            .unwrap()
            .ends_with("was purged"));
    }

    #[tokio::test]
    async fn api_playlist_missing_is_404() {
        let gw = playlist_gateway(vec![("set", vec![track_entry('a')])]);
        let res = send_get(test_app_with(gw.addr()), "/api/playlists/nope", None).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert!(body_json(res).await["error"].is_string());
    }

    #[tokio::test]
    async fn api_playlist_from_a_library_that_refuses_is_502_and_never_falls_back() {
        // An old node does not know PlaylistSnapshot; there is no fallback to PlaylistEntries.
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::PlaylistSnapshot { .. },
            } => GatewayResponse::Error {
                message: "Invalid request: unknown variant `playlist_snapshot`".into(),
            },
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        let res = send_get(test_app_with(gw.addr()), "/api/playlists/set", None).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(gw.requests().len(), 1);
    }

    #[tokio::test]
    async fn api_playlist_with_an_invalid_name_is_400_without_calling_the_library() {
        let gw = FakeGateway::start(|_| playback_ok(None));
        let res = send_get(test_app_with(gw.addr()), "/api/playlists/bad%20name", None).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(body_json(res).await["error"].is_string());
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn api_playlist_without_a_gateway_is_503() {
        let res = send_get(test_app(), "/api/playlists/set", None).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn match_with_a_bad_param_is_400_without_calling_the_library() {
        let gw = FakeGateway::start(|_| playback_ok(None));
        for qs in ["bpm=fast", "key=H%23", "added=whenever", ""] {
            let res = send_get(
                test_app_with(gw.addr()),
                &format!("/api/tracks/match?{qs}"),
                None,
            )
            .await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{qs}");
            assert!(body_json(res).await["error"].is_string());
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn match_returns_the_hashes_the_library_found() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::Search { query },
            } if query.bpm.is_some() => library_ok(LibraryResponse::SearchResults(vec![
                bare("sha256:a"),
                bare("sha256:b"),
            ])),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        let res = send_get(
            test_app_with(gw.addr()),
            "/api/tracks/match?bpm=120..130",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await, json!(["sha256:a", "sha256:b"]));
    }

    #[tokio::test]
    async fn match_resolves_an_encoded_percent_bpm_tolerance() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::Search { query },
            } if matches!(
                query.bpm,
                Some(library_search::NumericQuery::Tolerance { value, up, down })
                    if value == 128.0 && up == 2.56 && down == 2.56
            ) =>
            {
                library_ok(LibraryResponse::SearchResults(vec![bare("sha256:a")]))
            }
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        let res = send_get(
            test_app_with(gw.addr()),
            "/api/tracks/match?bpm=128%2B-2%25",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await, json!(["sha256:a"]));
    }

    #[tokio::test]
    async fn match_forwards_the_energy_filter_and_rejects_a_bad_one() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::Search { query },
            } if query.energy.is_some() => {
                library_ok(LibraryResponse::SearchResults(vec![bare("sha256:calm")]))
            }
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        let res = send_get(
            test_app_with(gw.addr()),
            "/api/tracks/match?energy=5..8",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await, json!(["sha256:calm"]));

        let before = gw.requests().len();
        let res = send_get(
            test_app_with(gw.addr()),
            "/api/tracks/match?energy=11",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert_eq!(gw.requests().len(), before);
    }

    #[tokio::test]
    async fn keys_lists_the_24_filter_keys_in_every_notation() {
        let gw = FakeGateway::start(|other| GatewayResponse::Error {
            message: format!("unexpected {other:?}"),
        });
        let res = send_get(test_app_with(gw.addr()), "/api/keys", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let keys = body_json(res).await;
        let keys = keys.as_array().unwrap();
        assert_eq!(keys.len(), 24);
        assert!(keys.contains(&json!({
            "musical": "A# Minor",
            "camelot": "3A",
            "open_key": "8m",
            "note": "A#",
            "mode": "min",
        })));
    }

    #[tokio::test]
    async fn plain_keys_are_cached_for_a_day_without_included() {
        let res = send_get(test_app(), "/api/keys", None).await;
        assert_eq!(
            res.headers()[axum::http::header::CACHE_CONTROL],
            "public, max-age=86400"
        );
        let keys = body_json(res).await;
        assert!(keys
            .as_array()
            .unwrap()
            .iter()
            .all(|k| k.get("included").is_none()));
    }

    #[tokio::test]
    async fn keys_come_minor_row_then_major_row_by_camelot_number() {
        let res = send_get(test_app(), "/api/keys", None).await;
        let keys = body_json(res).await;
        let camelot: Vec<&str> = keys
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k["camelot"].as_str().unwrap())
            .collect();
        let expected: Vec<String> = ["A", "B"]
            .iter()
            .flat_map(|l| (1..=12).map(move |n| format!("{n}{l}")))
            .collect();
        assert_eq!(camelot, expected);
    }

    #[tokio::test]
    async fn keys_with_a_reach_mark_the_included_ones() {
        // Straight at 2 from 8A: 6A 7A 9A 10A 8B, and the centre.
        let res = send_get(test_app(), "/api/keys?reach=8A%2B-2", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let keys = body_json(res).await;
        let mut included: Vec<&str> = keys
            .as_array()
            .unwrap()
            .iter()
            .filter(|k| k["included"] == json!(true))
            .map(|k| k["camelot"].as_str().unwrap())
            .collect();
        included.sort();
        assert_eq!(included, ["10A", "6A", "7A", "8A", "8B", "9A"]);
        assert_eq!(keys.as_array().unwrap().len(), 24);
        assert!(keys
            .as_array()
            .unwrap()
            .iter()
            .all(|k| k["included"].is_boolean()));
    }

    async fn included_keys(uri: &str) -> Vec<String> {
        let res = send_get(test_app(), uri, None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let mut included: Vec<String> = body_json(res)
            .await
            .as_array()
            .unwrap()
            .iter()
            .filter(|k| k["included"] == json!(true))
            .map(|k| k["camelot"].as_str().unwrap().to_owned())
            .collect();
        included.sort();
        included
    }

    #[tokio::test]
    async fn keys_with_an_all_query_mark_only_the_keys_that_mix_with_every_term() {
        // 8A+-1 is 7A 8A 9A 8B, 9A+-1 is 8A 9A 10A 9B: both is 8A and 9A. This is what the
        // sheet asks for with the resolved key of two neighbours.
        assert_eq!(
            included_keys("/api/keys?reach=8A%2B-1%269A%2B-1").await,
            ["8A", "9A"]
        );
    }

    #[tokio::test]
    async fn keys_with_a_jump_only_reach_mark_the_centre_and_the_jump_alone() {
        // `,+7` with no steps (what "+-0,+7" resolves to): 8A and the key seven steps up, 3A.
        for uri in [
            "/api/keys?reach=8A%2C%2B7",
            "/api/keys?reach=8A%2B-0%2C%2B7",
        ] {
            assert_eq!(included_keys(uri).await, ["3A", "8A"], "{uri}");
        }
    }

    #[tokio::test]
    async fn keys_with_a_reach_are_not_cached_for_a_day() {
        let res = send_get(test_app(), "/api/keys?reach=8A%2B-2", None).await;
        assert_ne!(
            res.headers()[axum::http::header::CACHE_CONTROL],
            "public, max-age=86400"
        );
    }

    #[tokio::test]
    async fn keys_ignore_the_version_param() {
        let res = send_get(test_app(), "/api/keys?v=wheel", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers()[axum::http::header::CACHE_CONTROL],
            "public, max-age=86400"
        );
    }

    #[tokio::test]
    async fn keys_with_a_bad_reach_is_400_with_the_parse_error() {
        let res = send_get(test_app(), "/api/keys?reach=8A%2B-2x", None).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(body_json(res).await["error"]
            .as_str()
            .unwrap()
            .contains("invalid key query"));
    }

    #[tokio::test]
    async fn match_with_only_q_succeeds_and_returns_the_hash() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::Search { query },
            } if query.any_text.is_some() && query.bpm.is_none() => {
                library_ok(LibraryResponse::SearchResults(vec![bare("sha256:cbl")]))
            }
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        let res = send_get(test_app_with(gw.addr()), "/api/tracks/match?q=CBL", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await, json!(["sha256:cbl"]));
    }

    /// The JSON of the string query for `text`, for comparing what the console forwarded.
    fn string_query_json(text: &str) -> serde_json::Value {
        serde_json::to_value(library_search::parse_string_query(text)).unwrap()
    }

    /// The queries of every PlaylistSearch the fake library received, as JSON.
    fn forwarded_playlist_queries(gw: &FakeGateway) -> Vec<serde_json::Value> {
        gw.requests()
            .into_iter()
            .filter_map(|req| match req {
                GatewayRequest::Library {
                    request: LibraryRequest::PlaylistSearch { query },
                } => Some(serde_json::to_value(query).unwrap()),
                _ => None,
            })
            .collect()
    }

    /// A library with two tracks (a: CBL by text only, b: passes the filters) for `/api/library/match`.
    fn library_match_gateway() -> FakeGateway {
        FakeGateway::start(|req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::Search { query },
            } => library_ok(LibraryResponse::SearchResults(
                match (query.any_text.is_some(), query.bpm.is_some()) {
                    (true, true) => vec![bare("sha256:both")],
                    (true, false) => vec![bare("sha256:both"), bare("sha256:text")],
                    (false, true) => vec![bare("sha256:both"), bare("sha256:tempo")],
                    (false, false) => vec![],
                },
            )),
            GatewayRequest::Library {
                request: LibraryRequest::PlaylistSearch { .. },
            } => library_ok(LibraryResponse::PlaylistNames(vec![PlaylistName::new(
                "Carbon-Based-Lifeforms",
            )
            .unwrap()])),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    #[tokio::test]
    async fn library_match_with_text_and_filters_asks_three_things_on_one_connection() {
        let gw = library_match_gateway();
        let res = send_get(
            test_app_with(gw.addr()),
            "/api/library/match?q=CBL&bpm=120..130",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            body_json(res).await,
            json!({
                "tracks": ["sha256:both"],
                "filter_tracks": ["sha256:both", "sha256:tempo"],
                "playlists": ["Carbon-Based-Lifeforms"],
            })
        );
        assert_eq!(gw.requests().len(), 3);
        assert_eq!(forwarded_playlist_queries(&gw), [string_query_json("CBL")]);
    }

    #[tokio::test]
    async fn library_match_with_text_only_has_no_filter_tracks() {
        let gw = library_match_gateway();
        let res = send_get(test_app_with(gw.addr()), "/api/library/match?q=CBL", None).await;
        assert_eq!(
            body_json(res).await,
            json!({
                "tracks": ["sha256:both", "sha256:text"],
                "filter_tracks": null,
                "playlists": ["Carbon-Based-Lifeforms"],
            })
        );
        assert_eq!(gw.requests().len(), 2);
    }

    #[tokio::test]
    async fn library_match_with_filters_only_skips_playlists() {
        let gw = library_match_gateway();
        let res = send_get(
            test_app_with(gw.addr()),
            "/api/library/match?bpm=120..130",
            None,
        )
        .await;
        assert_eq!(
            body_json(res).await,
            json!({
                "tracks": ["sha256:both", "sha256:tempo"],
                "filter_tracks": null,
                "playlists": null,
            })
        );
        assert_eq!(gw.requests().len(), 1);
    }

    #[tokio::test]
    async fn library_match_blank_q_counts_as_absent() {
        let gw = library_match_gateway();
        // Blank text with a filter is a filters-only lookup.
        let res = send_get(
            test_app_with(gw.addr()),
            "/api/library/match?q=%20&bpm=120..130",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert!(body["filter_tracks"].is_null() && body["playlists"].is_null());
        // Blank text alone, or nothing, is a 400 that never reaches the library.
        let before = gw.requests().len();
        for qs in ["q=%20", ""] {
            let res = send_get(
                test_app_with(gw.addr()),
                &format!("/api/library/match?{qs}"),
                None,
            )
            .await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{qs}");
        }
        assert_eq!(gw.requests().len(), before);
    }

    #[tokio::test]
    async fn library_match_bad_filter_is_400_and_library_error_is_502() {
        let gw = library_match_gateway();
        let res = send_get(
            test_app_with(gw.addr()),
            "/api/library/match?bpm=fast",
            None,
        )
        .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(gw.requests().is_empty());

        let down = FakeGateway::start(|_| GatewayResponse::Error {
            message: "down".into(),
        });
        let res = send_get(test_app_with(down.addr()), "/api/library/match?q=CBL", None).await;
        assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    }

    /// The console forwards the trimmed text as the library's own string query. Matching is the
    /// library's (tested in library_service), so nothing about matching rules is asserted here.
    #[tokio::test]
    async fn library_match_forwards_the_trimmed_text_as_a_playlist_search() {
        let gw = library_match_gateway();
        send_get(
            test_app_with(gw.addr()),
            "/api/library/match?q=%20CBL%20",
            None,
        )
        .await;
        assert_eq!(forwarded_playlist_queries(&gw), [string_query_json("CBL")]);
    }

    #[test]
    fn blank_text_params_count_as_absent() {
        for blank in ["", " ", "  \t"] {
            let q = track_query_from(&SearchParams {
                q: Some(blank.into()),
                artist: Some(blank.into()),
                bpm: Some(blank.into()),
                ..Default::default()
            })
            .unwrap();
            assert!(q.is_empty(), "{blank:?}");
        }
    }

    #[tokio::test]
    async fn tracks_match_with_blank_q_is_400() {
        let gw = FakeGateway::start(|_| playback_ok(None));
        let res = send_get(test_app_with(gw.addr()), "/api/tracks/match?q=%20", None).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(gw.requests().is_empty());
    }

    // ---- relative filters: `near` and `resolved` (ADR-062 section 3.6) ----

    /// A neighbour track: `bpm_h` in hundredths, `key` in traditional notation.
    fn neighbour(
        hash: &str,
        bpm_h: Option<u32>,
        key: Option<&str>,
    ) -> library_ipc_client::TrackInfo {
        let mut t = bare(hash);
        t.bpm = bpm_h.map(|h| Bpm::try_from(h).unwrap());
        t.key = key.map(|k| Key::from_traditional(k).unwrap());
        t
    }

    /// A library knowing `known`: GetTrack answers them (an unknown hash is `TrackNotFound`),
    /// ListTracks lists them, and a Search finds one track named after the query it was sent, so
    /// two requests find the same tracks exactly when they forward the same query.
    fn near_gateway(known: Vec<library_ipc_client::TrackInfo>) -> FakeGateway {
        FakeGateway::start(move |req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::GetTrack { hash },
            } => library_ok(match known.iter().find(|t| t.content_hash == *hash) {
                Some(t) => LibraryResponse::Track(Box::new(t.clone())),
                None => LibraryResponse::Error(ProtocolError::TrackNotFound {
                    hash: hash.as_str().to_owned(),
                }),
            }),
            GatewayRequest::Library {
                request: LibraryRequest::ListTracks { .. },
            } => library_ok(LibraryResponse::Tracks(known.clone())),
            GatewayRequest::Library {
                request: LibraryRequest::Search { query },
            } => library_ok(LibraryResponse::SearchResults(vec![bare(&format!(
                "found:{}",
                serde_json::to_string(query).unwrap()
            ))])),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        })
    }

    /// 126.00 BPM in 8A, 127.01 BPM in 9A, and a track with neither.
    fn near_library() -> FakeGateway {
        near_gateway(vec![
            neighbour("sha256:a", Some(12600), Some("A Minor")),
            neighbour("sha256:b", Some(12701), Some("E Minor")),
            neighbour("sha256:bare", None, None),
        ])
    }

    async fn match_json(gw: &FakeGateway, qs: &str) -> (StatusCode, serde_json::Value) {
        let res = send_get(
            test_app_with(gw.addr()),
            &format!("/api/library/match?{qs}"),
            None,
        )
        .await;
        (res.status(), body_json(res).await)
    }

    fn get_tracks(gw: &FakeGateway) -> usize {
        gw.requests()
            .iter()
            .filter(|r| {
                matches!(
                    r,
                    GatewayRequest::Library {
                        request: LibraryRequest::GetTrack { .. }
                    }
                )
            })
            .count()
    }

    #[tokio::test]
    async fn near_with_two_neighbours_resolves_the_midpoint_window_and_both_keys() {
        let gw = near_library();
        let (status, body) = match_json(&gw, "bpm=%2B-5&key=%2B-1&near=sha256:a,sha256:b").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["resolved"],
            json!({"bpm": "126.505+-5", "key": "8A+-1&9A+-1", "dropped": []})
        );
        assert_eq!(body["tracks"].as_array().unwrap().len(), 1);
        assert_eq!(get_tracks(&gw), 2);
    }

    #[tokio::test]
    async fn near_with_one_neighbour_centres_on_it() {
        let gw = near_library();
        let (status, body) = match_json(&gw, "bpm=%2B-2%25&key=%2B-1&near=sha256:a").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["resolved"],
            json!({"bpm": "126+-2.52", "key": "8A+-1", "dropped": []})
        );
    }

    #[tokio::test]
    async fn an_empty_near_drops_every_relative_dimension_and_lists_everything() {
        let gw = near_library();
        let (status, body) = match_json(&gw, "bpm=%2B-5&key=%2B-1&near=").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["resolved"],
            json!({
                "bpm": null,
                "key": null,
                "dropped": [
                    {"dimension": "bpm", "reason": "no_reference_tracks", "track": null},
                    {"dimension": "key", "reason": "no_reference_tracks", "track": null},
                ],
            })
        );
        // A dropped dimension does not filter: nothing narrows, so every track is a match, and
        // the answer says so instead of listing the library.
        assert_eq!(body["everything"], json!(true));
        assert_eq!(body["tracks"], json!(null));
        assert_eq!(get_tracks(&gw), 0);
        assert!(gw.requests().iter().all(|r| !matches!(
            r,
            GatewayRequest::Library {
                request: LibraryRequest::ListTracks { .. } | LibraryRequest::Search { .. }
            }
        )));
    }

    #[tokio::test]
    async fn everything_is_only_said_when_it_is_true() {
        let gw = near_library();
        let (_, body) = match_json(&gw, "bpm=%2B-5&near=sha256:a").await;
        assert!(body.get("everything").is_none());
        assert!(body["tracks"].is_array());
    }

    #[tokio::test]
    async fn text_with_every_relative_dimension_dropped_still_searches_the_text() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::Search { query },
            } if query.any_text.is_some() && query.bpm.is_none() && query.key.is_none() => {
                library_ok(LibraryResponse::SearchResults(vec![bare("sha256:text")]))
            }
            GatewayRequest::Library {
                request: LibraryRequest::PlaylistSearch { .. },
            } => library_ok(LibraryResponse::PlaylistNames(vec![])),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        let (status, body) = match_json(&gw, "q=x&bpm=%2B-5&key=%2B-1&near=").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["tracks"], json!(["sha256:text"]));
        assert!(body.get("everything").is_none());
        assert_eq!(body["filter_tracks"], json!(null));
        assert_eq!(body["resolved"]["dropped"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn an_unresolved_neighbour_counts_as_neither_and_is_not_read() {
        // A purged track still has facts; an unresolved playlist line must not lend them.
        let gw = near_library();
        let (status, body) =
            match_json(&gw, "bpm=%2B-5&key=%2B-1&near=sha256:a,unresolved:sha256:b").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["resolved"],
            json!({
                "bpm": null,
                "key": null,
                "dropped": [
                    {"dimension": "bpm", "reason": "no_bpm", "track": "unresolved:sha256:b"},
                    {"dimension": "key", "reason": "no_key", "track": "unresolved:sha256:b"},
                ],
            })
        );
        assert_eq!(get_tracks(&gw), 1, "only the resolved neighbour is read");
    }

    #[tokio::test]
    async fn a_plus_minus_sign_is_a_relative_prefix_like_the_server_grammar_has_it() {
        let gw = near_library();
        let (status, body) = match_json(&gw, "key=%C2%B11&near=sha256:a").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["resolved"]["key"], "8A+-1");
        let (status, _) = match_json(&gw, "key=%C2%B11").await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "relative, so it needs near"
        );
    }

    #[tokio::test]
    async fn a_relative_filter_without_near_is_400_and_never_reaches_the_library() {
        let gw = near_library();
        for qs in [
            "bpm=%2B-5",
            "key=%2B-1",
            "bpm=-5&key=%2B-1",
            "q=x&bpm=%2B-5",
        ] {
            let (status, body) = match_json(&gw, qs).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{qs}");
            assert!(body["error"].as_str().unwrap().contains("near"), "{qs}");
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn more_than_two_near_hashes_or_a_blank_one_is_400() {
        let gw = near_library();
        for qs in [
            "bpm=%2B-5&near=sha256:a,sha256:b,sha256:bare",
            "bpm=%2B-5&near=sha256:a,,sha256:b",
            "bpm=%2B-5&near=sha256:a,",
        ] {
            let (status, body) = match_json(&gw, qs).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{qs}");
            assert!(body["error"].is_string(), "{qs}");
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn a_bad_centreless_value_is_400() {
        let gw = near_library();
        for qs in [
            "bpm=%2B-x&near=",
            "key=%2B-1%25&near=",
            "key=%2B-1%26%2B-1&near=",
        ] {
            let (status, _) = match_json(&gw, qs).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{qs}");
        }
        assert!(gw.requests().is_empty());
    }

    #[tokio::test]
    async fn an_unknown_neighbour_counts_as_one_with_neither_and_is_reported() {
        let gw = near_library();
        let (status, body) = match_json(&gw, "bpm=%2B-5&key=%2B-1&near=sha256:a,sha256:nope").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["resolved"],
            json!({
                "bpm": null,
                "key": null,
                "dropped": [
                    {"dimension": "bpm", "reason": "no_bpm", "track": "sha256:nope"},
                    {"dimension": "key", "reason": "no_key", "track": "sha256:nope"},
                ],
            })
        );
    }

    #[tokio::test]
    async fn a_neighbour_lacking_one_value_drops_only_that_dimension() {
        let gw = near_library();
        let (_, body) = match_json(&gw, "bpm=%2B-5&key=%2B-1&near=sha256:bare").await;
        assert_eq!(body["resolved"]["bpm"], json!(null));
        assert_eq!(
            body["resolved"]["dropped"][0],
            json!({"dimension": "bpm", "reason": "no_bpm", "track": "sha256:bare"})
        );
    }

    #[tokio::test]
    async fn a_failing_neighbour_read_is_an_error_never_a_200() {
        let gw = FakeGateway::start(|_| {
            library_ok(LibraryResponse::Error(ProtocolError::Internal {
                message: "disk".into(),
            }))
        });
        let (status, body) = match_json(&gw, "bpm=%2B-5&near=sha256:a").await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(body["error"].is_string());
    }

    #[tokio::test]
    async fn near_beside_only_absolute_filters_resolves_to_nothing_and_reads_nothing() {
        let gw = near_library();
        let (status, body) = match_json(&gw, "bpm=120..130&near=sha256:a").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["resolved"],
            json!({"bpm": null, "key": null, "dropped": []})
        );
        assert_eq!(get_tracks(&gw), 0);
    }

    #[tokio::test]
    async fn without_near_there_is_no_resolved() {
        let gw = near_library();
        let (_, body) = match_json(&gw, "bpm=120..130").await;
        assert!(body.get("resolved").is_none());
    }

    #[tokio::test]
    async fn a_resolved_search_returns_what_the_equivalent_absolute_query_does() {
        let gw = near_library();
        let (_, relative) = match_json(&gw, "bpm=%2B-5&key=%2B-1&near=sha256:a,sha256:b").await;
        let absolute_qs = format!("bpm={}&key={}", "126.505%2B-5", "8A%2B-1%269A%2B-1");
        let (status, absolute) = match_json(&gw, &absolute_qs).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(relative["tracks"], absolute["tracks"]);
        // The absolute form is the one the relative one is sent to the library as.
        let searches: Vec<_> = gw
            .requests()
            .into_iter()
            .filter_map(|r| match r {
                GatewayRequest::Library {
                    request: LibraryRequest::Search { query },
                } => Some(serde_json::to_value(query).unwrap()),
                _ => None,
            })
            .collect();
        assert_eq!(searches.len(), 2);
        assert_eq!(searches[0], searches[1]);
    }

    #[tokio::test]
    async fn a_relative_text_search_still_filters_the_playlists_and_text() {
        let gw = FakeGateway::start(|req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::GetTrack { hash },
            } => library_ok(LibraryResponse::Track(Box::new(neighbour(
                hash.as_str(),
                Some(12800),
                None,
            )))),
            GatewayRequest::Library {
                request: LibraryRequest::Search { query },
            } => library_ok(LibraryResponse::SearchResults(
                match (query.any_text.is_some(), query.bpm.is_some()) {
                    (true, true) => vec![bare("sha256:both")],
                    (false, true) => vec![bare("sha256:both"), bare("sha256:tempo")],
                    _ => vec![],
                },
            )),
            GatewayRequest::Library {
                request: LibraryRequest::PlaylistSearch { .. },
            } => library_ok(LibraryResponse::PlaylistNames(vec![])),
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        let (status, body) = match_json(&gw, "q=x&bpm=%2B-5&near=sha256:a").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["tracks"], json!(["sha256:both"]));
        assert_eq!(
            body["filter_tracks"],
            json!(["sha256:both", "sha256:tempo"])
        );
        assert_eq!(body["resolved"]["bpm"], "128+-5");
    }

    /// The `resolved` answers the browser's chip tests read (tests-js/fixtures/resolved_responses.json)
    /// are what this server can say: the shape of `ApiResolved`, windows and key queries the
    /// grammar reads, and only the reasons it gives.
    #[test]
    fn the_resolved_fixture_the_browser_reads_is_what_the_server_can_say() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../tests-js/fixtures/resolved_responses.json"
        ))
        .unwrap();
        let mut resolved_seen = 0;
        for case in cases {
            let resolved = &case["resolved"];
            if resolved.is_null() {
                continue; // before the answer
            }
            resolved_seen += 1;
            assert_eq!(
                keys(resolved),
                ["bpm", "dropped", "key"],
                "{}",
                case["name"]
            );
            if let Some(bpm) = resolved["bpm"].as_str() {
                library_search::parse_bpm_query(bpm).unwrap_or_else(|e| panic!("{bpm}: {e}"));
            }
            if let Some(key) = resolved["key"].as_str() {
                library_search::parse_key_query(key).unwrap_or_else(|e| panic!("{key}: {e}"));
            }
            for d in resolved["dropped"].as_array().unwrap() {
                assert_eq!(keys(d), ["dimension", "reason", "track"], "{d}");
                assert!(["bpm", "key"].contains(&d["dimension"].as_str().unwrap()));
                assert!(["no_bpm", "no_key", "no_reference_tracks"]
                    .contains(&d["reason"].as_str().unwrap()));
            }
        }
        assert!(resolved_seen > 5);
    }

    #[tokio::test]
    async fn root_is_the_shell_and_classic_redirects_to_it() {
        let res = send_get(test_app(), "/", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = crate::test_support::body_text(res).await;
        assert!(body.contains("<title>MDMA Player</title>"));

        let res = send_get(test_app(), "/classic", None).await;
        assert_eq!(res.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(res.headers().get("location").unwrap(), "/");
    }
}
