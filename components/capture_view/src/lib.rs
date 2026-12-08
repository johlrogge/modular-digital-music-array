//! How a capture session goes, in words and as JSON: the status the capture source answers, as
//! `mdma recordings record status` prints it. The capture source puts these words into its own
//! answers (`lines`, ADR-049 section 8), so the CLI and the console's Record panel show the same text.

use capture_protocol::{
    CaptureStatus, ClockVerdict, InputInfo, RecordingProgress, SampleBits, SessionSummary,
    StopReason, StreamFormat,
};
use serde::Serialize;
use storage_primitives::duration::{duration_text, Precision};

/// A count and its noun: `1 channel`, `2 channels`.
fn plural(count: usize, noun: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{s}")
}

/// The rate, depth and channels of a session: `48000 Hz, 24-bit, 2 channels`.
fn format_text(format: &StreamFormat) -> String {
    format!(
        "{} Hz, {}-bit, {}",
        format.rate,
        format.bits,
        plural(usize::from(format.channels), "channel")
    )
}

/// Seconds of audio in `frames` frames at the session's rate.
fn seconds(frames: u64, format: &StreamFormat) -> u64 {
    frames / u64::from(format.rate.get())
}

/// A peak as dBFS to one decimal; `None` for silence, which has no level.
fn peak_dbfs(peak: f32) -> Option<f64> {
    (peak > 0.0).then(|| ((20.0 * f64::from(peak).log10()) * 10.0).round() / 10.0)
}

fn peak_text(peak: f32) -> String {
    match peak_dbfs(peak) {
        Some(db) => format!("{db:.1} dBFS"),
        None => "silent".to_string(),
    }
}

/// What the clock verdict says: `yes (driver = tascam)`, `no (driver = x, graph 44100 Hz)`.
fn clock_text(clock: &ClockVerdict) -> String {
    match clock {
        ClockVerdict::Unknown => "not known yet".to_string(),
        ClockVerdict::BitExact { driver } => format!("yes (driver = {driver})"),
        ClockVerdict::NotBitExact { driver, graph_rate } => {
            format!("no (driver = {driver}, graph {graph_rate} Hz)")
        }
    }
}

fn end_text(end: StopReason) -> &'static str {
    match end {
        StopReason::Requested => "stopped as asked",
        StopReason::DiskFull => "stopped: the disk is nearly full",
        StopReason::DeviceLost => "stopped: the input was lost",
        StopReason::WriteFailed => "stopped: writing failed",
    }
}

fn progress_lines(progress: &RecordingProgress) -> Vec<String> {
    let peaks: Vec<String> = progress
        .peaks
        .iter()
        .enumerate()
        .map(|(n, peak)| format!("ch{} {}", n + 1, peak_text(*peak)))
        .collect();
    vec![
        format!(
            "Recording {} from {} ({})",
            progress.session,
            progress.device,
            format_text(&progress.format)
        ),
        format!(
            "  elapsed: {}",
            duration_text(
                seconds(progress.frames, &progress.format),
                Precision::Seconds
            )
        ),
        format!(
            "  part: {} of {}",
            progress.part,
            progress.parts.max(progress.part)
        ),
        format!("  free space: {}", progress.free),
        format!("  dropped frames: {}", progress.dropped_frames),
        format!("  peak: {}", peaks.join(", ")),
        format!("  clips: {}", progress.clips),
        format!("  bit-exact: {}", clock_text(&progress.clock)),
    ]
}

/// What a session that ended looked like.
pub fn session_lines(summary: &SessionSummary) -> Vec<String> {
    vec![
        format!(
            "Session {} from {}: {} of {} in {}, {}",
            summary.session,
            summary.device,
            duration_text(seconds(summary.frames, &summary.format), Precision::Seconds),
            format_text(&summary.format),
            plural(summary.parts as usize, "part"),
            end_text(summary.end)
        ),
        format!("  dropped frames: {}", summary.dropped_frames),
        format!("  clips: {}", summary.clips),
        format!(
            "  bit-exact: {}",
            if summary.ever_not_exact {
                "no (the graph was off the input's clock at some time)"
            } else {
                "yes"
            }
        ),
    ]
}

/// The lines of `mdma recordings record status`: the session that records, or that nothing does
/// (and how the last one ended).
pub fn capture_lines(status: &CaptureStatus) -> Vec<String> {
    match status {
        CaptureStatus::Recording(progress) => progress_lines(progress),
        CaptureStatus::Idle { last: None } => vec!["Not recording".to_string()],
        CaptureStatus::Idle {
            last: Some(summary),
        } => {
            let mut lines = vec!["Not recording".to_string(), "Last session:".to_string()];
            lines.extend(session_lines(summary).into_iter().map(|l| format!("  {l}")));
            lines
        }
    }
}

/// The lines of `mdma recordings record inputs`: each input, what it offers.
pub fn input_lines(inputs: &[InputInfo]) -> Vec<String> {
    if inputs.is_empty() {
        return vec!["No capture inputs".to_string()];
    }
    inputs
        .iter()
        .flat_map(|input| {
            let rates: Vec<String> = input.offered.rates.iter().map(u32::to_string).collect();
            let mut depths: Vec<SampleBits> = input
                .offered
                .formats
                .iter()
                .filter_map(|format| format.bits())
                .collect();
            depths.sort();
            depths.dedup();
            let depths: Vec<String> = depths.iter().map(|d| format!("{d}-bit")).collect();
            [
                format!("{}  {}", input.name, input.description),
                format!(
                    "  {}; {} Hz; {}",
                    plural(usize::from(input.channels), "channel"),
                    rates.join(", "),
                    if depths.is_empty() {
                        "no format that can be recorded".to_string()
                    } else {
                        depths.join(", ")
                    }
                ),
            ]
        })
        .collect()
}

/// Whether anything records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureState {
    Idle,
    Recording,
}

/// The capture as the CLI's `--json` shows it. What does not apply to the state is `null`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CaptureView {
    pub state: CaptureState,
    pub session: Option<String>,
    pub device: Option<String>,
    pub elapsed_seconds: Option<u64>,
    pub part: Option<u32>,
    pub parts: Option<u32>,
    pub free_bytes: Option<u64>,
    pub dropped_frames: Option<u64>,
    /// The peak of each channel in dBFS to one decimal; `null` for a channel that is silent.
    pub peaks_dbfs: Vec<Option<f64>>,
    pub clips: Option<u64>,
    /// `true` or `false` once the clock is known, else `null`.
    pub bit_exact: Option<bool>,
    /// The words, as `mdma recordings record status` prints them.
    pub lines: Vec<String>,
}

impl CaptureView {
    pub fn new(status: &CaptureStatus) -> Self {
        let lines = capture_lines(status);
        match status {
            CaptureStatus::Idle { .. } => Self {
                state: CaptureState::Idle,
                session: None,
                device: None,
                elapsed_seconds: None,
                part: None,
                parts: None,
                free_bytes: None,
                dropped_frames: None,
                peaks_dbfs: Vec::new(),
                clips: None,
                bit_exact: None,
                lines,
            },
            CaptureStatus::Recording(progress) => Self {
                state: CaptureState::Recording,
                session: Some(progress.session.to_string()),
                device: Some(progress.device.to_string()),
                elapsed_seconds: Some(seconds(progress.frames, &progress.format)),
                part: Some(progress.part),
                parts: Some(progress.parts),
                free_bytes: Some(progress.free.bytes()),
                dropped_frames: Some(progress.dropped_frames),
                peaks_dbfs: progress.peaks.iter().map(|peak| peak_dbfs(*peak)).collect(),
                clips: Some(progress.clips),
                bit_exact: match progress.clock {
                    ClockVerdict::Unknown => None,
                    ClockVerdict::BitExact { .. } => Some(true),
                    ClockVerdict::NotBitExact { .. } => Some(false),
                },
                lines,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_protocol::{InputName, Offered, SampleFormat, SessionId};
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use std::num::NonZeroU32;
    use storage_primitives::ByteSize;

    fn format() -> StreamFormat {
        StreamFormat {
            rate: NonZeroU32::new(48_000).unwrap(),
            channels: 2,
            bits: SampleBits::B24,
        }
    }

    fn progress(clock: ClockVerdict) -> RecordingProgress {
        RecordingProgress {
            session: SessionId::new("20261205T101500Z").unwrap(),
            device: InputName::new("tascam").unwrap(),
            format: format(),
            // 1 h 2 m 6 s of audio.
            frames: 3_726 * 48_000,
            part: 2,
            parts: 2,
            free: ByteSize::new(120_000_000_000),
            dropped_frames: 0,
            peaks: vec![0.5, 0.0],
            clips: 3,
            clock,
        }
    }

    #[test]
    fn a_recording_says_elapsed_part_space_drops_peaks_clips_and_the_clock() {
        let status = CaptureStatus::Recording(progress(ClockVerdict::BitExact {
            driver: "tascam".into(),
        }));
        assert_eq!(
            capture_lines(&status),
            [
                "Recording 20261205T101500Z from tascam (48000 Hz, 24-bit, 2 channels)",
                "  elapsed: 1h02m06s",
                "  part: 2 of 2",
                "  free space: 120.0 GB",
                "  dropped frames: 0",
                "  peak: ch1 -6.0 dBFS, ch2 silent",
                "  clips: 3",
                "  bit-exact: yes (driver = tascam)",
            ]
        );
    }

    #[test]
    fn a_graph_off_the_inputs_clock_says_so_with_its_rate() {
        let status = CaptureStatus::Recording(progress(ClockVerdict::NotBitExact {
            driver: "fosi".into(),
            graph_rate: 44_100,
        }));
        let lines = capture_lines(&status);
        assert_eq!(
            lines.last().unwrap(),
            "  bit-exact: no (driver = fosi, graph 44100 Hz)"
        );
        let unknown = capture_lines(&CaptureStatus::Recording(progress(ClockVerdict::Unknown)));
        assert_eq!(unknown.last().unwrap(), "  bit-exact: not known yet");
    }

    fn summary(end: StopReason, not_exact: bool) -> SessionSummary {
        SessionSummary {
            session: SessionId::new("s1").unwrap(),
            device: InputName::new("tascam").unwrap(),
            format: format(),
            frames: 65 * 48_000,
            parts: 1,
            dropped_frames: 4,
            clips: 0,
            end,
            ever_not_exact: not_exact,
        }
    }

    #[test]
    fn a_session_that_ended_says_how_and_what_was_lost() {
        assert_eq!(
            session_lines(&summary(StopReason::DiskFull, true)),
            [
                "Session s1 from tascam: 1m05s of 48000 Hz, 24-bit, 2 channels in 1 part, stopped: the disk is nearly full",
                "  dropped frames: 4",
                "  clips: 0",
                "  bit-exact: no (the graph was off the input's clock at some time)",
            ]
        );
        let lines = session_lines(&summary(StopReason::Requested, false));
        assert!(lines[0].ends_with("stopped as asked"));
        assert_eq!(lines[3], "  bit-exact: yes");
    }

    #[test]
    fn idle_says_so_and_how_the_last_session_ended() {
        assert_eq!(
            capture_lines(&CaptureStatus::Idle { last: None }),
            ["Not recording"]
        );
        let lines = capture_lines(&CaptureStatus::Idle {
            last: Some(summary(StopReason::Requested, false)),
        });
        assert_eq!(lines[0], "Not recording");
        assert_eq!(lines[1], "Last session:");
        assert!(lines[2].starts_with("  Session s1 from tascam"));
    }

    #[test]
    fn inputs_are_listed_with_their_rates_and_depths() {
        let inputs = [InputInfo {
            name: InputName::new("alsa_input.tascam").unwrap(),
            description: "Tascam DR-40X".into(),
            channels: 2,
            offered: Offered {
                rates: vec![48_000],
                formats: vec![SampleFormat::S24Le, SampleFormat::F32Le],
            },
        }];
        assert_eq!(
            input_lines(&inputs),
            [
                "alsa_input.tascam  Tascam DR-40X",
                "  2 channels; 48000 Hz; 24-bit"
            ]
        );
        assert_eq!(input_lines(&[]), ["No capture inputs"]);
    }

    #[test]
    fn the_view_serializes_to_the_documented_shape() {
        let view = CaptureView::new(&CaptureStatus::Recording(progress(
            ClockVerdict::BitExact {
                driver: "tascam".into(),
            },
        )));
        let value = serde_json::to_value(&view).unwrap();
        assert_eq!(
            value,
            json!({
                "state": "recording",
                "session": "20261205T101500Z",
                "device": "tascam",
                "elapsed_seconds": 3726,
                "part": 2,
                "parts": 2,
                "free_bytes": 120_000_000_000u64,
                "dropped_frames": 0,
                "peaks_dbfs": [-6.0, null],
                "clips": 3,
                "bit_exact": true,
                "lines": view.lines,
            })
        );
        let idle =
            serde_json::to_value(CaptureView::new(&CaptureStatus::Idle { last: None })).unwrap();
        assert_eq!(idle["state"], "idle");
        assert_eq!(idle["session"], json!(null));
        assert_eq!(idle["peaks_dbfs"], json!([]));
        assert_eq!(idle["lines"], json!(["Not recording"]));
        let off = CaptureView::new(&CaptureStatus::Recording(progress(
            ClockVerdict::NotBitExact {
                driver: "x".into(),
                graph_rate: 1,
            },
        )));
        assert_eq!(off.bit_exact, Some(false));
        let unknown = CaptureView::new(&CaptureStatus::Recording(progress(ClockVerdict::Unknown)));
        assert_eq!(unknown.bit_exact, None);
    }
}
