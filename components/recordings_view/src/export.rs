//! What an export of a recording can be: the presets the console offers, and what a format and a
//! level are called in words (the CLI says them too).

use audio_transcoder::{BitDepth, ExportFormat, Mp3Rate, Mp3Settings, PcmQuality, RateTarget};
use recordings_protocol::{Dbfs, Normalize, RenderDone};
use serde::{Serialize, Serializer};

/// `48 kHz`, `44.1 kHz`.
fn khz_text(hz: u32) -> String {
    format!("{} kHz", f64::from(hz) / 1000.0)
}

/// What the file will be, in words.
pub fn format_text(format: &ExportFormat) -> String {
    match format {
        ExportFormat::Flac(q) | ExportFormat::Wav(q) | ExportFormat::Aiff(q) => {
            let rate = match q.rate {
                RateTarget::Keep => "at the recorded rate".to_string(),
                RateTarget::Limit(rate) => format!("at most {}", khz_text(rate.hz())),
            };
            let depth = match q.depth {
                BitDepth::Keep => "at the recorded depth".to_string(),
                BitDepth::Max(bits) => format!("at most {} bits", bits.bits()),
            };
            format!("{}, {rate}, {depth}", format.extension().to_uppercase())
        }
        ExportFormat::Mp3(settings) => {
            let rate = match settings.rate {
                Mp3Rate::Auto => khz_text(48_000),
                Mp3Rate::Hz44100 => khz_text(44_100),
            };
            format!("MP3, {} kbit/s, at most {rate}", settings.bitrate.kbps())
        }
    }
}

/// What a peak target does to the level, in words: the one sentence the level's text and the
/// console's choice of level both start from.
fn raise_peak_to(target: Dbfs) -> String {
    format!("raise peak to {} dBFS", target.db())
}

/// How the level of the file is set, in words.
pub fn normalize_text(normalize: &Normalize) -> String {
    match normalize {
        Normalize::None => "level as recorded".to_string(),
        Normalize::Peak { target } => raise_peak_to(*target),
    }
}

/// One level the console offers: what a request names it by, and what the choice shows.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LevelChoice {
    /// The `normalize` of the export request (see [`normalize_wire`]).
    pub value: String,
    pub label: String,
}

/// The peak targets the console offers, in dBFS.
const LEVEL_TARGETS: [f32; 6] = [-0.1, -0.3, -0.5, -1.0, -2.0, -3.0];

/// The levels the console offers, with "as recorded" last.
pub fn level_choices() -> Vec<LevelChoice> {
    let peaks = LEVEL_TARGETS
        .into_iter()
        .filter_map(|db| Normalize::peak(db).ok());
    peaks
        .chain([Normalize::None])
        .map(|normalize| {
            let label = match normalize {
                Normalize::None => "As recorded".to_string(),
                Normalize::Peak { target } => {
                    let text = raise_peak_to(target);
                    let (first, rest) = text.split_at(1);
                    format!("{}{rest}", first.to_uppercase())
                }
            };
            LevelChoice {
                value: normalize_wire(&normalize),
                label,
            }
        })
        .collect()
}

/// What a finished render did to the level, in words.
pub fn level_text(done: &RenderDone) -> String {
    if done.gain.is_unity() {
        match done.normalize {
            Normalize::Peak { .. } if done.sample_peak == Some(0.0) => {
                "Level unchanged (silent recording)".to_string()
            }
            Normalize::Peak { target } => format!(
                "Level unchanged (peak already at or above {} dBFS)",
                target.db()
            ),
            Normalize::None => "Level unchanged (as recorded)".to_string(),
        }
    } else {
        format!("Gain applied: {}", done.gain)
    }
}

/// What is said of a render whose file was there already: empty for one that was made now.
pub fn found_note(done: &RenderDone) -> &'static str {
    if done.cached {
        " (rendered before, found)"
    } else {
        ""
    }
}

/// The warning for a render that had to clamp samples, if it did.
pub fn clamped_warning(done: &RenderDone) -> Option<String> {
    (done.clamped > 0).then(|| {
        format!(
            "Warning: {} samples had to be brought back into range; the file may be distorted, check it before sharing",
            done.clamped
        )
    })
}

/// One way to export a recording, offered by name: the format and the level it asks the node to
/// render.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ExportPreset {
    /// What the console names the preset by when it asks for the export.
    pub key: &'static str,
    /// What the console shows on the choice.
    pub label: &'static str,
    pub format: ExportFormat,
    /// Goes over the wire as the text a request names the level by ([`normalize_wire`]).
    #[serde(serialize_with = "serialize_wire")]
    pub normalize: Normalize,
}

fn serialize_wire<S: Serializer>(normalize: &Normalize, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&normalize_wire(normalize))
}

/// What the console offers to export with: the presets, the default first, and the levels.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExportOptions {
    pub presets: [ExportPreset; 3],
    pub levels: Vec<LevelChoice>,
}

/// The presets and levels on offer.
pub fn export_options() -> ExportOptions {
    ExportOptions {
        presets: presets(),
        levels: level_choices(),
    }
}

impl ExportPreset {
    /// What the file will be, in words: the format and the level.
    pub fn description(&self) -> String {
        format!(
            "{}, {}",
            format_text(&self.format),
            normalize_text(&self.normalize)
        )
    }
}

/// The presets, the first being the default. Each normalizes to the default peak.
pub fn presets() -> [ExportPreset; 3] {
    let preset = |key, label, format| ExportPreset {
        key,
        label,
        format,
        normalize: Normalize::default(),
    };
    [
        preset(
            "share",
            "Share (FLAC, 48 kHz, 24-bit)",
            ExportFormat::RECORDING_DEFAULT,
        ),
        preset(
            "cdj",
            "CDJ (AIFF, 48 kHz)",
            ExportFormat::Aiff(PcmQuality::CDJ),
        ),
        preset(
            "mp3",
            "MP3 (320 kbit/s)",
            ExportFormat::Mp3(Mp3Settings::DEFAULT),
        ),
    ]
}

/// The preset named `key`.
pub fn preset(key: &str) -> Option<ExportPreset> {
    presets().into_iter().find(|preset| preset.key == key)
}

/// The key of the preset that asks for exactly `format`; `None` for a render only the CLI can ask
/// for (another rate, a bit rate). The level is not part of the preset: it is asked next to it
/// (see [`normalize_wire`]).
pub fn preset_for(format: &ExportFormat) -> Option<&'static str> {
    presets()
        .into_iter()
        .find(|preset| preset.format == *format)
        .map(|preset| preset.key)
}

/// A level as the CLI's `--normalize` and the console's export body write it: `none` or
/// `peak:<dBFS>`.
pub fn normalize_wire(normalize: &Normalize) -> String {
    match normalize {
        Normalize::None => "none".to_string(),
        Normalize::Peak { target } => format!("peak:{}", target.db()),
    }
}

/// Reads a level as the CLI's `--normalize` writes it: `none`, `peak` (the default target) or
/// `peak:<dBFS>` from -96 to -0.1.
pub fn parse_normalize(text: &str) -> Result<Normalize, String> {
    match text {
        "none" => Ok(Normalize::None),
        "peak" => Ok(Normalize::default()),
        other => {
            let target = other
                .strip_prefix("peak:")
                .and_then(|dbfs| dbfs.parse::<f32>().ok())
                .ok_or("expected `none`, `peak` or `peak:<dBFS>`, such as `peak:-1`")?;
            Normalize::peak(target).map_err(|_| {
                format!(
                    "the peak target must be from {} to {} dBFS",
                    Dbfs::MIN,
                    Dbfs::MAX
                )
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_transcoder::Mp3Bitrate;
    use pretty_assertions::assert_eq;
    use recordings_protocol::{ExportKey, Gain};
    use serde_json::json;
    use storage_primitives::ByteSize;

    #[test]
    fn a_format_is_said_with_its_rate_and_depth() {
        assert_eq!(
            format_text(&ExportFormat::RECORDING_DEFAULT),
            "FLAC, at most 48 kHz, at most 24 bits"
        );
        assert_eq!(
            format_text(&ExportFormat::Mp3(Mp3Settings {
                bitrate: Mp3Bitrate::K192,
                rate: Mp3Rate::Hz44100
            })),
            "MP3, 192 kbit/s, at most 44.1 kHz"
        );
        assert_eq!(
            format_text(&ExportFormat::Wav(PcmQuality::MASTER)),
            "WAV, at the recorded rate, at the recorded depth"
        );
    }

    #[test]
    fn a_level_is_said_in_words() {
        assert_eq!(normalize_text(&Normalize::None), "level as recorded");
        assert_eq!(
            normalize_text(&Normalize::default()),
            "raise peak to -1 dBFS"
        );
        assert_eq!(
            normalize_text(&Normalize::peak(-1.5).unwrap()),
            "raise peak to -1.5 dBFS"
        );
    }

    fn done() -> RenderDone {
        RenderDone {
            recording: "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap(),
            format: ExportFormat::RECORDING_DEFAULT,
            normalize: Normalize::default(),
            key: ExportKey::from_hex(&"07".repeat(32)).unwrap(),
            file_name: "file.flac".to_string(),
            bytes: ByteSize::new(1_400_000_000),
            gain: Gain::UNITY,
            sample_peak: Some(0.9),
            clamped: 0,
            cached: false,
        }
    }

    #[test]
    fn a_level_left_unchanged_says_why() {
        // The peak is already at or above the target.
        assert_eq!(
            level_text(&done()),
            "Level unchanged (peak already at or above -1 dBFS)"
        );
        let lower = RenderDone {
            normalize: Normalize::peak(-3.0).unwrap(),
            ..done()
        };
        assert_eq!(
            level_text(&lower),
            "Level unchanged (peak already at or above -3 dBFS)"
        );
        // Silence has no peak to raise.
        let silent = RenderDone {
            sample_peak: Some(0.0),
            ..done()
        };
        assert_eq!(level_text(&silent), "Level unchanged (silent recording)");
        // Not normalized at all.
        let as_recorded = RenderDone {
            normalize: Normalize::None,
            sample_peak: None,
            ..done()
        };
        assert_eq!(level_text(&as_recorded), "Level unchanged (as recorded)");
    }

    #[test]
    fn a_gain_is_said_with_its_size() {
        let raised = RenderDone {
            gain: Gain::new(2.5).unwrap(),
            sample_peak: Some(0.1),
            ..done()
        };
        assert_eq!(level_text(&raised), "Gain applied: +2.50 dB");
    }

    #[test]
    fn clamping_warns_and_none_says_nothing() {
        assert_eq!(clamped_warning(&done()), None);
        let clamped = RenderDone {
            clamped: 12,
            ..done()
        };
        assert_eq!(
            clamped_warning(&clamped).as_deref(),
            Some("Warning: 12 samples had to be brought back into range; the file may be distorted, check it before sharing")
        );
    }

    #[test]
    fn a_file_that_was_found_says_so_and_one_made_now_says_nothing() {
        assert_eq!(found_note(&done()), "");
        let found = RenderDone {
            cached: true,
            ..done()
        };
        assert_eq!(found_note(&found), " (rendered before, found)");
    }

    #[test]
    fn the_presets_are_share_cdj_and_mp3_and_share_is_first() {
        let presets = presets();
        let keys: Vec<_> = presets.iter().map(|p| p.key).collect();
        assert_eq!(keys, ["share", "cdj", "mp3"]);
        assert_eq!(presets[0].format, ExportFormat::RECORDING_DEFAULT);
        assert_eq!(presets[1].format, ExportFormat::Aiff(PcmQuality::CDJ));
        assert_eq!(presets[2].format, ExportFormat::Mp3(Mp3Settings::DEFAULT));
        assert!(presets.iter().all(|p| p.normalize == Normalize::default()));
    }

    #[test]
    fn a_preset_is_found_by_its_key() {
        assert_eq!(preset("mp3").map(|p| p.label), Some("MP3 (320 kbit/s)"));
        assert_eq!(preset("flac-24"), None);
    }

    #[test]
    fn a_format_names_the_preset_that_asks_for_it_whatever_the_level_and_a_custom_one_none() {
        for wanted in presets() {
            assert_eq!(preset_for(&wanted.format), Some(wanted.key));
        }
        // Another rate, another bit rate: not a preset.
        assert_eq!(preset_for(&ExportFormat::Wav(PcmQuality::SHARE)), None);
        let k128 = ExportFormat::Mp3(Mp3Settings {
            bitrate: Mp3Bitrate::K128,
            rate: Mp3Rate::Auto,
        });
        assert_eq!(preset_for(&k128), None);
    }

    #[test]
    fn a_level_is_written_as_the_cli_flag_reads_it_and_reads_back() {
        let table: &[(&str, Normalize, &str)] = &[
            ("none", Normalize::None, "none"),
            ("peak", Normalize::default(), "peak:-1"),
            ("peak:-1", Normalize::default(), "peak:-1"),
            ("peak:-0.5", Normalize::peak(-0.5).unwrap(), "peak:-0.5"),
            ("peak:-96", Normalize::peak(-96.0).unwrap(), "peak:-96"),
        ];
        for (text, expected, written) in table {
            assert_eq!(parse_normalize(text), Ok(*expected), "{text}");
            assert_eq!(normalize_wire(expected), *written, "{text}");
            assert_eq!(parse_normalize(written), Ok(*expected), "{written}");
        }
    }

    #[test]
    fn a_level_that_is_not_one_is_refused_with_a_sentence() {
        for text in [
            "", "loud", "peak:", "peak:abc", "peak:0", "peak:-97", "peak:nan",
        ] {
            assert!(parse_normalize(text).is_err(), "{text}");
        }
        assert_eq!(
            parse_normalize("peak:0"),
            Err("the peak target must be from -96 to -0.1 dBFS".to_string())
        );
    }

    #[test]
    fn the_levels_on_offer_are_a_few_peak_targets_and_as_recorded_and_each_reads_back() {
        let choices = level_choices();
        let values: Vec<_> = choices.iter().map(|c| c.value.as_str()).collect();
        assert_eq!(
            values,
            [
                "peak:-0.1",
                "peak:-0.3",
                "peak:-0.5",
                "peak:-1",
                "peak:-2",
                "peak:-3",
                "none"
            ]
        );
        assert_eq!(choices[2].label, "Raise peak to -0.5 dBFS");
        assert_eq!(choices[6].label, "As recorded");
        for choice in &choices {
            assert!(parse_normalize(&choice.value).is_ok(), "{}", choice.value);
        }
        // The default is on offer, under the text the presets name it by.
        assert!(values.contains(&normalize_wire(&Normalize::default()).as_str()));
    }

    #[test]
    fn the_options_are_the_presets_and_the_levels() {
        let options = export_options();
        assert_eq!(options.presets, presets());
        assert_eq!(options.levels, level_choices());
        let json = serde_json::to_value(&options).unwrap();
        assert_eq!(json["presets"][0]["key"], "share");
        assert_eq!(
            json["levels"][3],
            json!({"value": "peak:-1", "label": "Raise peak to -1 dBFS"})
        );
    }

    #[test]
    fn a_preset_describes_what_the_file_will_be() {
        let descriptions: Vec<_> = presets().iter().map(ExportPreset::description).collect();
        assert_eq!(
            descriptions,
            [
                "FLAC, at most 48 kHz, at most 24 bits, raise peak to -1 dBFS",
                "AIFF, at most 48 kHz, at the recorded depth, raise peak to -1 dBFS",
                "MP3, 320 kbit/s, at most 48 kHz, raise peak to -1 dBFS",
            ]
        );
    }

    #[test]
    fn a_preset_serializes_to_the_shape_the_console_reads() {
        assert_eq!(
            serde_json::to_value(preset("share").unwrap()).unwrap(),
            json!({
                "key": "share",
                "label": "Share (FLAC, 48 kHz, 24-bit)",
                "format": serde_json::to_value(ExportFormat::RECORDING_DEFAULT).unwrap(),
                "normalize": "peak:-1",
            })
        );
        // The format and the level are what the render request carries, so they keep their
        // wire shape.
        assert_eq!(
            serde_json::to_value(preset("mp3").unwrap().format).unwrap(),
            json!({"mp3": {"bitrate": 320, "rate": "auto"}})
        );
    }
}
