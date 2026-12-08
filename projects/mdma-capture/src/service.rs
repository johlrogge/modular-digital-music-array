//! What mdma-capture answers (#177, ADR-044): it describes itself as the source that can
//! `Capture`, and starts, watches and stops the one session.

use crate::session::Capture;
use source_protocol::{
    Capability, SourceDescription, SourceError, SourceName, SourceRequest, SourceResponse,
    DESCRIBE_PROTO,
};
use std::sync::Arc;

/// What this service answers to `Describe`: the source `capture`, which records an input. It
/// states no facts: what it records is parts in a spool, and a later step imports them.
pub fn description() -> SourceDescription {
    SourceDescription {
        name: SourceName::new("capture").expect("'capture' is a valid source name"),
        version: env!("CARGO_PKG_VERSION").to_string(),
        proto: DESCRIBE_PROTO,
        capabilities: [Capability::Capture].into(),
        writes: [].into(),
        config: None,
    }
}

pub struct CaptureService {
    capture: Arc<Capture>,
}

impl CaptureService {
    pub fn new(capture: Arc<Capture>) -> Self {
        Self { capture }
    }

    /// The answer to one raw request. Every request gets one: on a REP socket a message without
    /// a reply stalls the gateway until its timeout.
    pub fn answer(&self, request: &[u8]) -> SourceResponse {
        let request: SourceRequest = match serde_json::from_slice(request) {
            Ok(request) => request,
            Err(e) => {
                return SourceResponse::Error(SourceError::unsupported(format!(
                    "unparseable request: {e}"
                )))
            }
        };
        let description = description();
        if !description.allows(&request) {
            return SourceResponse::Error(SourceError::unsupported(format!(
                "{:?}",
                request.kind()
            )));
        }
        match request {
            SourceRequest::Ping => SourceResponse::Pong,
            SourceRequest::Describe => SourceResponse::Description(description),
            SourceRequest::Capture(request) => {
                SourceResponse::Capture(self.capture.handle(request))
            }
            // Allowed by a capability this service does not have.
            other => SourceResponse::Error(SourceError::unsupported(format!("{:?}", other.kind()))),
        }
    }

    #[cfg(all(test, feature = "fake-input"))]
    pub fn capture(&self) -> &Capture {
        &self.capture
    }
}

// These tests drive the fake input (`produce`, `lose_device`, `counting_bytes`), which only the
// dev profile has. A production build tests with `--no-default-features`.
#[cfg(all(test, feature = "fake-input"))]
mod tests {
    use super::*;
    use crate::session::Config;
    use capture_protocol::{
        CaptureError, CaptureRequest, CaptureResponse, CaptureStatus, ClockVerdict, SampleBits,
        StopReason,
    };
    use pretty_assertions::assert_eq;
    use std::num::NonZeroU32;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;
    use storage_primitives::ByteSize;
    use tempfile::TempDir;
    use wav_parts::PartCap;

    struct Rig {
        dir: TempDir,
        service: CaptureService,
        free: Arc<AtomicU64>,
        /// The sessions announced as finished, in order.
        announced: Arc<Mutex<Vec<String>>>,
    }

    fn rig() -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let free = Arc::new(AtomicU64::new(ByteSize::from_tb(1).bytes()));
        let probe = Arc::clone(&free);
        let mut config = Config::new(dir.path().join("spool"));
        config.ring_seconds = 6;
        config.cap = PartCap::new(100_000);
        config.free_space =
            Arc::new(move |_: &Path| Ok(ByteSize::new(probe.load(Ordering::SeqCst))));
        config.now = Arc::new(|| "2026-12-05T10:15:00Z".parse().unwrap());
        let announced = Arc::new(Mutex::new(Vec::new()));
        let told = Arc::clone(&announced);
        config.on_finished = Arc::new(move |summary| {
            told.lock().unwrap().push(summary.session.to_string());
        });
        Rig {
            dir,
            service: CaptureService::new(Arc::new(Capture::new(config))),
            free,
            announced,
        }
    }

    impl Rig {
        fn ask(&self, request: CaptureRequest) -> CaptureResponse {
            let bytes = serde_json::to_vec(&SourceRequest::Capture(request)).unwrap();
            match self.service.answer(&bytes) {
                SourceResponse::Capture(response) => response,
                other => panic!("not a capture answer: {other:?}"),
            }
        }

        fn start(&self) -> CaptureResponse {
            self.ask(CaptureRequest::Start {
                device: None,
                rate: NonZeroU32::new(48_000),
                bits: Some(SampleBits::B16),
            })
        }

        fn status(&self) -> CaptureStatus {
            match self.ask(CaptureRequest::Status) {
                CaptureResponse::Status { status, lines } => {
                    // the source words its own status, as the CLI prints it
                    assert_eq!(lines, capture_view::capture_lines(&status));
                    status
                }
                other => panic!("not a status: {other:?}"),
            }
        }

        fn error(response: CaptureResponse) -> CaptureError {
            match response {
                CaptureResponse::Error { error } => error,
                other => panic!("not an error: {other:?}"),
            }
        }

        fn session_dir(&self) -> std::path::PathBuf {
            self.dir.path().join("spool").join("20261205T101500Z")
        }
    }

    #[test]
    fn it_describes_itself_as_the_capture_source_with_nothing_written() {
        let rig = rig();
        let bytes = serde_json::to_vec(&SourceRequest::Describe).unwrap();
        let SourceResponse::Description(description) = rig.service.answer(&bytes) else {
            panic!("not a description");
        };
        assert_eq!(description.name.as_str(), "capture");
        assert_eq!(
            description.capabilities,
            [Capability::Capture].into_iter().collect()
        );
        assert!(description.writes.is_empty());
        assert!(description.config.is_none());
    }

    #[test]
    fn it_answers_ping_and_refuses_what_its_capabilities_do_not_allow() {
        let rig = rig();
        let ask =
            |request: &SourceRequest| rig.service.answer(&serde_json::to_vec(request).unwrap());
        assert!(matches!(ask(&SourceRequest::Ping), SourceResponse::Pong));
        assert!(matches!(
            ask(&SourceRequest::Sync),
            SourceResponse::Error(SourceError::Unsupported { .. })
        ));
        assert!(matches!(
            rig.service.answer(b"not json"),
            SourceResponse::Error(SourceError::Unsupported { .. })
        ));
    }

    #[test]
    fn it_lists_the_inputs_of_the_node() {
        let rig = rig();
        let CaptureResponse::Inputs { inputs } = rig.ask(CaptureRequest::Inputs) else {
            panic!("not inputs");
        };
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].name.as_str(), "fake");
    }

    #[test]
    fn a_session_starts_records_what_the_input_delivers_and_stops_with_a_summary() {
        let rig = rig();
        let CaptureResponse::Status {
            status: CaptureStatus::Recording(started),
            lines,
        } = rig.start()
        else {
            panic!("not recording");
        };
        assert!(lines[0].starts_with("Recording 20261205T101500Z from fake"));
        assert_eq!(started.session.as_str(), "20261205T101500Z");
        assert_eq!(started.device.as_str(), "fake");
        assert_eq!(started.format.rate.get(), 48_000);
        assert_eq!(started.format.bits, SampleBits::B16);
        assert_eq!(started.frames, 0);

        let input = rig.service.capture().input().unwrap();
        assert_eq!(input.produce(100), 100);
        rig.service.capture().pump_now();
        let CaptureStatus::Recording(going) = rig.status() else {
            panic!("not recording");
        };
        assert_eq!(going.frames, 100);
        assert_eq!(going.dropped_frames, 0);
        assert_eq!(
            going.clock,
            ClockVerdict::BitExact {
                driver: "fake".into()
            }
        );
        assert_eq!(going.peaks.len(), 2);

        // Frames still in the ring when the stop comes are written before it closes.
        assert_eq!(input.produce(50), 50);
        let CaptureResponse::Stopped { summary, lines } = rig.ask(CaptureRequest::Stop) else {
            panic!("not stopped");
        };
        assert_eq!(lines, capture_view::session_lines(&summary));
        assert_eq!(summary.frames, 150);
        assert_eq!(summary.parts, 1);
        assert_eq!(summary.end, StopReason::Requested);
        assert!(!summary.ever_not_exact);

        // The part holds the pattern, and the manifest says finished.
        let part = std::fs::read(rig.session_dir().join("20261205T101500Z_0001.wav")).unwrap();
        assert_eq!(
            &part[654..654 + 600],
            &capture_input::counting_bytes(0, 600)[..]
        );
        let manifest = std::fs::read_to_string(rig.session_dir().join("manifest.json")).unwrap();
        assert!(manifest.contains("\"state\": \"finished\""), "{manifest}");
        assert!(manifest.contains("\"end\": \"requested\""), "{manifest}");

        // Idle again, with the session that ended.
        assert_eq!(
            rig.status(),
            CaptureStatus::Idle {
                last: Some(summary)
            }
        );
        assert_eq!(input.produce(1), 0, "the input is stopped");
    }

    #[test]
    fn a_second_start_is_refused_and_a_stop_while_idle_too() {
        let rig = rig();
        assert_eq!(
            Rig::error(rig.ask(CaptureRequest::Stop)),
            CaptureError::NotRecording
        );
        assert!(matches!(rig.start(), CaptureResponse::Status { .. }));
        assert_eq!(Rig::error(rig.start()), CaptureError::AlreadyRecording);
        // The first session is still the one that records.
        assert!(matches!(
            rig.status(),
            CaptureStatus::Recording(progress) if progress.session.as_str() == "20261205T101500Z"
        ));
        assert!(matches!(
            rig.ask(CaptureRequest::Stop),
            CaptureResponse::Stopped { .. }
        ));
        assert_eq!(
            Rig::error(rig.ask(CaptureRequest::Stop)),
            CaptureError::NotRecording
        );
        // `last` survives the refused stop.
        assert!(matches!(
            rig.status(),
            CaptureStatus::Idle { last: Some(_) }
        ));
    }

    #[test]
    fn a_start_that_cannot_be_served_leaves_nothing_behind() {
        let rig = rig();
        let start = |device: Option<&str>, rate: u32| {
            rig.ask(CaptureRequest::Start {
                device: device.map(|d| d.parse().unwrap()),
                rate: NonZeroU32::new(rate),
                bits: None,
            })
        };
        assert_eq!(
            Rig::error(start(Some("nope"), 48_000)),
            CaptureError::NoSuchInput {
                name: "nope".parse().unwrap()
            }
        );
        assert!(matches!(
            Rig::error(start(None, 88_200)),
            CaptureError::UnsupportedFormat { .. }
        ));
        rig.free.store(100, Ordering::SeqCst);
        assert!(matches!(
            Rig::error(start(None, 48_000)),
            CaptureError::NotEnoughSpace { .. }
        ));
        assert_eq!(rig.status(), CaptureStatus::Idle { last: None });
        assert!(!rig.session_dir().exists());
    }

    #[test]
    fn a_session_that_runs_out_of_disk_ends_by_itself_and_stop_says_how() {
        let rig = rig();
        assert!(matches!(rig.start(), CaptureResponse::Status { .. }));
        // The space falls below the 2 GiB floor; the next checkpoint (5 s of audio) sees it.
        rig.free.store(1024, Ordering::SeqCst);
        let input = rig.service.capture().input().unwrap();
        assert_eq!(input.produce(240_000), 240_000);
        rig.service.capture().pump_now();

        let CaptureStatus::Idle { last: Some(last) } = rig.status() else {
            panic!("the session did not end");
        };
        assert_eq!(last.end, StopReason::DiskFull);
        assert_eq!(last.frames, 240_000);
        // The ended session no longer holds the source: a start is refused for the space,
        // not for a session that records.
        assert!(matches!(
            Rig::error(rig.start()),
            CaptureError::NotEnoughSpace { .. }
        ));
    }

    #[test]
    fn a_session_whose_device_goes_away_ends_by_itself_as_device_lost() {
        let rig = rig();
        assert!(matches!(rig.start(), CaptureResponse::Status { .. }));
        let input = rig.service.capture().input().unwrap();
        assert_eq!(input.produce(100), 100);
        input.lose_device();
        rig.service.capture().pump_now();

        // What arrived before the loss is in the parts, and the session says how it ended.
        let CaptureStatus::Idle { last: Some(last) } = rig.status() else {
            panic!("the session did not end");
        };
        assert_eq!(last.end, StopReason::DeviceLost);
        assert_eq!(last.frames, 100);
        let manifest = std::fs::read_to_string(rig.session_dir().join("manifest.json")).unwrap();
        assert!(manifest.contains("\"end\": \"device_lost\""), "{manifest}");
        assert!(manifest.contains("\"state\": \"finished\""), "{manifest}");
        assert!(input.is_stopped(), "the lost input is stopped");

        // The source is free for a new session (the id is taken, but not by a recording).
        assert!(!matches!(
            Rig::error(rig.start()),
            CaptureError::AlreadyRecording
        ));
    }

    #[test]
    fn a_stopped_session_is_announced_once_its_manifest_is_final() {
        let rig = rig();
        rig.start();
        assert_eq!(*rig.announced.lock().unwrap(), Vec::<String>::new());
        rig.ask(CaptureRequest::Stop);
        assert_eq!(*rig.announced.lock().unwrap(), ["20261205T101500Z"]);
        // The manifest it was announced with is final.
        let manifest = std::fs::read_to_string(rig.session_dir().join("manifest.json")).unwrap();
        assert!(manifest.contains("\"state\": \"finished\""), "{manifest}");
        // A refused stop announces nothing more.
        rig.ask(CaptureRequest::Stop);
        assert_eq!(rig.announced.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_session_that_ends_by_itself_is_closed_and_announced_without_a_client() {
        let rig = rig();
        rig.start();
        rig.free.store(1024, Ordering::SeqCst);
        let input = rig.service.capture().input().unwrap();
        input.produce(240_000);
        rig.service.capture().pump_now();
        // The writer ended it, but nobody has asked: the manifest is not final yet.
        assert_eq!(*rig.announced.lock().unwrap(), Vec::<String>::new());

        rig.service.capture().tidy();
        assert_eq!(*rig.announced.lock().unwrap(), ["20261205T101500Z"]);
        let manifest = std::fs::read_to_string(rig.session_dir().join("manifest.json")).unwrap();
        assert!(manifest.contains("\"state\": \"finished\""), "{manifest}");
        assert!(manifest.contains("\"end\": \"disk_full\""), "{manifest}");
        // Tidying again finds nothing to close.
        rig.service.capture().tidy();
        assert_eq!(rig.announced.lock().unwrap().len(), 1);
    }

    #[test]
    fn stop_after_the_session_ended_by_itself_answers_with_how_it_ended() {
        let rig = rig();
        rig.start();
        rig.free.store(1024, Ordering::SeqCst);
        let input = rig.service.capture().input().unwrap();
        input.produce(240_000);
        rig.service.capture().pump_now();
        let CaptureResponse::Stopped { summary, .. } = rig.ask(CaptureRequest::Stop) else {
            panic!("not stopped");
        };
        assert_eq!(summary.end, StopReason::DiskFull);
        assert_eq!(
            Rig::error(rig.ask(CaptureRequest::Stop)),
            CaptureError::NotRecording
        );
    }
}
