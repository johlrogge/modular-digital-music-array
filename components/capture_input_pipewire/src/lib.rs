//! The PipeWire capture input: the production one of the `capture-input` interface (#177,
//! ADR-044). The fake of the dev profile has the same free functions, [`list_inputs`] and
//! [`open`], and the same [`CaptureInput`] with `clock` and `stop`.
//!
//! - [`list_inputs`]: the audio sources of the graph, as `pw-dump` tells them.
//! - [`open`]: a capture stream on one of them, in exactly the format asked for, delivering
//!   into the session's ring from PipeWire's process callback. It returns once the stream runs.
//! - [`CaptureInput::clock`]: whether the graph ran on the device's own clock at the recorded
//!   rate, from what the callbacks reported (the clock's driver and the graph's rate).
//! - A device that goes away (the stream's state, or two seconds without a buffer) sets
//!   `RtCounters::set_device_lost`, and the session's writer ends the session with it.

mod conflict;
mod offered;
mod props;
mod stream;
mod verdict;
mod watch;

use capture_protocol::{ClockVerdict, InputInfo};
use capture_session::{InputError, OpenSpec, Producer, RtCounters};
use pipewire_dump::{parse_nodes, run_pw_dump, NodeInfo};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use tracing::warn;
use verdict::{ClockJudge, Graph};

/// The inputs of the node: the audio sources PipeWire has now. None when PipeWire cannot be
/// asked (the cause is logged).
pub fn list_inputs() -> Vec<InputInfo> {
    match run_pw_dump().and_then(|json| offered::inputs_of(&json)) {
        Ok(inputs) => inputs,
        Err(e) => {
            warn!("cannot list the capture inputs: {e}");
            Vec::new()
        }
    }
}

/// The node `id` of the graph now, if there is one.
fn node_now(id: u32) -> Option<NodeInfo> {
    let nodes = run_pw_dump().and_then(|json| parse_nodes(&json)).ok()?;
    nodes.into_iter().find(|node| node.id == id)
}

/// An open input. Its stream ends with `stop` (or when it is dropped).
pub struct CaptureInput {
    counters: Arc<RtCounters>,
    stopping: Arc<AtomicBool>,
    running: Mutex<Option<stream::Running>>,
    judge: ClockJudge,
}

/// Open the input `spec` names, delivering into `producer` and counting in `counters`.
pub fn open(
    spec: OpenSpec,
    producer: Producer,
    counters: Arc<RtCounters>,
) -> Result<CaptureInput, InputError> {
    let json = run_pw_dump().map_err(|e| InputError::Failed(e.to_string()))?;
    let source = offered::sources_of(&json)
        .map_err(|e| InputError::Failed(e.to_string()))?
        .into_iter()
        .find(|source| source.node.name == spec.device.as_str())
        .ok_or_else(|| InputError::NotFound(spec.device.clone()))?;
    // ADR-044 §7 (until S2c): not while the device's own sink is open at another rate.
    let nodes = parse_nodes(&json).map_err(|e| InputError::Failed(e.to_string()))?;
    conflict::sink_at_other_rate(&nodes, &source.node, spec.layout.rate().get())?;

    let stopping = Arc::new(AtomicBool::new(false));
    let running = stream::start(
        stream::Request {
            target: source.node.name.clone(),
            rate: spec.layout.rate().get(),
            channels: u32::from(spec.layout.channels()),
            format: spec.layout.sample(),
        },
        producer,
        Arc::clone(&counters),
        Arc::clone(&stopping),
    )?;
    Ok(CaptureInput {
        counters,
        stopping,
        running: Mutex::new(Some(running)),
        judge: ClockJudge::new(source.node, spec.layout.rate().get(), Arc::new(node_now)),
    })
}

impl CaptureInput {
    /// Whether the graph ran on this input's clock, at the recorded rate: from the driver and
    /// rate the callbacks reported. Unknown before the first buffer. A driver other than the
    /// device is looked up once, on a thread of its own, the first time it is seen: until that
    /// is answered the verdict is Unknown. It never waits for `pw-dump`.
    pub fn clock(&self) -> ClockVerdict {
        self.judge.judge(Graph {
            driver_id: self.counters.driver_id(),
            rate: self.counters.graph_rate(),
            callbacks: self.counters.callbacks(),
        })
    }

    /// End the stream: it is disconnected, and its producer let go, so nothing more is
    /// delivered. Ending it is not a loss of the device. Safe to call again.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        let running = self
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(running) = running {
            running.end();
        }
    }
}

impl Drop for CaptureInput {
    fn drop(&mut self) {
        self.stop();
    }
}
