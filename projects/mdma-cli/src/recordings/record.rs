//! `mdma recordings record`: recording a live input on the node (#177). The node's capture
//! source (found by its `Capture` capability, not its name) records the input as WAV parts in
//! its spool and goes on without this command, so `start` returns at once and `stop` ends it.
//! The words are the shared `recordings_view`'s, which the console will show too.

use crate::ctx::Ctx;
use crate::recordings::JsonArg;
use crate::source::{source_call, source_with};
use capture_protocol::{
    CaptureRequest, CaptureResponse, CaptureStatus, InputInfo, InputName, SampleBits,
    SessionSummary,
};
use color_eyre::eyre::eyre;
use color_eyre::Result;
use hicli::Arg;
use mdma_client::{SourceClient, SourceName};
use recordings_view::{capture_lines, input_lines, session_lines, CaptureView};
use source_protocol::{Capability, SourceRequest, SourceResponse};
use std::num::NonZeroU32;
use std::time::Duration;

/// How long a request to the capture source may take: a stop waits for the last part to be
/// written and made durable.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(30);

/// The input to record (default: the node's only input)
///
/// A name as `mdma recordings record inputs` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "device", metavar = "INPUT")]
pub(crate) struct DeviceArg(pub Option<InputName>);

/// The sample rate in Hz (default: the highest the input offers, up to 96000)
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "rate", metavar = "HZ")]
pub(crate) struct RateArg(pub Option<NonZeroU32>);

/// The sample depth: 16, 24 or 32 bits (default: the deepest the input offers)
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "bits", metavar = "BITS")]
pub(crate) struct BitsArg(pub Option<SampleBits>);

#[derive(Debug, PartialEq, Arg)]
pub(crate) struct StartArgs {
    device: DeviceArg,
    rate: RateArg,
    bits: BitsArg,
}

impl StartArgs {
    fn request(self) -> CaptureRequest {
        CaptureRequest::Start {
            device: self.device.0,
            rate: self.rate.0,
            bits: self.bits.0,
        }
    }
}

/// Send a capture request to the source `name`, and read its answer: an error answer is the
/// failure, in the node's words.
fn capture_call(
    source: &SourceClient,
    name: &SourceName,
    request: CaptureRequest,
) -> Result<CaptureResponse> {
    let answer =
        source_call(
            source,
            name,
            &SourceRequest::Capture(request),
            |response| match response {
                SourceResponse::Capture(response) => Some(response),
                _ => None,
            },
        )?;
    match answer {
        CaptureResponse::Error { error } => Err(eyre!("{error}")),
        other => Ok(other),
    }
}

fn another_kind(asked: &str) -> color_eyre::Report {
    eyre!("the node answered {asked} with the answer to another kind of request")
}

fn status_of(response: CaptureResponse) -> Result<CaptureStatus> {
    match response {
        CaptureResponse::Status { status, .. } => Ok(status),
        _ => Err(another_kind("a status request")),
    }
}

fn summary_of(response: CaptureResponse) -> Result<SessionSummary> {
    match response {
        CaptureResponse::Stopped { summary, .. } => Ok(summary),
        _ => Err(another_kind("a stop request")),
    }
}

fn inputs_of(response: CaptureResponse) -> Result<Vec<InputInfo>> {
    match response {
        CaptureResponse::Inputs { inputs } => Ok(inputs),
        _ => Err(another_kind("an inputs request")),
    }
}

/// What `start` prints: the session that records, and how to end it.
fn start_text(
    source: &SourceClient,
    name: &SourceName,
    request: CaptureRequest,
    command: &dyn Fn(&str) -> String,
) -> Result<String> {
    let status = status_of(capture_call(source, name, request)?)?;
    let mut lines = capture_lines(&status);
    if matches!(status, CaptureStatus::Recording(_)) {
        lines.push(format!(
            "It goes on without this command; `{}` ends it.",
            command("recordings record stop")
        ));
    }
    Ok(lines.join("\n"))
}

/// What `stop` prints: how the session went.
fn stop_text(source: &SourceClient, name: &SourceName) -> Result<String> {
    let summary = summary_of(capture_call(source, name, CaptureRequest::Stop)?)?;
    let mut lines = session_lines(&summary);
    lines.push(
        "The node takes the recording in by itself: it shows up under recordings once its \
         takes are proved, which takes a while for a long session."
            .to_string(),
    );
    Ok(lines.join("\n"))
}

/// What `status` prints: the lines, or with `--json` the view the console shows.
fn status_text(source: &SourceClient, name: &SourceName, json: JsonArg) -> Result<String> {
    let status = status_of(capture_call(source, name, CaptureRequest::Status)?)?;
    if json.0 {
        return Ok(serde_json::to_string_pretty(&CaptureView::new(&status))?);
    }
    Ok(capture_lines(&status).join("\n"))
}

/// What `inputs` prints.
fn inputs_text(source: &SourceClient, name: &SourceName) -> Result<String> {
    let inputs = inputs_of(capture_call(source, name, CaptureRequest::Inputs)?)?;
    Ok(input_lines(&inputs).join("\n"))
}

/// Start recording an input on the node
///
/// The node records the input as WAV parts, bit for bit what the device delivers: no
/// resampling, no gain. With no --device the node's only input is recorded; --rate and --bits
/// choose from what the input offers, and a request it does not offer is refused. The session
/// runs on the node without this command (the parts are in its capture spool, and it is stopped
/// at 2 GiB of free space): `mdma recordings record status` shows how it goes, and `mdma
/// recordings record stop` ends it. One session runs at a time.
///
/// # Examples
///
/// ```sh
/// mdma recordings record start
/// mdma recordings record start --device alsa_input.usb-TASCAM --rate 48000 --bits 24
/// ```
#[hicli::command]
pub(crate) fn start(args: StartArgs, ctx: &Ctx) -> Result<()> {
    let (name, source) = source_with(ctx, Capability::Capture, Some(CAPTURE_TIMEOUT))?;
    let text = start_text(&source, &name, args.request(), &|rest| ctx.command(rest))?;
    println!("{text}");
    Ok(())
}

/// Stop the recording
///
/// What the node holds of the audio is written first, then the last part is closed. Shows how
/// the session went: its length, parts, frames lost and samples at full scale. The node then
/// takes the session in as a recording by itself.
///
/// # Examples
///
/// ```sh
/// mdma recordings record stop
/// ```
#[hicli::command]
pub(crate) fn stop(ctx: &Ctx) -> Result<()> {
    let (name, source) = source_with(ctx, Capability::Capture, Some(CAPTURE_TIMEOUT))?;
    println!("{}", stop_text(&source, &name)?);
    Ok(())
}

/// Show how the recording is going
///
/// How long it has run, the part being written, the free space, frames lost, the peak of each
/// channel in dBFS, samples at full scale, and whether the recording is bit-exact (the capture
/// device's own clock drove it). When nothing records, how the last session ended.
///
/// # Arguments
///
/// * `json` - Print the status as JSON, for scripts
///
/// # Examples
///
/// ```sh
/// mdma recordings record status
/// mdma recordings record status --json
/// ```
#[hicli::command]
pub(crate) fn status(json: JsonArg, ctx: &Ctx) -> Result<()> {
    let (name, source) = source_with(ctx, Capability::Capture, Some(CAPTURE_TIMEOUT))?;
    println!("{}", status_text(&source, &name, json)?);
    Ok(())
}

/// List the inputs the node can record
///
/// Each input's name (for --device), what it is, its channels, rates and depths.
///
/// # Examples
///
/// ```sh
/// mdma recordings record inputs
/// ```
#[hicli::command]
pub(crate) fn inputs(ctx: &Ctx) -> Result<()> {
    let (name, source) = source_with(ctx, Capability::Capture, Some(CAPTURE_TIMEOUT))?;
    println!("{}", inputs_text(&source, &name)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctx::node_command;
    use crate::test_support::{
        ctx_with_sources, failure_text, fake_source_answering, help, parses, run_arg, usage_error,
    };
    use capture_protocol::{
        CaptureError, ClockVerdict, Offered, RecordingProgress, SampleFormat, SessionId,
        StopReason, StreamFormat,
    };
    use pretty_assertions::assert_eq;
    use storage_primitives::ByteSize;

    fn format() -> StreamFormat {
        StreamFormat {
            rate: NonZeroU32::new(48_000).unwrap(),
            channels: 2,
            bits: SampleBits::B24,
        }
    }

    fn progress() -> RecordingProgress {
        RecordingProgress {
            session: SessionId::new("s1").unwrap(),
            device: InputName::new("tascam").unwrap(),
            format: format(),
            frames: 65 * 48_000,
            part: 1,
            parts: 1,
            free: ByteSize::new(5_000_000_000),
            dropped_frames: 0,
            peaks: vec![0.5, 0.25],
            clips: 0,
            clock: ClockVerdict::BitExact {
                driver: "tascam".into(),
            },
        }
    }

    fn summary() -> SessionSummary {
        SessionSummary {
            session: SessionId::new("s1").unwrap(),
            device: InputName::new("tascam").unwrap(),
            format: format(),
            frames: 65 * 48_000,
            parts: 1,
            dropped_frames: 0,
            clips: 0,
            end: StopReason::Requested,
            ever_not_exact: false,
        }
    }

    /// A node whose capture source answers with `answer`; what `with` made of it, and the
    /// capture requests the source got.
    fn against<R>(
        answer: impl Fn(CaptureRequest) -> CaptureResponse + Send + 'static,
        with: impl FnOnce(&SourceClient, &SourceName) -> R,
    ) -> (R, Vec<CaptureRequest>) {
        let dir = crate::test_support::sources_dir();
        let received = fake_source_answering(
            dir.path(),
            "capture",
            &[Capability::Capture],
            move |request| match request {
                SourceRequest::Capture(request) => SourceResponse::Capture(answer(request)),
                other => panic!("the CLI asked for something else: {other:?}"),
            },
        );
        let (name, source) =
            source_with(&ctx_with_sources(dir.path()), Capability::Capture, None).unwrap();
        let said = with(&source, &name);
        let requests = received
            .try_iter()
            .map(|bytes| match serde_json::from_slice(&bytes).unwrap() {
                SourceRequest::Capture(request) => request,
                other => panic!("not a capture request: {other:?}"),
            })
            .collect();
        (said, requests)
    }

    fn recording() -> impl Fn(CaptureRequest) -> CaptureResponse + Send + 'static {
        |_| CaptureResponse::Status {
            status: CaptureStatus::Recording(progress()),
            lines: vec![],
        }
    }

    #[test]
    fn start_sends_what_was_typed_and_says_how_to_stop() {
        let args = run_arg::<StartArgs>(&["--device", "tascam", "--rate", "96000", "--bits", "24"])
            .unwrap();
        let (text, requests) = against(recording(), |source, name| {
            start_text(source, name, args.request(), &|rest| {
                node_command(None, rest)
            })
        });
        assert_eq!(
            requests,
            [CaptureRequest::Start {
                device: Some("tascam".parse().unwrap()),
                rate: NonZeroU32::new(96_000),
                bits: Some(SampleBits::B24),
            }]
        );
        let text = text.unwrap();
        assert!(
            text.starts_with("Recording s1 from tascam (48000 Hz, 24-bit, 2 channels)\n"),
            "{text}"
        );
        assert!(text.contains("bit-exact: yes (driver = tascam)"), "{text}");
        assert!(
            text.ends_with(
                "It goes on without this command; `mdma recordings record stop` ends it."
            ),
            "{text}"
        );
    }

    #[test]
    fn start_without_options_asks_for_the_defaults_and_names_the_node_in_its_hint() {
        let args = run_arg::<StartArgs>(&[]).unwrap();
        let node = "pi:5555".parse().unwrap();
        let (text, requests) = against(recording(), |source, name| {
            start_text(source, name, args.request(), &|rest| {
                node_command(Some(&node), rest)
            })
        });
        assert_eq!(
            requests,
            [CaptureRequest::Start {
                device: None,
                rate: None,
                bits: None
            }]
        );
        assert!(text
            .unwrap()
            .contains("`mdma --node pi:5555 recordings record stop`"),);
    }

    #[test]
    fn a_refusal_is_the_failure_in_the_nodes_words() {
        let (text, _) = against(
            |_| CaptureResponse::Error {
                error: CaptureError::AlreadyRecording,
            },
            |source, name| {
                start_text(source, name, CaptureRequest::Status, &|rest| {
                    rest.to_string()
                })
            },
        );
        assert_eq!(failure_text(text), "a session is already recording");
        let (text, _) = against(
            |_| CaptureResponse::Error {
                error: CaptureError::NotRecording,
            },
            stop_text,
        );
        assert_eq!(failure_text(text), "nothing is recording");
    }

    #[test]
    fn a_start_refused_for_the_sink_rate_says_which_sink_and_what_to_do() {
        let (text, _) = against(
            |_| CaptureResponse::Error {
                error: CaptureError::SinkAtOtherRate {
                    sink: "alsa_output.dac".into(),
                    sink_rate: 44_100,
                    rate: 48_000,
                },
            },
            |source, name| {
                start_text(source, name, CaptureRequest::Status, &|rest| {
                    rest.to_string()
                })
            },
        );
        assert_eq!(
            failure_text(text),
            "cannot record at 48000 Hz: the device's playback sink alsa_output.dac is open at \
             44100 Hz; stop playback on it first"
        );
    }

    #[test]
    fn stop_says_how_the_session_went() {
        let (text, requests) = against(
            |_| CaptureResponse::Stopped {
                summary: summary(),
                lines: vec![],
            },
            stop_text,
        );
        assert_eq!(requests, [CaptureRequest::Stop]);
        let text = text.unwrap();
        assert!(
            text.starts_with(
                "Session s1 from tascam: 1m05s of 48000 Hz, 24-bit, 2 channels in 1 part, stopped as asked\n"
            ),
            "{text}"
        );
        assert!(text.contains("dropped frames: 0"), "{text}");
        assert!(
            text.contains("shows up under recordings once its takes are proved"),
            "{text}"
        );
    }

    #[test]
    fn status_prints_the_lines_or_the_view_as_json() {
        let (lines, requests) = against(recording(), |source, name| {
            status_text(source, name, JsonArg(false))
        });
        assert_eq!(requests, [CaptureRequest::Status]);
        let lines = lines.unwrap();
        assert!(lines.contains("  elapsed: 1m05s"), "{lines}");
        assert!(
            lines.contains("  peak: ch1 -6.0 dBFS, ch2 -12.0 dBFS"),
            "{lines}"
        );

        let (json, _) = against(recording(), |source, name| {
            status_text(source, name, JsonArg(true))
        });
        let value: serde_json::Value = serde_json::from_str(&json.unwrap()).unwrap();
        assert_eq!(value["state"], "recording");
        assert_eq!(value["elapsed_seconds"], 65);
        assert_eq!(value["bit_exact"], true);
        assert_eq!(value["peaks_dbfs"], serde_json::json!([-6.0, -12.0]));
    }

    #[test]
    fn status_of_an_idle_node_says_so() {
        let (text, _) = against(
            |_| CaptureResponse::Status {
                status: CaptureStatus::Idle { last: None },
                lines: vec![],
            },
            |source, name| status_text(source, name, JsonArg(false)),
        );
        assert_eq!(text.unwrap(), "Not recording");
    }

    #[test]
    fn inputs_lists_what_the_node_can_record() {
        let (text, requests) = against(
            |_| CaptureResponse::Inputs {
                inputs: vec![InputInfo {
                    name: InputName::new("tascam").unwrap(),
                    description: "Tascam DR-40X".into(),
                    channels: 2,
                    offered: Offered {
                        rates: vec![48_000],
                        formats: vec![SampleFormat::S24Le],
                    },
                }],
            },
            inputs_text,
        );
        assert_eq!(requests, [CaptureRequest::Inputs]);
        assert_eq!(
            text.unwrap(),
            "tascam  Tascam DR-40X\n  2 channels; 48000 Hz; 24-bit"
        );
    }

    #[test]
    fn an_answer_to_another_kind_of_request_is_a_failure() {
        let (text, _) = against(
            |_| CaptureResponse::Inputs { inputs: vec![] },
            |source, name| status_text(source, name, JsonArg(false)),
        );
        assert!(failure_text(text).contains("another kind of request"));
    }

    #[test]
    fn a_node_without_a_capture_source_says_so() {
        let none = crate::test_support::sources_dir();
        let ctx = ctx_with_sources(none.path());
        let args = run_arg::<StartArgs>(&[]).unwrap();
        let failure = failure_text(start(args, &ctx));
        assert!(
            failure.contains("no source on this node has the 'capture' capability"),
            "{failure}"
        );
    }

    #[test]
    fn the_commands_parse_and_refuse_a_depth_or_rate_that_cannot_be() {
        assert_eq!(
            parses(&[
                "recordings",
                "record",
                "start",
                "--device",
                "x",
                "--rate",
                "96000",
                "--bits",
                "24"
            ]),
            ["recordings", "record", "start"]
        );
        assert_eq!(
            parses(&["recordings", "record", "start"]),
            ["recordings", "record", "start"]
        );
        assert_eq!(
            parses(&["recordings", "record", "stop"]),
            ["recordings", "record", "stop"]
        );
        assert_eq!(
            parses(&["recordings", "record", "status", "--json"]),
            ["recordings", "record", "status"]
        );
        assert_eq!(
            parses(&["recordings", "record", "inputs"]),
            ["recordings", "record", "inputs"]
        );
        for bad in [
            &["recordings", "record", "start", "--bits", "20"][..],
            &["recordings", "record", "start", "--rate", "0"],
            &["recordings", "record", "start", "--rate", "fast"],
            &["recordings", "record", "stop", "--json"],
        ] {
            usage_error(bad);
        }
    }

    #[test]
    fn help_lists_the_four_commands_and_the_status_json_row_is_about_the_status() {
        let group = help(&["recordings", "record", "--help"]);
        for command in ["start", "stop", "status", "inputs"] {
            assert!(group.contains(command), "{command}: {group}");
        }
        let status = help(&["recordings", "record", "status", "--help"]);
        assert!(status.contains("Print the status as JSON"), "{status}");
        assert!(status.contains("Examples:"), "{status}");
        let start = help(&["recordings", "record", "start", "--help"]);
        for option in ["--device", "--rate", "--bits"] {
            assert!(start.contains(option), "{option}: {start}");
        }
    }
}
