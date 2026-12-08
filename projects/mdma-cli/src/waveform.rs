//! `mdma waveform analyse`: the envelope of audio files, as JSON, for cdj-media.
//!
//! Local only: it reads the files given and writes into a directory, and needs no node. The
//! envelope itself is the `waveform` component's; this module decodes (integer PCM AIFF/AIFF-C
//! and FLAC, through `audio-hash`'s readers), writes the JSON and reports.
//!
//! The decode is `audio-hash`'s raw PCM read, not `audio_decoder`: for AIFF it is what
//! `audio_decoder`'s raw backend plays (no gapless trim applies to PCM), and a FLAC has none
//! either (ADR-036 as amended by ADR-045).

use audio_hash::{aiff_pcm_layout_lenient, decode_flac, stream_info};
use color_eyre::eyre::{bail, eyre, WrapErr};
use color_eyre::Result;
use hicli::Arg;
use serde::Serialize;
use std::collections::HashSet;
use std::convert::Infallible;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use ::waveform::{
    Channels, Envelope, EnvelopeBuilder, Mix, SampleRate, HIGH_CROSSOVER_HZ, LOW_CROSSOVER_HZ,
    PER_SECOND,
};

/// Frames decoded from an AIFF at a time.
const AIFF_CHUNK_FRAMES: usize = 16 * 1024;
/// Decimals kept in the JSON.
const DECIMALS: f32 = 10_000.0;
/// What the JSON is, and which version of its layout.
const FORMAT: &str = "mdma-waveform-envelope";
const VERSION: u32 = 1;

/// Directory to write the envelopes in (created if missing)
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "out", metavar = "DIR", complete = dirs)]
pub(crate) struct OutDir(pub PathBuf);

/// Audio files to analyse: integer PCM AIFF/AIFF-C or FLAC
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "FILE", complete = files)]
pub(crate) struct Files(pub Vec<PathBuf>);

/// Take peak and bands from the mono sum (L+R)/2, as rekordbox draws them, not the loudest channel
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Arg)]
#[arg(long = "mono-sum")]
pub(crate) struct MonoSum(pub bool);

impl MonoSum {
    fn mix(self) -> Mix {
        if self.0 {
            Mix::MonoSum
        } else {
            Mix::LoudestChannel
        }
    }
}

/// What decoding and analysing a file gave.
struct Analysis {
    mix: Mix,
    sample_rate: u32,
    channels: u8,
    frames: u64,
    envelope: Envelope,
}

/// The JSON of one file. `peak` is cdj-media's name for the full-band peak plane.
#[derive(Debug, Serialize, PartialEq)]
struct WaveformFile {
    format: &'static str,
    version: u32,
    /// Where `peak`, `low`, `mid` and `high` come from: "loudest-channel" or "mono-sum". Added
    /// to version 1 as an extra field; readers that ignore unknown fields are unaffected.
    mix: &'static str,
    source: String,
    source_sha256: String,
    audio_hash: String,
    sample_rate: u32,
    channels: u8,
    frames: u64,
    per_second: u32,
    crossovers_hz: [u32; 2],
    peak: Vec<f32>,
    low: Vec<f32>,
    mid: Vec<f32>,
    high: Vec<f32>,
    rms: Vec<f32>,
}

fn round(plane: &[f32]) -> Vec<f32> {
    plane
        .iter()
        .map(|v| (v * DECIMALS).round() / DECIMALS)
        .collect()
}

/// The identity of a file: its name, the hash of its bytes and its AudioHash.
struct Source {
    name: String,
    sha256: String,
    audio_hash: String,
}

impl WaveformFile {
    fn new(source: Source, analysis: &Analysis) -> Self {
        let envelope = &analysis.envelope;
        Self {
            format: FORMAT,
            version: VERSION,
            mix: analysis.mix.as_str(),
            source: source.name,
            source_sha256: source.sha256,
            audio_hash: source.audio_hash,
            sample_rate: analysis.sample_rate,
            channels: analysis.channels,
            frames: analysis.frames,
            per_second: PER_SECOND,
            crossovers_hz: [LOW_CROSSOVER_HZ, HIGH_CROSSOVER_HZ],
            peak: round(envelope.peak()),
            low: round(envelope.low()),
            mid: round(envelope.mid()),
            high: round(envelope.high()),
            rms: round(envelope.rms()),
        }
    }
}

/// Decode `path` and build its envelope. The format is told by the first bytes, not the name.
fn analyse_path(path: &Path, mix: Mix) -> Result<Analysis> {
    let mut magic = [0u8; 4];
    File::open(path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .wrap_err("cannot read the file")?;
    match &magic {
        b"FORM" => analyse_aiff(path, mix),
        b"fLaC" => analyse_flac(path, mix),
        _ => Err(eyre!(
            "not an AIFF or FLAC file (other formats are not supported yet)"
        )),
    }
}

fn analyse_aiff(path: &Path, mix: Mix) -> Result<Analysis> {
    let mut file = File::open(path)?;
    let layout = aiff_pcm_layout_lenient(&mut file).wrap_err("cannot read the AIFF layout")?;
    let (channels, rate) = shape(layout.channels(), layout.sample_rate())?;
    let mut builder = EnvelopeBuilder::with_mix(channels, rate, mix);

    layout
        .read_f32(&mut file, AIFF_CHUNK_FRAMES, |chunk| builder.push(chunk))
        .wrap_err("the file ends inside its sample data")?;
    finish(builder, channels, rate, mix)
}

fn analyse_flac(path: &Path, mix: Mix) -> Result<Analysis> {
    let info = stream_info(path).wrap_err("cannot read the FLAC stream info")?;
    let (channels, rate) = shape(info.channels, info.sample_rate)?;
    let mut builder = EnvelopeBuilder::with_mix(channels, rate, mix);
    let scale = 1.0 / (1u64 << (info.bits_per_sample - 1)) as f64;
    let mut floats = Vec::new();
    decode_flac(path, |block| {
        floats.clear();
        floats.extend(block.iter().map(|s| (f64::from(*s) * scale) as f32));
        builder.push(&floats);
        Ok::<(), Infallible>(())
    })
    .wrap_err("cannot decode the FLAC")?;
    finish(builder, channels, rate, mix)
}

fn shape(channels: u8, rate: u32) -> Result<(Channels, SampleRate)> {
    let channels = Channels::new(channels).ok_or_else(|| eyre!("the file has no channels"))?;
    let rate = SampleRate::new(rate).ok_or_else(|| eyre!("the file has no sample rate"))?;
    Ok((channels, rate))
}

fn finish(
    builder: EnvelopeBuilder,
    channels: Channels,
    rate: SampleRate,
    mix: Mix,
) -> Result<Analysis> {
    let frames = builder.frames();
    Ok(Analysis {
        mix,
        sample_rate: rate.get(),
        channels: channels.get() as u8,
        frames,
        envelope: builder.finish(),
    })
}

/// Analyse one file and write `<out>/<stem>.waveform.json`; the path written.
fn analyse_file(path: &Path, out: &Path, mix: Mix) -> Result<PathBuf> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| eyre!("the file name is not valid UTF-8"))?;
    let analysis = analyse_path(path, mix)?;
    let source = Source {
        name: name.to_string(),
        sha256: audio_hash::content_hash(path)?.hex().to_string(),
        audio_hash: audio_hash::audio_hash(path)
            .wrap_err("cannot compute the AudioHash")?
            .as_str()
            .to_string(),
    };
    let json = WaveformFile::new(source, &analysis);
    let target = out.join(output_name(path));
    std::fs::write(&target, serde_json::to_vec(&json)?)
        .wrap_err_with(|| format!("cannot write {}", target.display()))?;
    Ok(target)
}

/// `<file stem>.waveform.json`
fn output_name(path: &Path) -> String {
    let stem = path.file_stem().map_or_else(
        || "waveform".to_string(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    format!("{stem}.waveform.json")
}

/// Compute waveform envelopes for cdj-media
///
/// Writes one `<name>.waveform.json` per file into --out: the peak of the audio in 150 entries
/// per second (`peak`, the largest absolute sample over all channels, 0 to 1 with 1 at full
/// scale), and the same peak after splitting each channel into `low` (below 200 Hz), `mid` (200
/// Hz to 2.5 kHz) and `high` (above 2.5 kHz) with 2nd-order Butterworth filters, and `rms` (over
/// every sample of every channel). Entry i covers frames floor(i*rate/150) up to
/// floor((i+1)*rate/150); there are ceil(frames*150/rate) entries. Values are rounded to 4
/// decimals. The JSON also carries its format and version, the source file name, the SHA-256 of
/// its bytes, its AudioHash, the sample rate, channels and frames.
///
/// Reads integer PCM AIFF/AIFF-C and FLAC. Local only: it needs no node. A file that fails is
/// reported and the others are still done; the exit code is then 1.
///
/// With --mono-sum, `peak`, `low`, `mid` and `high` are computed from the mean of the channels
/// ((L+R)/2) instead of the loudest channel; `rms` is unchanged. The JSON says which in its `mix`
/// field: "loudest-channel" or "mono-sum".
///
/// # Examples
///
/// ```sh
/// mdma waveform analyse track.aiff --out waveforms
/// mdma waveform analyse *.aiff --out waveforms
/// mdma waveform analyse track.aiff --out waveforms --mono-sum
/// ```
#[hicli::command]
pub(crate) fn analyse(out: OutDir, mono_sum: MonoSum, files: Files) -> Result<()> {
    let (OutDir(out), Files(files)) = (out, files);
    let mix = mono_sum.mix();
    if files.is_empty() {
        bail!("give at least one FILE to analyse");
    }
    // Two inputs with one stem would overwrite each other's output.
    let mut names = HashSet::new();
    for file in &files {
        let name = output_name(file);
        if !names.insert(name.clone()) {
            bail!("two files would both be written as {name}");
        }
    }
    std::fs::create_dir_all(&out).wrap_err_with(|| format!("cannot create {}", out.display()))?;
    let mut failed = 0;
    for file in &files {
        match analyse_file(file, &out, mix) {
            Ok(written) => println!("{} -> {}", file.display(), written.display()),
            Err(error) => {
                failed += 1;
                eprintln!("{}: {error:#}", file.display());
            }
        }
    }
    if failed > 0 {
        bail!("{failed} of {} files failed", files.len());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{help, parses, usage_error};
    use audio_fixtures::testkit::{AiffBuilder, Codec};

    const S16_L8_FLAC: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../components/audio_hash/testdata/pcm/fixtures/s16_l8.flac"
    );

    /// Interleaved right-aligned `bits`-wide samples of a stereo sine at `amplitude` of full
    /// scale on R, with L silent.
    fn right_tone(bits: u16, hz: f64, frames: usize, amplitude: f64) -> Vec<i32> {
        let full = ((1i64 << (bits - 1)) - 1) as f64;
        (0..frames)
            .flat_map(|n| {
                let phase = std::f64::consts::TAU * hz * n as f64 / 44_100.0;
                [0, (amplitude * phase.sin() * full).round() as i32]
            })
            .collect()
    }

    fn write(dir: &Path, name: &str, builder: &AiffBuilder) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, builder.build()).unwrap();
        path
    }

    fn tone_file(dir: &Path, name: &str, bits: u16, frames: usize) -> PathBuf {
        let samples = right_tone(bits, 1000.0, frames, 0.5);
        write(dir, name, &AiffBuilder::new().bits(bits).pcm(samples))
    }

    fn read_json(path: &Path) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    fn max_of(plane: &[f32]) -> f32 {
        plane.iter().copied().fold(0.0, f32::max)
    }

    #[test]
    fn a_24_bit_aiff_gets_its_envelope_with_the_source_and_its_hashes() {
        let dir = tempfile::tempdir().unwrap();
        // R carries a 1 kHz sine at half scale, L is silent: the peak is R's.
        let input = tone_file(dir.path(), "Some Track.aiff", 24, 44_100);
        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();

        let written = analyse_file(&input, &out, Mix::LoudestChannel).unwrap();

        assert_eq!(written, out.join("Some Track.waveform.json"));
        let json = read_json(&written);
        assert_eq!(json["format"], "mdma-waveform-envelope");
        assert_eq!(json["version"], 1);
        assert_eq!(json["mix"], "loudest-channel");
        assert_eq!(json["source"], "Some Track.aiff");
        let sha256 = audio_hash::content_hash(&input).unwrap();
        assert_eq!(json["source_sha256"], sha256.hex());
        let audio = audio_hash::audio_hash(&input).unwrap();
        assert_eq!(json["audio_hash"], audio.as_str());
        assert_eq!(json["sample_rate"], 44_100);
        assert_eq!(json["channels"], 2);
        assert_eq!(json["frames"], 44_100);
        assert_eq!(json["per_second"], 150);
        assert_eq!(json["crossovers_hz"], serde_json::json!([200, 2500]));
        for plane in ["peak", "low", "mid", "high", "rms"] {
            assert_eq!(json[plane].as_array().unwrap().len(), 150, "{plane}");
        }
        let peak = json["peak"][100].as_f64().unwrap();
        assert!((peak - 0.5).abs() < 0.01, "{peak}");
        let mid = json["mid"][100].as_f64().unwrap();
        assert!(mid > 0.4, "{mid}");
        // Half scale on one of two channels: sqrt(0.5 * 0.25 / 2) = 0.25.
        let rms = json["rms"][100].as_f64().unwrap();
        assert!((rms - 0.25).abs() < 0.02, "{rms}");
    }

    #[test]
    fn every_integer_depth_and_byte_order_reads_at_its_own_full_scale() {
        let dir = tempfile::tempdir().unwrap();
        let cases = [
            ("16.aiff", 16, None),
            ("20.aiff", 20, None),
            ("24.aiff", 24, None),
            ("twos.aifc", 16, Some(Codec::Twos)),
            ("sowt.aifc", 16, Some(Codec::Sowt)),
            ("sowt24.aifc", 24, Some(Codec::Sowt)),
        ];
        for (name, bits, codec) in cases {
            // Full-scale amplitude: the peak must be the full scale of the file, not of the
            // container it is stored in (a 20-bit sample sits in three bytes).
            let samples = right_tone(bits, 1000.0, 4410, 1.0);
            let mut builder = AiffBuilder::new().bits(bits).pcm(samples.clone());
            if let Some(codec) = codec {
                builder = builder.aifc(codec);
            }
            let input = write(dir.path(), name, &builder);
            let analysis = analyse_path(&input, Mix::LoudestChannel).unwrap();
            assert_eq!(analysis.frames, 4410, "{name}");
            let peak = max_of(analysis.envelope.peak());
            assert!(peak > 0.999 && peak <= 1.0, "{name}: {peak}");

            // The same samples in a plain big-endian AIFF give the same envelope: this is
            // what proves the byte order (twos is big-endian, sowt little-endian).
            if codec.is_some() {
                let plain = AiffBuilder::new().bits(bits).pcm(samples);
                let plain = write(dir.path(), &format!("plain-{name}"), &plain);
                let expected = analyse_path(&plain, Mix::LoudestChannel).unwrap();
                assert_eq!(analysis.envelope, expected.envelope, "{name}");
            }
        }
    }

    #[test]
    fn a_flac_gets_its_envelope() {
        let info = audio_hash::stream_info(Path::new(S16_L8_FLAC)).unwrap();
        let analysis = analyse_path(Path::new(S16_L8_FLAC), Mix::LoudestChannel).unwrap();
        assert_eq!(analysis.channels, info.channels);
        assert_eq!(analysis.sample_rate, info.sample_rate);
        assert_eq!(analysis.frames, info.frames);
        let entries = (info.frames * 150).div_ceil(u64::from(info.sample_rate));
        assert_eq!(analysis.envelope.len() as u64, entries);
        let peak = max_of(analysis.envelope.peak());
        assert!(peak > 0.0 && peak <= 1.0, "{peak}");
    }

    #[test]
    fn mono_sum_is_recorded_in_the_json_and_halves_a_one_sided_peak() {
        let dir = tempfile::tempdir().unwrap();
        let input = tone_file(dir.path(), "t.aiff", 16, 44_100);
        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();

        let written = analyse_file(&input, &out, MonoSum(true).mix()).unwrap();

        let json = read_json(&written);
        assert_eq!(json["mix"], "mono-sum");
        assert_eq!(json["version"], 1);
        // R at half scale, L silent: the mean peaks at a quarter. rms is unchanged (0.25).
        let peak = json["peak"][100].as_f64().unwrap();
        assert!((peak - 0.25).abs() < 0.01, "{peak}");
        let rms = json["rms"][100].as_f64().unwrap();
        assert!((rms - 0.25).abs() < 0.02, "{rms}");
    }

    #[test]
    fn values_have_four_decimals() {
        assert_eq!(round(&[0.123_456, 1.0, 0.0]), [0.1235, 1.0, 0.0]);
    }

    #[test]
    fn something_that_is_not_audio_is_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, b"hello world").unwrap();
        let error = analyse_file(&path, dir.path(), Mix::LoudestChannel)
            .unwrap_err()
            .to_string();
        assert!(error.contains("not an AIFF or FLAC"), "{error}");
    }

    #[test]
    fn one_bad_file_does_not_stop_the_others_but_fails_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let good = tone_file(dir.path(), "good.aiff", 16, 4410);
        let bad = dir.path().join("bad.aiff");
        std::fs::write(&bad, b"nope").unwrap();
        let out = dir.path().join("out");
        let failed = analyse(OutDir(out.clone()), MonoSum(false), Files(vec![bad, good]));
        assert_eq!(
            crate::test_support::failure_text(failed),
            "1 of 2 files failed"
        );
        assert!(out.join("good.waveform.json").exists());
    }

    #[test]
    fn two_files_with_one_stem_are_refused_before_anything_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        let failed = analyse(
            OutDir(out.clone()),
            MonoSum(false),
            Files(vec!["a/x.aiff".into(), "b/x.flac".into()]),
        );
        assert_eq!(
            crate::test_support::failure_text(failed),
            "two files would both be written as x.waveform.json"
        );
        assert!(!out.exists());
    }

    #[test]
    fn the_command_needs_files_and_an_out_directory() {
        assert_eq!(
            parses(&["waveform", "analyse", "a.aiff", "b.aiff", "--out", "dir"]),
            ["waveform", "analyse"]
        );
        assert_eq!(
            parses(&["waveform", "analyse", "--out", "dir", "a.aiff"]),
            ["waveform", "analyse"]
        );
        assert_eq!(
            parses(&[
                "waveform",
                "analyse",
                "--mono-sum",
                "--out",
                "dir",
                "a.aiff"
            ]),
            ["waveform", "analyse"]
        );
        usage_error(&["waveform", "analyse", "a.aiff"]);
        usage_error(&["waveform"]);
    }

    #[test]
    fn the_help_names_the_bands_and_gives_examples() {
        let text = help(&["waveform", "analyse", "--help"]);
        let examples = "mdma waveform analyse track.aiff --out";
        for want in ["--out", "FILE", "200 Hz", "rms", "AIFF/AIFF-C", examples] {
            assert!(text.contains(want), "{want}: {text}");
        }
    }
}
