//! How a render of a recording goes, in words: the status the node answers, as the CLI's live
//! line and the console's progress show it.

use crate::duration::{duration_text, Precision};
use crate::export::{clamped_warning, found_note, level_text};
use library_ipc_protocol::RecordingInfo;
use recordings_facts::download_file_name;
use recordings_protocol::{RenderPhase, RenderProgress, RenderStatus};
use serde::Serialize;
use std::time::Duration;

/// The word for what the render is doing: its live line's word, and what the live line is keyed on.
pub fn phase_word(phase: RenderPhase) -> &'static str {
    match phase {
        RenderPhase::Preparing => "preparing",
        RenderPhase::Measuring => "measuring",
        RenderPhase::Mastering => "mastering",
        RenderPhase::Transcoding => "transcoding",
    }
}

/// How much of the phase is done, in whole percent. The transcoding is one step for ffmpeg, which
/// reports no progress of its own, so it has none; nor has a phase before the frames are counted.
pub fn percent(progress: &RenderProgress) -> Option<u8> {
    if progress.phase == RenderPhase::Transcoding || progress.frames_total == 0 {
        return None;
    }
    let percent =
        (u128::from(progress.frames_done) * 100 / u128::from(progress.frames_total)).min(100);
    // At most 100, by the `min`.
    Some(percent as u8)
}

/// The text for the render as it is: `mastering 41%  ~3m10s left`.
pub fn progress_text(progress: &RenderProgress, left: Option<u64>) -> String {
    let mut text = phase_word(progress.phase).to_string();
    if let Some(percent) = percent(progress) {
        text.push_str(&format!(" {percent}%"));
    }
    if let Some(seconds) = left {
        text.push_str(&format!(
            "  ~{} left",
            duration_text(seconds, Precision::Minutes)
        ));
    }
    text
}

/// The time left of the phase the render is in, from what a watcher has seen of its frame
/// count: an average over the looks since the phase began, which is steady enough not to jump.
#[derive(Debug, Default)]
pub struct PhaseEta {
    /// The phase of the first look, and the frames done and the time then.
    first: Option<(RenderPhase, u64, Duration)>,
}

impl PhaseEta {
    /// Seconds left of the phase at `now`, once two looks tell a speed.
    pub fn observe(&mut self, now: Duration, progress: &RenderProgress) -> Option<u64> {
        if self.first.is_none_or(|(phase, ..)| phase != progress.phase) {
            self.first = Some((progress.phase, progress.frames_done, now));
        }
        let (_, first_done, first_at) = self.first?;
        let gained = progress
            .frames_done
            .checked_sub(first_done)
            .filter(|gained| *gained > 0)?;
        let took = now.checked_sub(first_at).filter(|took| !took.is_zero())?;
        let left = progress.frames_total.saturating_sub(progress.frames_done);
        let seconds = (took.as_secs_f64() * left as f64 / gained as f64).round() as u64;
        (seconds > 0).then_some(seconds)
    }
}

/// Where the render is, as a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderState {
    Idle,
    Running,
    Finished,
    Stopped,
    Failed,
}

/// The render as the console shows it. What does not apply to the state is `null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RenderView {
    pub state: RenderState,
    /// What it is doing (`mastering`), while it has come far enough to say.
    pub phase: Option<&'static str>,
    pub percent: Option<u8>,
    /// Seconds left of the phase, when the watcher has seen enough to tell.
    pub eta_seconds: Option<u64>,
    /// The whole line while it runs: `mastering 41%  ~3m10s left`.
    pub text: Option<String>,
    /// What a render that ended well made and did to the level.
    pub finished: Option<String>,
    /// Why a render that ended badly did.
    pub failed: Option<String>,
    /// The name the file is downloaded under, once it is made.
    pub download_name: Option<String>,
}

impl RenderView {
    /// The view of `status`. `recording` names the file that a finished render made, and `eta` is
    /// what a [`PhaseEta`] made of the looks at a running one.
    pub fn new(status: &RenderStatus, recording: Option<&RecordingInfo>, eta: Option<u64>) -> Self {
        let blank = Self {
            state: RenderState::Idle,
            phase: None,
            percent: None,
            eta_seconds: None,
            text: None,
            finished: None,
            failed: None,
            download_name: None,
        };
        let progressing = |state, progress: &RenderProgress| Self {
            state,
            phase: Some(phase_word(progress.phase)),
            percent: percent(progress),
            ..Self::clone(&blank)
        };
        match status {
            RenderStatus::Idle => blank,
            RenderStatus::Running(progress) => Self {
                eta_seconds: eta,
                text: Some(progress_text(progress, eta)),
                ..progressing(RenderState::Running, progress)
            },
            RenderStatus::Stopped(progress) => progressing(RenderState::Stopped, progress),
            RenderStatus::Failed { error, progress } => Self {
                state: RenderState::Failed,
                failed: Some(error.to_string()),
                ..progress.as_ref().map_or_else(
                    || Self::clone(&blank),
                    |progress| progressing(RenderState::Failed, progress),
                )
            },
            RenderStatus::Finished(done) => {
                let mut finished =
                    format!("{}{}; {}", done.bytes, found_note(done), level_text(done));
                if let Some(warning) = clamped_warning(done) {
                    finished.push_str(&format!("; {warning}"));
                }
                Self {
                    state: RenderState::Finished,
                    finished: Some(finished),
                    download_name: recording.map(|info| {
                        download_file_name(
                            &info.metadata,
                            info.recorded.as_ref(),
                            done.format.extension(),
                        )
                    }),
                    ..blank
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_transcoder::ExportFormat;
    use library_ipc_protocol::RecordingId;
    use pretty_assertions::assert_eq;
    use recordings_protocol::{ExportKey, Gain, Normalize, RenderDone, RenderError};
    use serde_json::json;
    use storage_primitives::ByteSize;

    fn recording_id() -> RecordingId {
        "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap()
    }

    fn progress(phase: RenderPhase, done: u64, total: u64) -> RenderProgress {
        RenderProgress {
            recording: recording_id(),
            format: ExportFormat::RECORDING_DEFAULT,
            normalize: Normalize::default(),
            phase,
            frames_done: done,
            frames_total: total,
            started_at: "2026-12-03T10:00:00Z".parse().unwrap(),
        }
    }

    fn done() -> RenderDone {
        RenderDone {
            recording: recording_id(),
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

    fn info() -> RecordingInfo {
        serde_json::from_value(json!({
            "id": "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9",
            "recorded": {"At": "2026-03-14T23:11:37"},
            "origin": null,
            "parts": [],
            "duration_ms": null,
            "continuation_missing": false,
            "metadata": {"title": "Friday night", "artist": "DJ Roger"},
        }))
        .unwrap()
    }

    #[test]
    fn the_progress_text_says_the_phase_the_percent_and_the_time_left_when_known() {
        assert_eq!(
            progress_text(&progress(RenderPhase::Mastering, 41, 100), Some(190)),
            "mastering 41%  ~3m10s left"
        );
        assert_eq!(
            progress_text(&progress(RenderPhase::Measuring, 0, 100), None),
            "measuring 0%"
        );
        assert_eq!(
            progress_text(&progress(RenderPhase::Preparing, 0, 0), None),
            "preparing"
        );
        // ffmpeg reports no progress: no percentage to be wrong about.
        assert_eq!(
            progress_text(&progress(RenderPhase::Transcoding, 0, 100), None),
            "transcoding"
        );
        // A count past the total is whole, not more.
        assert_eq!(
            progress_text(&progress(RenderPhase::Mastering, 150, 100), None),
            "mastering 100%"
        );
    }

    #[test]
    fn the_time_left_comes_from_the_frames_gained_since_the_phase_began() {
        let mut eta = PhaseEta::default();
        let at = Duration::from_secs;
        assert_eq!(
            eta.observe(at(0), &progress(RenderPhase::Mastering, 10, 100)),
            None
        );
        // 40 frames in 2 s, 50 to go: 2.5 s, rounded.
        assert_eq!(
            eta.observe(at(2), &progress(RenderPhase::Mastering, 50, 100)),
            Some(3)
        );
        // Another phase starts the average again.
        assert_eq!(
            eta.observe(at(4), &progress(RenderPhase::Transcoding, 0, 100)),
            None
        );
        assert_eq!(
            eta.observe(at(6), &progress(RenderPhase::Transcoding, 0, 100)),
            None
        );
        // Nothing left is not said as "0 s".
        let mut eta = PhaseEta::default();
        eta.observe(at(0), &progress(RenderPhase::Mastering, 0, 100));
        assert_eq!(
            eta.observe(at(2), &progress(RenderPhase::Mastering, 100, 100)),
            None
        );
    }

    #[test]
    fn idle_says_nothing() {
        let view = RenderView::new(&RenderStatus::Idle, None, None);
        assert_eq!(view.state, RenderState::Idle);
        assert_eq!(view.phase, None);
        assert_eq!(view.text, None);
    }

    #[test]
    fn a_running_render_says_its_phase_percent_and_time_left_for_each_phase() {
        for (phase, word, percent, text) in [
            (RenderPhase::Preparing, "preparing", None, "preparing"),
            (
                RenderPhase::Measuring,
                "measuring",
                Some(41),
                "measuring 41%",
            ),
            (
                RenderPhase::Mastering,
                "mastering",
                Some(41),
                "mastering 41%",
            ),
            (RenderPhase::Transcoding, "transcoding", None, "transcoding"),
        ] {
            // Preparing has counted no frames yet.
            let total = if phase == RenderPhase::Preparing {
                0
            } else {
                100
            };
            let view = RenderView::new(
                &RenderStatus::Running(progress(phase, 41, total)),
                None,
                None,
            );
            assert_eq!(view.state, RenderState::Running);
            assert_eq!(view.phase, Some(word));
            assert_eq!(view.percent, percent, "{word}");
            assert_eq!(view.text.as_deref(), Some(text));
            assert_eq!(view.eta_seconds, None);
        }
        let view = RenderView::new(
            &RenderStatus::Running(progress(RenderPhase::Mastering, 41, 100)),
            None,
            Some(190),
        );
        assert_eq!(view.eta_seconds, Some(190));
        assert_eq!(view.text.as_deref(), Some("mastering 41%  ~3m10s left"));
    }

    #[test]
    fn a_finished_render_says_what_it_made_and_names_the_download() {
        let view = RenderView::new(&RenderStatus::Finished(done()), Some(&info()), None);
        assert_eq!(view.state, RenderState::Finished);
        assert_eq!(
            view.finished.as_deref(),
            Some("1.4 GB; Level unchanged (peak already at or above -1 dBFS)")
        );
        assert_eq!(
            view.download_name.as_deref(),
            Some("DJ Roger - Friday night.flac")
        );
        assert_eq!(view.failed, None);
    }

    #[test]
    fn a_finished_render_says_when_it_was_found_and_when_it_clamped() {
        let found = RenderDone {
            cached: true,
            clamped: 12,
            ..done()
        };
        let view = RenderView::new(&RenderStatus::Finished(found), None, None);
        let text = view.finished.unwrap();
        assert!(
            text.starts_with("1.4 GB (rendered before, found); "),
            "{text}"
        );
        assert!(
            text.contains("12 samples had to be brought back into range"),
            "{text}"
        );
        // Nothing to name the file after.
        assert_eq!(view.download_name, None);
    }

    #[test]
    fn a_failed_render_says_why_and_keeps_how_far_it_came() {
        let view = RenderView::new(
            &RenderStatus::Failed {
                error: RenderError::NoParts,
                progress: Some(progress(RenderPhase::Mastering, 10, 100)),
            },
            None,
            None,
        );
        assert_eq!(view.state, RenderState::Failed);
        assert_eq!(
            view.failed.as_deref(),
            Some("the recording has no parts to render")
        );
        assert_eq!(view.phase, Some("mastering"));
        assert_eq!(view.text, None);
        let early = RenderView::new(
            &RenderStatus::Failed {
                error: RenderError::AlreadyRunning,
                progress: None,
            },
            None,
            None,
        );
        assert_eq!(early.phase, None);
        assert_eq!(early.failed.as_deref(), Some("a render is already running"));
    }

    #[test]
    fn a_stopped_render_keeps_how_far_it_came() {
        let view = RenderView::new(
            &RenderStatus::Stopped(progress(RenderPhase::Measuring, 50, 100)),
            None,
            None,
        );
        assert_eq!(view.state, RenderState::Stopped);
        assert_eq!(view.phase, Some("measuring"));
        assert_eq!(view.percent, Some(50));
    }

    #[test]
    fn the_view_serializes_to_the_shape_the_console_reads() {
        assert_eq!(
            serde_json::to_value(RenderView::new(
                &RenderStatus::Running(progress(RenderPhase::Mastering, 41, 100)),
                None,
                Some(190)
            ))
            .unwrap(),
            json!({
                "state": "running",
                "phase": "mastering",
                "percent": 41,
                "eta_seconds": 190,
                "text": "mastering 41%  ~3m10s left",
                "finished": null,
                "failed": null,
                "download_name": null,
            })
        );
        assert_eq!(
            serde_json::to_value(RenderView::new(
                &RenderStatus::Finished(done()),
                Some(&info()),
                None
            ))
            .unwrap(),
            json!({
                "state": "finished",
                "phase": null,
                "percent": null,
                "eta_seconds": null,
                "text": null,
                "finished": "1.4 GB; Level unchanged (peak already at or above -1 dBFS)",
                "failed": null,
                "download_name": "DJ Roger - Friday night.flac",
            })
        );
    }
}
