//! ADR-037: a stored FLAC (converted from an AIFF at ingest) exported as AIFF through
//! the real export path (`transcode` with the `SourceAudio` the console builds for a
//! blob) gives a file with the same PcmHash as the stored FLAC. They need `flac` 1.4+
//! and `ffmpeg` on PATH (the devenv shell and CI provide both); they fail, not skip,
//! when one is missing.

use std::fs;

use audio_fixtures::testkit::{AiffBuilder, Signal};
use audio_hash::pcm_hash;
use music_primitives::PcmHash;
use pretty_assertions::assert_eq;
use rstest::rstest;
use tempfile::TempDir;

use crate::{describe_source, transcode, Cover, ExportFormat, ExportMetadata, PcmQuality};

/// A stored FLAC converted from a generated AIFF, with the PcmHash of the AIFF.
struct Stored {
    _dir: TempDir,
    flac: std::path::PathBuf,
    aiff_pcm: PcmHash,
}

fn store(bits: u16, rate: u32) -> Stored {
    let dir = TempDir::new().unwrap();
    let aiff = dir.path().join("track.aiff");
    let builder = AiffBuilder::new()
        .channels(2)
        .bits(bits)
        .rate(rate)
        .frames(rate / 2)
        .signal(Signal::Noise);
    fs::write(&aiff, builder.build()).unwrap();
    let staging = dir.path().join("staging");
    fs::create_dir(&staging).unwrap();

    let verified = lossless_encoder::encode_aiff_to_flac(&aiff, &staging)
        .unwrap_or_else(|e| panic!("{bits}-bit {rate} Hz did not convert: {e}"));
    let aiff_pcm = pcm_hash(&aiff).unwrap();
    assert_eq!(
        verified.pcm_hash, aiff_pcm,
        "the stored FLAC holds the audio"
    );
    Stored {
        flac: verified.flac_path,
        aiff_pcm,
        _dir: dir,
    }
}

/// Export the stored FLAC as AIFF the way the console does and hash the result.
fn exported_pcm_hash(stored: &Stored) -> PcmHash {
    let out_dir = TempDir::new().unwrap();
    let out = out_dir.path().join("export.aiff");
    transcode(
        &stored.flac,
        &out,
        &ExportFormat::Aiff(PcmQuality::CDJ),
        &ExportMetadata::default(),
        &describe_source(&stored.flac, "flac").audio,
        &Cover::FromSource,
    )
    .unwrap();
    pcm_hash(&out).unwrap()
}

#[rstest]
// exported at 16 bits
#[case::twelve_bit_44k(12, 44_100)]
#[case::sixteen_bit_44k(16, 44_100)]
#[case::sixteen_bit_48k(16, 48_000)]
// exported at 24 bits
#[case::twenty_bit_44k(20, 44_100)]
#[case::twenty_four_bit_44k(24, 44_100)]
#[case::twenty_four_bit_48k(24, 48_000)]
fn exporting_a_stored_flac_as_aiff_keeps_its_pcm_hash(#[case] bits: u16, #[case] rate: u32) {
    let stored = store(bits, rate);

    let exported = exported_pcm_hash(&stored);

    assert_eq!(exported, pcm_hash(&stored.flac).unwrap());
    assert_eq!(exported, stored.aiff_pcm);
}

// ── quality, MP3 and cover: exports read back with ffprobe ───────────────────────

mod quality {
    use std::collections::HashMap;
    use std::path::Path;
    use std::process::Command;

    use super::*;
    use crate::{BitDepth, Mp3Bitrate, Mp3Rate, Mp3Settings, PcmBits, RateTarget, TranscoderError};
    use pretty_assertions::assert_eq;

    /// `ffprobe` output as lowercase `key -> value` (stream and tag lines alike).
    fn probe(path: &Path, entries: &str) -> HashMap<String, String> {
        probe_stream(path, "a:0", entries)
    }

    fn probe_stream(path: &Path, selector: &str, entries: &str) -> HashMap<String, String> {
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                selector,
                "-show_entries",
                entries,
            ])
            .args(["-of", "default=noprint_wrappers=1"])
            .arg(path)
            .output()
            .expect("ffprobe must be on PATH");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.trim_start_matches("TAG:").to_lowercase(), v.to_string()))
            .collect()
    }

    const STREAM: &str =
        "stream=codec_name,sample_rate,bits_per_raw_sample,bits_per_sample,bit_rate";

    fn bits(props: &HashMap<String, String>) -> u32 {
        let numeric = |k: &str| props.get(k).and_then(|v| v.parse::<u32>().ok());
        numeric("bits_per_raw_sample")
            .filter(|b| *b > 0)
            .or_else(|| numeric("bits_per_sample"))
            .expect("the stream states its depth")
    }

    fn export(
        stored: &Stored,
        name: &str,
        format: &ExportFormat,
        meta: &ExportMetadata,
    ) -> (TempDir, std::path::PathBuf) {
        let dir = TempDir::new().unwrap();
        let out = dir.path().join(name);
        transcode(
            &stored.flac,
            &out,
            format,
            meta,
            &describe_source(&stored.flac, "flac").audio,
            &Cover::None,
        )
        .unwrap();
        (dir, out)
    }

    #[test]
    fn a_flac_is_described_with_its_frames_and_channels_from_streaminfo() {
        let stored = store(16, 44_100);

        let audio = describe_source(&stored.flac, "flac").audio;

        assert_eq!(audio.frames, Some(22_050));
        assert_eq!(audio.channels, Some(2));
    }

    #[test]
    fn libmp3lame_is_available() {
        let out = Command::new("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .output()
            .expect("ffmpeg must be on PATH");
        let encoders = String::from_utf8_lossy(&out.stdout);
        assert!(
            encoders.contains("libmp3lame"),
            "this ffmpeg has no libmp3lame: the MP3 export cannot work (add it to devenv.nix)"
        );
    }

    #[test]
    fn a_96k_24_bit_flac_exports_as_flac_share_at_48k_24_bit() {
        let stored = store(24, 96_000);
        let (_dir, out) = export(
            &stored,
            "out.flac",
            &ExportFormat::Flac(PcmQuality::SHARE),
            &ExportMetadata::default(),
        );

        let props = probe(&out, STREAM);
        assert_eq!(props["sample_rate"], "48000");
        assert_eq!(bits(&props), 24);
    }

    #[test]
    fn master_keeps_the_source_rate() {
        let stored = store(24, 96_000);
        let (_dir, out) = export(
            &stored,
            "out.flac",
            &ExportFormat::Flac(PcmQuality::MASTER),
            &ExportMetadata::default(),
        );

        assert_eq!(probe(&out, STREAM)["sample_rate"], "96000");
    }

    #[test]
    fn wav_with_max_16_bits_gives_16_bit() {
        let stored = store(24, 44_100);
        let quality = PcmQuality {
            rate: RateTarget::Keep,
            depth: BitDepth::Max(PcmBits::B16),
        };
        let (_dir, out) = export(
            &stored,
            "out.wav",
            &ExportFormat::Wav(quality),
            &ExportMetadata::default(),
        );

        let props = probe(&out, STREAM);
        assert_eq!(bits(&props), 16);
        assert_eq!(props["sample_rate"], "44100");
    }

    #[test]
    fn mp3_320_from_96k_is_48k_cbr_320() {
        let stored = store(24, 96_000);
        let format = ExportFormat::Mp3(Mp3Settings {
            bitrate: Mp3Bitrate::K320,
            rate: Mp3Rate::Auto,
        });
        let (_dir, out) = export(&stored, "out.mp3", &format, &ExportMetadata::default());

        let props = probe(&out, STREAM);
        assert_eq!(props["codec_name"], "mp3");
        assert_eq!(props["sample_rate"], "48000");
        assert_eq!(props["bit_rate"], "320000");
    }

    fn tagged() -> ExportMetadata {
        ExportMetadata {
            title: Some("Night Set".to_string()),
            artist: Some("DJ Test".to_string()),
            album: Some("Recordings".to_string()),
            date: Some("2026-12-03".to_string()),
            genre: Some("Techno".to_string()),
            comment: Some("recorded live".to_string()),
            ..ExportMetadata::default()
        }
    }

    #[test]
    fn tags_read_back_from_flac_and_mp3() {
        let stored = store(16, 44_100);
        for format in [
            ExportFormat::Flac(PcmQuality::SHARE),
            ExportFormat::Mp3(Mp3Settings::DEFAULT),
        ] {
            let (_dir, out) = export(
                &stored,
                &format!("out{}", format.suffix()),
                &format,
                &tagged(),
            );
            let tags = probe(&out, "format_tags");
            assert_eq!(tags["title"], "Night Set", "{format:?}");
            assert_eq!(tags["artist"], "DJ Test", "{format:?}");
            assert_eq!(tags["album"], "Recordings", "{format:?}");
            assert_eq!(tags["genre"], "Techno", "{format:?}");
            assert_eq!(tags["comment"], "recorded live", "{format:?}");
            assert!(
                tags["date"].starts_with("2026"),
                "{format:?}: {}",
                tags["date"]
            );
        }
    }

    #[test]
    fn bpm_and_key_read_back_as_the_id3_frames_from_aiff_and_mp3() {
        let stored = store(16, 44_100);
        let meta = ExportMetadata {
            bpm: Some(127.6),
            key: Some("Am".to_string()),
            ..ExportMetadata::default()
        };
        for format in [
            ExportFormat::Aiff(PcmQuality::CDJ),
            ExportFormat::Mp3(Mp3Settings::DEFAULT),
        ] {
            let (_dir, out) = export(&stored, &format!("out{}", format.suffix()), &format, &meta);
            let tags = probe(&out, "format_tags");
            assert_eq!(tags["tbpm"], "128", "{format:?}");
            assert_eq!(tags["tkey"], "Am", "{format:?}");
        }
    }

    /// A copy of the stored FLAC that carries the generic tags a library file has
    /// (Vorbis `BPM` with decimals, `INITIALKEY`), which `-map_metadata 0` copies
    /// into the export.
    fn tagged_source(stored: &Stored) -> (TempDir, std::path::PathBuf) {
        let dir = TempDir::new().unwrap();
        let out = dir.path().join("tagged.flac");
        let status = Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&stored.flac)
            .args([
                "-c",
                "copy",
                "-metadata",
                "BPM=120.00",
                "-metadata",
                "INITIALKEY=Cm",
                "-metadata",
                "LABEL=Fixture Label",
                "-y",
            ])
            .arg(&out)
            .status()
            .expect("ffmpeg must be on PATH");
        assert!(status.success());
        (dir, out)
    }

    /// The loop between the exporter and the converter (the six AIFFs of the first
    /// real import): what `transcode` writes into an AIFF is read by the converter's
    /// tag lookup, and the AIFF converts to a FLAC that passes every check.
    #[rstest]
    #[case::from_an_untagged_source(false)]
    #[case::from_a_source_with_generic_tags(true)]
    fn an_exported_aiff_converts_back_to_flac_with_its_tags(#[case] tagged_source_file: bool) {
        let stored = store(16, 44_100);
        let (_keep, source) = if tagged_source_file {
            let (dir, path) = tagged_source(&stored);
            (Some(dir), path)
        } else {
            (None, stored.flac.clone())
        };
        let dir = TempDir::new().unwrap();
        let aiff = dir.path().join("export.aiff");
        let meta = ExportMetadata {
            title: Some("Night Set".to_string()),
            artist: Some("DJ Test".to_string()),
            album: Some("Recordings".to_string()),
            bpm: Some(120.0),
            key: Some("Am".to_string()),
            date: Some("2026-12-03".to_string()),
            genre: Some("Techno".to_string()),
            comment: Some("recorded live".to_string()),
        };
        transcode(
            &source,
            &aiff,
            &ExportFormat::Aiff(PcmQuality::CDJ),
            &meta,
            &describe_source(&source, "flac").audio,
            &Cover::None,
        )
        .unwrap();

        let tag = audio_metadata::read_tag(&aiff).unwrap().expect("a tag");
        let fields: std::collections::HashMap<String, String> = tag
            .items()
            .filter_map(|i| {
                i.value()
                    .text()
                    .map(|t| (format!("Id3v2.{:?}", i.key()), t.to_owned()))
            })
            .collect();
        let mut frames: Vec<_> = fields.iter().collect();
        frames.sort();
        let metadata = audio_metadata::extract_metadata(&aiff).unwrap();
        assert_eq!(
            metadata.bpm,
            Some(120.0),
            "the exported BPM reads back: {frames:?}"
        );
        assert_eq!(metadata.key.as_deref(), Some("Am"), "{frames:?}");
        assert_eq!(audio_metadata::bpm_text(&tag), Some("120"), "{frames:?}");
        // The frames ffmpeg writes: TBPM (rounded) and TKEY, no TXXX BPM or key.
        assert_eq!(
            fields.get("Id3v2.IntegerBpm").map(String::as_str),
            Some("120"),
            "{frames:?}"
        );
        assert_eq!(
            fields.get("Id3v2.InitialKey").map(String::as_str),
            Some("Am"),
            "{frames:?}"
        );
        for generic in ["BPM", "KEY", "INITIALKEY"] {
            assert!(
                !fields.contains_key(&format!("Id3v2.Unknown(\"{generic}\")")),
                "a generic {generic} frame: {frames:?}"
            );
        }
        // The exporter's clears leave no empty generic BPM or key behind.
        for (key, value) in &frames {
            assert!(!value.is_empty(), "an empty frame {key}: {frames:?}");
        }

        let staging = dir.path().join("staging");
        fs::create_dir(&staging).unwrap();
        let verified = lossless_encoder::encode_aiff_to_flac(&aiff, &staging)
            .unwrap_or_else(|e| panic!("not converted: {e}; frames {frames:?}"));
        assert!(
            verified
                .tag_facts
                .iter()
                .any(|f| format!("{f:?}").starts_with("Bpm(")),
            "the BPM is a fact: {frames:?}"
        );
    }

    /// A small PNG made by ffmpeg itself.
    fn png(dir: &Path) -> std::path::PathBuf {
        let image = dir.join("cover.png");
        let status = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=16x16",
                "-frames:v",
                "1",
                "-y",
            ])
            .arg(&image)
            .status()
            .expect("ffmpeg must be on PATH");
        assert!(status.success());
        image
    }

    #[test]
    fn the_cover_bytes_in_the_file_equal_the_input_image() {
        let stored = store(16, 44_100);
        let dir = TempDir::new().unwrap();
        let image = png(dir.path());
        for format in [
            ExportFormat::Flac(PcmQuality::SHARE),
            ExportFormat::Aiff(PcmQuality::CDJ),
            ExportFormat::Mp3(Mp3Settings::DEFAULT),
        ] {
            let out = dir.path().join(format!("out{}", format.suffix()));
            transcode(
                &stored.flac,
                &out,
                &format,
                &ExportMetadata::default(),
                &describe_source(&stored.flac, "flac").audio,
                &Cover::File(image.clone()),
            )
            .unwrap();

            let extracted = dir
                .path()
                .join(format!("extracted-{}.png", format.extension()));
            let status = Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .arg(&out)
                .args(["-map", "0:v", "-c", "copy", "-frames:v", "1", "-y"])
                .arg(&extracted)
                .status()
                .unwrap();
            assert!(status.success(), "{format:?}: no picture in the export");
            let picture = probe_stream(&out, "v:0", "stream_disposition=attached_pic");
            assert_eq!(
                picture["disposition:attached_pic"], "1",
                "{format:?}: the picture is not marked as the cover"
            );
            assert_eq!(
                fs::read(&extracted).unwrap(),
                fs::read(&image).unwrap(),
                "{format:?}"
            );
        }
    }

    /// The little-endian 16-bit samples of the `data` chunk of a WAV file.
    fn wav_samples_16(path: &Path) -> Vec<i16> {
        let bytes = fs::read(path).unwrap();
        let mut at = 12; // RIFF, size, WAVE
        while at + 8 <= bytes.len() {
            let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
            if &bytes[at..at + 4] == b"data" {
                let data = &bytes[at + 8..(at + 8 + size).min(bytes.len())];
                return data
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes(*b))
                    .collect();
            }
            at += 8 + size + (size & 1);
        }
        panic!("no data chunk in {}", path.display());
    }

    /// The dither runs: a constant a quarter of a 16-bit LSB high would round to
    /// silence without it. The dithered samples are random, so only that they are
    /// not all zero is asserted, never their values.
    #[test]
    fn reducing_24_to_16_bit_dithers() {
        let dir = TempDir::new().unwrap();
        let aiff = dir.path().join("quiet.aiff");
        let frames = 4_410;
        let builder = AiffBuilder::new()
            .channels(2)
            .bits(24)
            .rate(44_100)
            .frames(frames)
            .signal(Signal::Samples(vec![64; frames as usize * 2]));
        fs::write(&aiff, builder.build()).unwrap();
        let out = dir.path().join("out.wav");
        let quality = PcmQuality {
            rate: RateTarget::Keep,
            depth: BitDepth::Max(PcmBits::B16),
        };

        transcode(
            &aiff,
            &out,
            &ExportFormat::Wav(quality),
            &ExportMetadata::default(),
            &describe_source(&aiff, "aiff").audio,
            &Cover::None,
        )
        .unwrap();

        let samples = wav_samples_16(&out);
        assert_eq!(samples.len(), frames as usize * 2);
        assert!(
            samples.iter().any(|s| *s != 0),
            "every sample rounded to zero: the dither did not run"
        );
    }

    #[test]
    fn a_wav_with_a_cover_is_refused() {
        let stored = store(16, 44_100);
        let dir = TempDir::new().unwrap();
        let image = png(dir.path());
        let out = dir.path().join("out.wav");

        let result = transcode(
            &stored.flac,
            &out,
            &ExportFormat::Wav(PcmQuality::SHARE),
            &ExportMetadata::default(),
            &describe_source(&stored.flac, "flac").audio,
            &Cover::File(image),
        );

        assert!(matches!(
            result,
            Err(TranscoderError::CoverUnsupported("wav"))
        ));
        assert!(
            !out.exists(),
            "nothing is written when the request is refused"
        );
    }
}

/// A documented ADR-012 false negative: above 48 kHz the export resamples for CDJs
/// (`output_shape` under `PcmQuality::CDJ` limits to 48 kHz), so its samples are different samples and
/// the PcmHash differs although it is the same recording. The ADR-013 dedup scan
/// offers such pairs for confirmation instead of merging them. Must not become
/// "equal" by accident: if it does, the export stopped resampling.
#[test]
fn exporting_a_96k_stored_flac_as_aiff_differs_in_pcm_hash() {
    let stored = store(24, 96_000);

    let exported = exported_pcm_hash(&stored);

    assert_ne!(exported, pcm_hash(&stored.flac).unwrap());
}
