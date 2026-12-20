//! Waveform display profiles for the new web UI (ADR-054 §4.3): the 28 narrow bands, the profiles
//! with their server-computed weights, and which one is active.
//!
//! The component types stay serde-free (ADR-040); the view-model structs here are the JSON.
//! Until W5 (custom profiles as facts) the profiles are the built-ins and the active one is the
//! default. The answer will become mutable then, so it carries no immutable cache header.

use axum::response::Json;
use serde::Serialize;
use waveform::spectrum::{Band, BAND_COUNT};
use waveform_profile::{
    builtins, Hz, Normalise, Profile, Shape, DEFAULT_ID, SILENCE_FLOOR, ZOOM_HEADROOM,
};

/// One narrow band of the spectrum: its exact centre and the span the weights sample.
#[derive(Debug, Serialize)]
pub struct ApiNarrowBand {
    pub centre_hz: f64,
    pub low_hz: f64,
    pub high_hz: f64,
}

/// One coloured display band of a profile.
#[derive(Debug, Serialize)]
pub struct ApiDisplayBand {
    pub name: String,
    /// `#rrggbb`
    pub colour: String,
    /// Where the band sits, for a colour legend: `< 265 Hz`, `265–760 Hz`, `> 5 kHz`, `bell ~320 Hz`.
    pub range: String,
    /// The band's height as a fraction of full height is `min(1, gain * E^exponent)` (ADR-054 §5).
    pub gain: f64,
    pub exponent: f64,
    /// The stacked overview draws the band at `overview_gain * min(1, gain * E^exponent)`.
    pub overview_gain: f64,
    /// A darker core the zoom draws in front of the bands before this one (the band itself is drawn
    /// in full at the back); `null` for none.
    pub core: Option<ApiCore>,
}

/// The core of a zoom band: `fraction` of the band's height, in `colour` (`#rrggbb`).
#[derive(Debug, Serialize)]
pub struct ApiCore {
    pub fraction: f64,
    pub colour: String,
}

/// A frequency as a number and the unit that reads best: (`265`, `Hz`), (`1.2`, `kHz`), (`5`, `kHz`).
/// Whole Hz below 1 kHz, up to one decimal above.
fn hz_text(hz: f64) -> (String, &'static str) {
    let whole = hz.round(); // round first, then pick the unit: 999.6 Hz is 1 kHz, not "1000 Hz"
    if whole >= 1000.0 {
        let khz = (whole / 100.0).round() / 10.0;
        (format!("{khz}"), "kHz")
    } else {
        (format!("{whole}"), "Hz")
    }
}

fn hz_label(hz: Hz) -> String {
    let (value, unit) = hz_text(hz.get());
    format!("{value} {unit}")
}

/// What a shape covers, in words a DJ reads: a low pass `< corner`, a high pass `> corner`, a band
/// pass `low–high` (one unit when both share it), a bell `bell ~centre`.
fn range_label(shape: &Shape) -> String {
    match *shape {
        Shape::LowPass { corner, .. } => format!("< {}", hz_label(corner)),
        Shape::HighPass { corner, .. } => format!("> {}", hz_label(corner)),
        Shape::BandPass { low, high, .. } => {
            let ((lv, lu), (hv, hu)) = (hz_text(low.get()), hz_text(high.get()));
            if lu == hu {
                format!("{lv}–{hv} {hu}")
            } else {
                format!("{lv} {lu}–{hv} {hu}")
            }
        }
        Shape::Bell { centre, .. } => format!("bell ~{}", hz_label(centre)),
    }
}

#[derive(Debug, Serialize)]
pub struct ApiProfile {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    /// `partition` or `independent`.
    pub normalise: &'static str,
    /// Linear energy below which a band draws nothing; the same for every profile.
    pub silence_floor: f64,
    /// The zoom draws every band at most this fraction of the half-height; the same for every profile.
    pub zoom_headroom: f64,
    pub bands: Vec<ApiDisplayBand>,
    /// One row per display band, one weight per narrow band.
    pub weights: Vec<[f32; BAND_COUNT]>,
}

#[derive(Debug, Serialize)]
pub struct ApiWaveformProfiles {
    pub active: String,
    pub bands: Vec<ApiNarrowBand>,
    pub profiles: Vec<ApiProfile>,
}

fn normalise_name(normalise: Normalise) -> &'static str {
    match normalise {
        Normalise::Partition => "partition",
        Normalise::Independent => "independent",
    }
}

impl ApiProfile {
    fn builtin(profile: &Profile) -> Self {
        Self {
            id: profile.id().to_string(),
            name: profile.name().to_string(),
            builtin: true,
            normalise: normalise_name(profile.normalise()),
            silence_floor: SILENCE_FLOOR,
            zoom_headroom: ZOOM_HEADROOM,
            bands: profile
                .bands()
                .iter()
                .map(|band| ApiDisplayBand {
                    name: band.name.clone(),
                    colour: band.colour.to_string(),
                    range: range_label(&band.shape),
                    gain: band.curve.gain(),
                    exponent: band.curve.exponent(),
                    overview_gain: band.curve.overview_gain(),
                    core: band.core.map(|core| ApiCore {
                        fraction: core.fraction,
                        colour: core.colour.to_string(),
                    }),
                })
                .collect(),
            weights: profile.weights().rows().to_vec(),
        }
    }
}

fn narrow_bands() -> Vec<ApiNarrowBand> {
    Band::all()
        .map(|band| {
            let (low_hz, high_hz) = band.nominal_span_hz();
            ApiNarrowBand {
                centre_hz: band.centre_hz(),
                low_hz,
                high_hz,
            }
        })
        .collect()
}

fn current() -> ApiWaveformProfiles {
    ApiWaveformProfiles {
        active: DEFAULT_ID.to_string(),
        bands: narrow_bands(),
        profiles: builtins().iter().map(ApiProfile::builtin).collect(),
    }
}

/// `GET /api/waveform/profiles`: `{active, bands, profiles}`.
pub async fn profiles() -> Json<ApiWaveformProfiles> {
    Json(current())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{body_json, send_get, test_app};
    use axum::http::StatusCode;
    use pretty_assertions::assert_eq;

    async fn fetch() -> (axum::http::HeaderMap, serde_json::Value) {
        let res = send_get(test_app(), "/api/waveform/profiles", None).await;
        assert_eq!(res.status(), StatusCode::OK);
        let headers = res.headers().clone();
        (headers, body_json(res).await)
    }

    #[tokio::test]
    async fn serves_every_builtin_with_cdj_3_active() {
        let (_, body) = fetch().await;
        assert_eq!(body["active"], "cdj-3");
        let profiles = body["profiles"].as_array().unwrap();
        let ids: Vec<&str> = profiles.iter().map(|p| p["id"].as_str().unwrap()).collect();
        let expected: Vec<String> = builtins().iter().map(|p| p.id().to_string()).collect();
        assert_eq!(ids, expected);
    }

    #[tokio::test]
    async fn the_bands_ascend_and_each_has_its_span_around_its_centre() {
        let (_, body) = fetch().await;
        let bands = body["bands"].as_array().unwrap();
        assert_eq!(bands.len(), 28);
        let mut previous = 0.0;
        for band in bands {
            let low = band["low_hz"].as_f64().unwrap();
            let centre = band["centre_hz"].as_f64().unwrap();
            let high = band["high_hz"].as_f64().unwrap();
            assert!(low < centre && centre < high, "{band}");
            assert!(centre > previous, "{band}");
            previous = centre;
        }
    }

    #[tokio::test]
    async fn the_spans_are_the_waveform_crates_own() {
        let (_, body) = fetch().await;
        for (json, band) in body["bands"].as_array().unwrap().iter().zip(Band::all()) {
            let (low, high) = band.nominal_span_hz();
            assert_eq!(json["centre_hz"].as_f64().unwrap(), band.centre_hz());
            assert_eq!(json["low_hz"].as_f64().unwrap(), low);
            assert_eq!(json["high_hz"].as_f64().unwrap(), high);
        }
    }

    #[tokio::test]
    async fn every_profile_carries_its_weights_one_row_per_display_band() {
        let (_, body) = fetch().await;
        for (json, profile) in body["profiles"].as_array().unwrap().iter().zip(builtins()) {
            let rows = json["weights"].as_array().unwrap();
            assert_eq!(rows.len(), json["bands"].as_array().unwrap().len());
            let expected = profile.weights();
            assert_eq!(rows.len(), expected.rows().len());
            for (row, want) in rows.iter().zip(expected.rows()) {
                let row = row.as_array().unwrap();
                assert_eq!(row.len(), 28);
                let got: Vec<f32> = row.iter().map(|v| v.as_f64().unwrap() as f32).collect();
                assert_eq!(got, want.to_vec(), "{}", json["id"]);
            }
        }
    }

    /// The browser draws heights with these and derives nothing: every band's curve and the
    /// drawing constants come from the node.
    #[tokio::test]
    async fn every_band_carries_its_curve_and_every_profile_the_drawing_constants() {
        let (_, body) = fetch().await;
        for (json, profile) in body["profiles"].as_array().unwrap().iter().zip(builtins()) {
            assert_eq!(
                json["silence_floor"].as_f64().unwrap(),
                1e-5,
                "{}",
                json["id"]
            );
            for (band, want) in json["bands"]
                .as_array()
                .unwrap()
                .iter()
                .zip(profile.bands())
            {
                assert_eq!(band["gain"].as_f64().unwrap(), want.curve.gain());
                assert_eq!(band["exponent"].as_f64().unwrap(), want.curve.exponent());
                assert_eq!(
                    band["overview_gain"].as_f64().unwrap(),
                    want.curve.overview_gain()
                );
            }
        }
        let cdj: Vec<(f64, f64, f64)> = body["profiles"][0]["bands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| {
                (
                    b["gain"].as_f64().unwrap(),
                    b["exponent"].as_f64().unwrap(),
                    b["overview_gain"].as_f64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            cdj,
            [(1.60, 0.33, 0.88), (3.42, 0.45, 0.41), (11.9, 0.70, 2.0)]
        );
    }

    /// The zoom's headroom and the cdj-3 mid's core are the node's data, the browser has no literal.
    #[tokio::test]
    async fn the_zoom_headroom_and_the_two_tone_core_are_served() {
        let (_, body) = fetch().await;
        for profile in body["profiles"].as_array().unwrap() {
            assert_eq!(profile["zoom_headroom"].as_f64().unwrap(), 0.62);
        }
        let cdj = body["profiles"][0]["bands"].as_array().unwrap();
        assert!(cdj[0]["core"].is_null());
        assert_eq!(cdj[1]["core"]["fraction"].as_f64().unwrap(), 0.77);
        assert_eq!(cdj[1]["core"]["colour"], "#a96a26");
        assert!(cdj[2]["core"].is_null());
        assert_eq!(
            body["profiles"][1]["bands"][1]["core"],
            serde_json::Value::Null
        );
    }

    /// The browser reads colours as lowercase `#rrggbb`.
    #[tokio::test]
    async fn colours_are_lowercase_rrggbb_and_builtins_are_marked_so() {
        let (_, body) = fetch().await;
        assert_eq!(body["profiles"][0]["bands"][0]["colour"], "#2152d9");
        for profile in body["profiles"].as_array().unwrap() {
            assert_eq!(profile["builtin"], true);
            for band in profile["bands"].as_array().unwrap() {
                let colour = band["colour"].as_str().unwrap();
                assert!(
                    colour.len() == 7
                        && colour.starts_with('#')
                        && colour[1..]
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                    "{colour}"
                );
                assert!(!band["name"].as_str().unwrap().is_empty());
            }
        }
    }

    /// The browser reads these strings as they are: lowercase ADR vocabulary.
    #[tokio::test]
    async fn normalise_is_the_lowercase_adr_vocabulary_and_no_style_is_served() {
        use std::collections::BTreeSet;
        let (_, body) = fetch().await;
        let profiles = body["profiles"].as_array().unwrap();
        let normalise: BTreeSet<&str> = profiles
            .iter()
            .map(|p| p["normalise"].as_str().unwrap())
            .collect();
        assert_eq!(normalise, BTreeSet::from(["independent", "partition"]));
        assert!(profiles.iter().all(|p| p.get("style").is_none()));
        let cdj = &body["profiles"][0];
        assert_eq!(cdj["id"], "cdj-3");
        assert_eq!(cdj["normalise"], "independent");
    }

    #[test]
    fn hz_text_rounds_before_choosing_the_unit() {
        let text = |hz| {
            let (value, unit) = hz_text(hz);
            format!("{value} {unit}")
        };
        assert_eq!(text(264.6), "265 Hz");
        assert_eq!(text(999.4), "999 Hz");
        assert_eq!(text(999.6), "1 kHz");
        assert_eq!(text(2100.0), "2.1 kHz");
        assert_eq!(text(5000.0), "5 kHz");
    }

    fn ranges(body: &serde_json::Value, id: &str) -> Vec<String> {
        let profile = body["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .unwrap();
        profile["bands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["range"].as_str().unwrap().to_string())
            .collect()
    }

    /// The legend reads the range as a finished label: the server words the edges, the browser does not.
    #[tokio::test]
    async fn every_band_says_where_it_sits() {
        let (_, body) = fetch().await;
        assert_eq!(
            ranges(&body, "cdj-3"),
            ["< 300 Hz", "180 Hz–1.8 kHz", "> 10 kHz"]
        );
        assert_eq!(
            ranges(&body, "xone-92"),
            ["< 265 Hz", "265–760 Hz", "760 Hz–2.1 kHz", "> 2.1 kHz"]
        );
    }

    #[tokio::test]
    async fn the_range_follows_the_shape_of_each_band() {
        let (_, body) = fetch().await;
        for (json, profile) in body["profiles"].as_array().unwrap().iter().zip(builtins()) {
            for (band, shape) in json["bands"]
                .as_array()
                .unwrap()
                .iter()
                .zip(profile.bands().iter().map(|b| b.shape))
            {
                let range = band["range"].as_str().unwrap();
                let want = match shape {
                    Shape::LowPass { .. } => range.starts_with("< "),
                    Shape::HighPass { .. } => range.starts_with("> "),
                    Shape::BandPass { .. } => range.contains('–'),
                    Shape::Bell { .. } => range.starts_with("bell ~"),
                };
                assert!(want, "{}: {range}", json["id"]);
                assert!(range.ends_with("Hz"), "{range}");
            }
        }
    }

    /// W5 makes the answer mutable, so it must never be cached for good.
    #[tokio::test]
    async fn the_answer_is_not_immutable() {
        let (headers, _) = fetch().await;
        let cache = headers
            .get("cache-control")
            .map(|v| v.to_str().unwrap().to_owned())
            .unwrap_or_default();
        assert!(!cache.contains("immutable"), "{cache}");
    }
}
