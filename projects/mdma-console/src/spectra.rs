//! The spectrum routes (ADR-054 §4.6): a track's fine spectrum, read in-process from the
//! spectrum store under the music dir (the cover route's pattern, ADR-042).
//!
//! - `GET <BASE>/<hex>/meta`: what the browser needs to ask for tiles ([`Meta`]).
//! - `GET <BASE>/<hex>/<level>/<tile>`: `Spectrum::tile`, entry-major bytes.
//!
//! `<hex>` is the 64 lowercase hex digits of the track's AudioHash. Both answers are immutable
//! (the URL holds the AudioHash and the file version). A malformed hex, level or tile is a 400;
//! no file (or one that is not a valid version-1 file) and a tile past the end are a 404; a
//! failing disk is a 500 (logged, with a generic body). Never an error with 200.
//!
//! **Cache.** A file is about 1.6 MB and a view asks for several tiles of it, so the decoded
//! level 0 of the last [`CACHE_CAPACITY`] spectra used is kept in memory ([`Cache`], in
//! `AppState`). Every request first checks the file's header, length and identity
//! ([`SpectrumStore::check_stamped`], which reads no entries); a kept spectrum is used only
//! while the stamp is still the one it was decoded from, and one whose file went away or
//! turned invalid is dropped. Levels are not memoised: a tile of level `k` is made per request
//! from up to `4096 * 2^k` level-0 entries (bounded by the track), as the ADR says.

use crate::immutable::immutable;
use crate::AppState;
use axum::extract::{Path, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use music_primitives::AudioHash;
use serde::Serialize;
use spectrum_store::{FileStamp, Lookup, SpectrumStore, StoreError};
use std::sync::{Arc, Mutex, MutexGuard};
use waveform::spectrum::{
    Level, Spectrum, SpectrumInfo, BAND_COUNT, ENTRY_BYTES, MAX_LEVEL, TILE_ENTRIES, VERSION,
};
use waveform::PER_SECOND;

/// The base of every spectrum URL: `<BASE>/<hex>`. The one place that says it; the routes and
/// the track's `spectrum_url` are built from it.
pub const BASE: &str = "/spectra/v1";

const _: () = assert!(VERSION == 1, "bump BASE with the spectrum format");

/// The base URL of the spectrum of the audio `hash` names: `<BASE>/<hex>`, to which `/meta` and
/// `/<level>/<tile>` are added.
pub fn spectrum_url_for(hash: &AudioHash) -> String {
    format!("{BASE}/{}", hash.hex())
}

/// How many decoded spectra are kept (about 1.6 MB each for a 6-minute track).
const CACHE_CAPACITY: usize = 4;

struct Kept {
    hash: AudioHash,
    info: SpectrumInfo,
    stamp: FileStamp,
    spectrum: Arc<Spectrum>,
}

/// The decoded spectra read lately, the least recently used first.
#[derive(Default)]
pub struct Cache {
    kept: Mutex<Vec<Kept>>,
}

impl Cache {
    fn kept(&self) -> MutexGuard<'_, Vec<Kept>> {
        self.kept
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The valid spectrum held under `hash`: the kept one while the file is what it was
    /// decoded from, else read and kept. Blocking.
    fn load(
        &self,
        store: &SpectrumStore,
        hash: &AudioHash,
    ) -> Result<Option<Arc<Spectrum>>, StoreError> {
        let (info, stamp) = match store.check_stamped(hash)? {
            Lookup::Found(found) => found,
            Lookup::Absent(_) => {
                self.kept().retain(|k| &k.hash != hash);
                return Ok(None);
            }
        };
        {
            let mut kept = self.kept();
            if let Some(at) = kept
                .iter()
                .position(|k| &k.hash == hash && k.info == info && k.stamp == stamp)
            {
                let hit = kept.remove(at);
                let spectrum = Arc::clone(&hit.spectrum);
                kept.push(hit);
                return Ok(Some(spectrum));
            }
        }
        let Some(spectrum) = store.open(hash)?.found() else {
            return Ok(None);
        };
        let spectrum = Arc::new(spectrum);
        let mut kept = self.kept();
        kept.retain(|k| &k.hash != hash);
        kept.push(Kept {
            hash: hash.clone(),
            info,
            stamp,
            spectrum: Arc::clone(&spectrum),
        });
        if kept.len() > CACHE_CAPACITY {
            kept.remove(0);
        }
        Ok(Some(spectrum))
    }
}

/// What `GET <BASE>/<hex>/meta` says.
#[derive(Debug, Serialize, PartialEq)]
pub struct Meta {
    /// The file format version (also in the URL).
    pub version: u8,
    /// Entries a second at level 0.
    pub per_second: u32,
    pub sample_rate: u32,
    /// Frames of the track, after the gapless trim.
    pub frames: u64,
    /// Entries at level 0.
    pub entries: usize,
    /// Entries in a full tile, at every level.
    pub tile_entries: usize,
    /// Bytes of an entry: the peak, then one code per band.
    pub entry_bytes: usize,
    pub bands: usize,
    /// Levels 0 to 8, finest first.
    pub levels: Vec<LevelMeta>,
}

#[derive(Debug, Serialize, PartialEq)]
pub struct LevelMeta {
    pub level: u8,
    /// Entries a second at this level: `150 / 2^level`.
    pub per_second: f64,
    pub entries: usize,
    /// Tiles to ask for: `0..tiles`.
    pub tiles: usize,
}

impl Meta {
    fn of(spectrum: &Spectrum) -> Self {
        let levels = (0..=MAX_LEVEL)
            .filter_map(|n| Level::new(n).ok())
            .map(|level| LevelMeta {
                level: level.get(),
                per_second: f64::from(PER_SECOND) / level.group() as f64,
                entries: spectrum.level_len(level),
                tiles: spectrum.tile_count(level),
            })
            .collect();
        Self {
            version: VERSION,
            per_second: PER_SECOND,
            sample_rate: spectrum.sample_rate().get(),
            frames: spectrum.frames(),
            entries: spectrum.len(),
            tile_entries: TILE_ENTRIES,
            entry_bytes: ENTRY_BYTES,
            bands: BAND_COUNT,
            levels,
        }
    }
}

/// The spectrum under the hex of the URL, or the status and text that say why not.
async fn spectrum_of(
    state: &Arc<AppState>,
    hex: &str,
) -> Result<Arc<Spectrum>, (StatusCode, &'static str)> {
    let Ok(hash) = AudioHash::from_hex(hex) else {
        return Err((StatusCode::BAD_REQUEST, "Not an audio hash"));
    };
    let store = SpectrumStore::under_music(&state.music_root);
    let state = Arc::clone(state);
    match tokio::task::spawn_blocking(move || state.spectra.load(&store, &hash)).await {
        Ok(Ok(Some(spectrum))) => Ok(spectrum),
        Ok(Ok(None)) => Err((StatusCode::NOT_FOUND, "Spectrum not found")),
        Ok(Err(e)) => {
            tracing::error!(error = %e, "spectrum store");
            Err((StatusCode::INTERNAL_SERVER_ERROR, "Spectrum store error"))
        }
        Err(e) => {
            tracing::error!(error = %e, "spectrum read task");
            Err((StatusCode::INTERNAL_SERVER_ERROR, "Spectrum store error"))
        }
    }
}

/// An error answer. A 404 is never cached (`no-store`, like `assets::not_found`): the spectrum may be
/// computed later, and the browser must ask again then. Other errors carry no cache header.
fn refused(status: StatusCode, text: impl Into<String>) -> Response {
    let mut res = (status, text.into()).into_response();
    if status == StatusCode::NOT_FOUND {
        res.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    res
}

/// `GET <BASE>/:hex/meta`
pub async fn spectrum_meta(
    State(state): State<Arc<AppState>>,
    Path(hex): Path<String>,
) -> Response {
    match spectrum_of(&state, &hex).await {
        Ok(spectrum) => immutable(axum::Json(Meta::of(&spectrum)).into_response()),
        Err((status, text)) => refused(status, text),
    }
}

/// `GET <BASE>/:hex/:level/:tile`
pub async fn spectrum_tile(
    State(state): State<Arc<AppState>>,
    Path((hex, level, tile)): Path<(String, String, String)>,
) -> Response {
    let Some(level) = level.parse().ok().and_then(|n| Level::new(n).ok()) else {
        return (StatusCode::BAD_REQUEST, "Not a level (0 to 8)").into_response();
    };
    let Ok(tile) = tile.parse::<usize>() else {
        return (StatusCode::BAD_REQUEST, "Not a tile number").into_response();
    };
    let spectrum = match spectrum_of(&state, &hex).await {
        Ok(spectrum) => spectrum,
        Err((status, text)) => return refused(status, text),
    };
    match spectrum.tile(level, tile) {
        Ok(bytes) => {
            let mut res = bytes.into_response();
            res.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            );
            immutable(res)
        }
        Err(e) => refused(StatusCode::NOT_FOUND, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{body_text, send_get, test_app_in};
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use waveform::spectrum::spectrum;
    use waveform::{Channels, SampleRate};

    fn hash(byte: u8) -> AudioHash {
        AudioHash::from_sha256_v1([byte; 32])
    }

    /// A real spectrum of `entries / 150` seconds of a tone at 44.1 kHz.
    fn tone_of(entries: usize, amplitude: f32) -> Spectrum {
        let samples: Vec<f32> = (0..entries * 294)
            .map(|i| (i as f32 * 0.05).sin() * amplitude)
            .collect();
        spectrum(
            &samples,
            Channels::new(1).unwrap(),
            SampleRate::new(44_100).unwrap(),
        )
    }

    fn tone(entries: usize) -> Spectrum {
        tone_of(entries, 0.5)
    }

    fn put(music: &std::path::Path, byte: u8, spectrum: &Spectrum) -> String {
        SpectrumStore::under_music(music)
            .put(&hash(byte), spectrum)
            .unwrap();
        hash(byte).hex().to_owned()
    }

    async fn bytes(res: axum::response::Response) -> Vec<u8> {
        axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    #[test]
    fn the_url_of_a_spectrum_is_the_base_and_the_hex() {
        assert_eq!(BASE, "/spectra/v1");
        assert_eq!(
            spectrum_url_for(&hash(0xab)),
            format!("/spectra/v1/{}", "ab".repeat(32))
        );
    }

    #[tokio::test]
    async fn a_tile_is_what_the_spectrum_makes_of_it_with_an_immutable_cache() {
        let music = tempfile::tempdir().unwrap();
        let s = tone(30);
        let hex = put(music.path(), 1, &s);
        for level in [0u8, 3, 8] {
            let res = send_get(
                test_app_in(music.path()),
                &format!("/spectra/v1/{hex}/{level}/0"),
                None,
            )
            .await;
            assert_eq!(res.status(), StatusCode::OK, "level {level}");
            assert_eq!(
                res.headers()[header::CONTENT_TYPE],
                "application/octet-stream"
            );
            assert_eq!(
                res.headers()[header::CACHE_CONTROL],
                "public, max-age=31536000, immutable"
            );
            assert_eq!(
                bytes(res).await,
                s.tile(Level::new(level).unwrap(), 0).unwrap(),
                "level {level}"
            );
        }
    }

    #[tokio::test]
    async fn the_meta_says_what_to_ask_for_with_an_immutable_cache() {
        let music = tempfile::tempdir().unwrap();
        let s = tone(30);
        let hex = put(music.path(), 2, &s);

        let res = send_get(
            test_app_in(music.path()),
            &format!("/spectra/v1/{hex}/meta"),
            None,
        )
        .await;

        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers()[header::CACHE_CONTROL],
            "public, max-age=31536000, immutable"
        );
        let body: serde_json::Value = serde_json::from_slice(&bytes(res).await).unwrap();
        assert_eq!(body["version"], 1);
        assert_eq!(body["per_second"], 150);
        assert_eq!(body["sample_rate"], 44_100);
        assert_eq!(body["frames"], s.frames());
        assert_eq!(body["entries"], 30);
        assert_eq!(body["tile_entries"], 4096);
        assert_eq!(body["entry_bytes"], 29);
        assert_eq!(body["bands"], 28);
        let levels = body["levels"].as_array().unwrap();
        assert_eq!(levels.len(), 9);
        assert_eq!(
            levels[0],
            json!({"level": 0, "per_second": 150.0, "entries": 30, "tiles": 1})
        );
        assert_eq!(
            levels[3],
            json!({"level": 3, "per_second": 18.75, "entries": 4, "tiles": 1})
        );
        assert_eq!(
            levels[8],
            json!({"level": 8, "per_second": 0.5859375, "entries": 1, "tiles": 1})
        );
    }

    #[tokio::test]
    async fn a_malformed_hex_level_or_tile_is_a_bad_request() {
        let music = tempfile::tempdir().unwrap();
        let hex = put(music.path(), 3, &tone(30));
        let upper = "AB".repeat(32);
        let prefixed = format!("audio-sha256-v1:{}", "ab".repeat(32));
        let short = "ab".repeat(31);
        let mut paths: Vec<String> = ["abc", &short, &upper, &prefixed]
            .iter()
            .flat_map(|bad| {
                [
                    format!("/spectra/v1/{bad}/meta"),
                    format!("/spectra/v1/{bad}/0/0"),
                ]
            })
            .collect();
        for level in ["9", "256", "-1", "x", "1.5"] {
            paths.push(format!("/spectra/v1/{hex}/{level}/0"));
        }
        for tile in ["-1", "x", "1.5", "99999999999999999999999"] {
            paths.push(format!("/spectra/v1/{hex}/0/{tile}"));
        }
        for path in paths {
            let res = send_get(test_app_in(music.path()), &path, None).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{path}");
            assert!(res.headers().get(header::CACHE_CONTROL).is_none(), "{path}");
        }
    }

    #[tokio::test]
    async fn no_file_an_invalid_file_and_a_tile_past_the_end_are_not_found() {
        let music = tempfile::tempdir().unwrap();
        let hex = put(music.path(), 4, &tone(30));
        let store = SpectrumStore::under_music(music.path());
        let garbage = hash(5);
        std::fs::write(store.path(&garbage), b"not a spectrum").unwrap();
        let missing = "cd".repeat(32);

        for path in [
            format!("/spectra/v1/{missing}/meta"),
            format!("/spectra/v1/{missing}/0/0"),
            format!("/spectra/v1/{}/meta", garbage.hex()),
            format!("/spectra/v1/{}/0/0", garbage.hex()),
            format!("/spectra/v1/{hex}/0/1"),
            format!("/spectra/v1/{hex}/8/1"),
            format!("/spectra/v1/{hex}/0/4096"),
        ] {
            let res = send_get(test_app_in(music.path()), &path, None).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
            // Never cached: the spectrum may be computed a moment later.
            assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store", "{path}");
            body_text(res).await;
        }
    }

    #[tokio::test]
    async fn a_disk_that_fails_is_a_500_without_the_path_in_the_body() {
        use std::os::unix::fs::PermissionsExt;
        let music = tempfile::tempdir().unwrap();
        let hex = put(music.path(), 7, &tone(30));
        let file = SpectrumStore::under_music(music.path()).path(&hash(7));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();

        let res = send_get(
            test_app_in(music.path()),
            &format!("/spectra/v1/{hex}/meta"),
            None,
        )
        .await;

        assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = body_text(res).await;
        assert_eq!(body, "Spectrum store error");
    }

    #[tokio::test]
    async fn a_file_that_is_replaced_or_removed_is_not_served_from_the_cache() {
        let music = tempfile::tempdir().unwrap();
        let app = test_app_in(music.path());
        let hex = put(music.path(), 6, &tone(30));
        let meta = format!("/spectra/v1/{hex}/meta");
        let tile = format!("/spectra/v1/{hex}/0/0");
        let entries = |res| async move {
            let body: serde_json::Value = serde_json::from_slice(&bytes(res).await).unwrap();
            body["entries"].clone()
        };

        let res = send_get(app.clone(), &meta, None).await;
        assert_eq!(entries(res).await, 30);

        // Longer: another header.
        put(music.path(), 6, &tone(60));
        let res = send_get(app.clone(), &meta, None).await;
        assert_eq!(entries(res).await, 60);

        // The same length, other content: only the file's identity tells.
        let (quiet, loud) = (tone_of(60, 0.1), tone_of(60, 0.9));
        assert_ne!(quiet, loud);
        put(music.path(), 6, &quiet);
        let res = send_get(app.clone(), &tile, None).await;
        assert_eq!(
            bytes(res).await,
            quiet.tile(Level::new(0).unwrap(), 0).unwrap()
        );
        put(music.path(), 6, &loud);
        let res = send_get(app.clone(), &tile, None).await;
        assert_eq!(
            bytes(res).await,
            loud.tile(Level::new(0).unwrap(), 0).unwrap()
        );

        assert!(SpectrumStore::under_music(music.path())
            .remove(&hash(6))
            .unwrap());
        let res = send_get(app, &meta, None).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    /// A version-1 file of `entries` entries made by hand, no DSP: entry `i` is the bytes
    /// `(i + b) % 251` for `b` in `0..29`, so every tile has a recognisable content.
    fn synthetic(entries: usize) -> Vec<u8> {
        let rate = 44_100u32;
        let frames = entries as u64 * 294;
        let mut out = b"MDSP".to_vec();
        out.extend_from_slice(&[1, 28, 29, 0]);
        out.extend_from_slice(&150u16.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(entries as u32).to_le_bytes());
        out.extend_from_slice(&frames.to_le_bytes());
        for i in 0..entries {
            out.extend((0..29).map(|b| ((i + b) % 251) as u8));
        }
        out
    }

    #[tokio::test]
    async fn a_long_track_has_more_tiles_and_the_last_one_is_short() {
        let music = tempfile::tempdir().unwrap();
        let store = SpectrumStore::under_music(music.path());
        let h = hash(8);
        std::fs::create_dir_all(store.dir()).unwrap();
        std::fs::write(store.path(&h), synthetic(5000)).unwrap();
        let s = store.open(&h).unwrap().found().expect("a valid file");
        assert_eq!(s.len(), 5000);
        let app = test_app_in(music.path());
        let base = format!("/spectra/v1/{}", h.hex());

        let res = send_get(app.clone(), &format!("{base}/meta"), None).await;
        let meta: serde_json::Value = serde_json::from_slice(&bytes(res).await).unwrap();
        assert_eq!(meta["levels"][0]["tiles"], 2);
        assert_eq!(meta["levels"][0]["entries"], 5000);
        assert_eq!(meta["levels"][1]["entries"], 2500);
        assert_eq!(meta["levels"][1]["tiles"], 1);

        let res = send_get(app.clone(), &format!("{base}/0/1"), None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let last = bytes(res).await;
        assert_eq!(last.len(), (5000 - 4096) * 29);
        assert_eq!(last, s.tile(Level::new(0).unwrap(), 1).unwrap());

        let res = send_get(app.clone(), &format!("{base}/1/0"), None).await;
        let coarse = bytes(res).await;
        assert_eq!(coarse.len(), 2500 * 29);
        assert_eq!(coarse, s.tile(Level::new(1).unwrap(), 0).unwrap());

        let res = send_get(app, &format!("{base}/0/2"), None).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    mod cache {
        use super::*;

        fn store_with(count: u8) -> (SpectrumStore, tempfile::TempDir) {
            let dir = tempfile::tempdir().unwrap();
            let store = SpectrumStore::under_music(dir.path());
            let s = tone(30);
            for n in 0..count {
                store.put(&hash(n), &s).unwrap();
            }
            (store, dir)
        }

        #[test]
        fn a_hit_is_the_same_decoded_spectrum() {
            let (store, _dir) = store_with(1);
            let cache = Cache::default();
            let first = cache.load(&store, &hash(0)).unwrap().unwrap();
            let second = cache.load(&store, &hash(0)).unwrap().unwrap();
            assert!(Arc::ptr_eq(&first, &second));
        }

        #[test]
        fn the_fifth_distinct_spectrum_evicts_the_least_recently_used() {
            let (store, _dir) = store_with(5);
            let cache = Cache::default();
            let load = |n: u8| cache.load(&store, &hash(n)).unwrap().unwrap();
            let first: Vec<_> = (0..4).map(load).collect();
            // Using 0 again makes 1 the least recently used.
            assert!(Arc::ptr_eq(&load(0), &first[0]));
            let _fifth = load(4);

            assert!(Arc::ptr_eq(&load(0), &first[0]), "0 was used lately: kept");
            assert!(Arc::ptr_eq(&load(2), &first[2]), "2 is kept");
            assert!(Arc::ptr_eq(&load(3), &first[3]), "3 is kept");
            assert!(
                !Arc::ptr_eq(&load(1), &first[1]),
                "1 was evicted: decoded again"
            );
            assert!(*load(1) == *first[1], "to the same content");
        }

        #[test]
        fn a_file_that_goes_away_is_dropped() {
            let (store, _dir) = store_with(1);
            let cache = Cache::default();
            cache.load(&store, &hash(0)).unwrap().unwrap();
            assert!(store.remove(&hash(0)).unwrap());
            assert!(cache.load(&store, &hash(0)).unwrap().is_none());
            assert!(cache.kept().is_empty());
        }
    }
}
