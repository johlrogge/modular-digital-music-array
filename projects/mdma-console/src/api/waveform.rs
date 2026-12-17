//! Waveform display profiles for the new web UI (ADR-054 §4.3): the 28 narrow bands, the profiles
//! with their server-computed weights, and which one is active.
//!
//! The component types stay serde-free (ADR-040); the view-model structs here are the JSON.
//! Until W5 (custom profiles as facts) the profiles are the built-ins and the active one is the
//! default. The answer will become mutable then, so it carries no immutable cache header.

use axum::response::Json;
use serde::Serialize;
use waveform::spectrum::{Band, BAND_COUNT};
use waveform_profile::{builtins, Normalise, Profile, Style, DEFAULT_ID};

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
}

#[derive(Debug, Serialize)]
pub struct ApiProfile {
    pub id: String,
    pub name: String,
    pub builtin: bool,
    /// `layered` or `blended`.
    pub style: &'static str,
    /// `partition` or `independent`.
    pub normalise: &'static str,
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

fn style_name(style: Style) -> &'static str {
    match style {
        Style::Layered => "layered",
        Style::Blended => "blended",
    }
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
            style: style_name(profile.style()),
            normalise: normalise_name(profile.normalise()),
            bands: profile
                .bands()
                .iter()
                .map(|band| ApiDisplayBand {
                    name: band.name.clone(),
                    colour: band.colour.to_string(),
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

    /// The browser reads colours as lowercase `#rrggbb`.
    #[tokio::test]
    async fn colours_are_lowercase_rrggbb_and_builtins_are_marked_so() {
        let (_, body) = fetch().await;
        assert_eq!(body["profiles"][0]["bands"][0]["colour"], "#286ff0");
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
    async fn style_and_normalise_are_the_lowercase_adr_vocabulary() {
        use std::collections::BTreeSet;
        let (_, body) = fetch().await;
        let profiles = body["profiles"].as_array().unwrap();
        let field = |name: &str| -> BTreeSet<&str> {
            profiles.iter().map(|p| p[name].as_str().unwrap()).collect()
        };
        assert_eq!(field("style"), BTreeSet::from(["blended", "layered"]));
        assert_eq!(
            field("normalise"),
            BTreeSet::from(["independent", "partition"])
        );
        let cdj = &body["profiles"][0];
        assert_eq!(cdj["id"], "cdj-3");
        assert_eq!(cdj["style"], "blended");
        assert_eq!(cdj["normalise"], "independent");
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
