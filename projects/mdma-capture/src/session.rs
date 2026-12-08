//! The one capture session at a time: starting it on an input, the writer thread that drains the
//! ring, and ending it, by request or when the writer cannot go on.

use capture_input::{list_inputs, open, CaptureInput};
use capture_protocol::{
    CaptureError, CaptureRequest, CaptureResponse, CaptureStatus, ClockVerdict, InputInfo,
    InputName, SampleBits, SessionId, SessionSummary, StopReason,
};
use capture_session::{
    choose_format, ring_for, session_id_at, Layout, OpenSpec, Recorder, RecorderConfig, RtCounters,
    DISK_FLOOR,
};
use chrono::{DateTime, Utc};
use std::fs;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use storage_primitives::fs::{available_bytes, FreeSpace};
use storage_primitives::ByteSize;
use wav_parts::PartCap;

/// A status answer, with the words every client shows for it (`mdma recordings record status`).
fn status_answer(status: CaptureStatus) -> CaptureResponse {
    let lines = capture_view::capture_lines(&status);
    CaptureResponse::Status { status, lines }
}

/// The answer to a stop, with the words for the session that ended (`record stop`).
fn stopped_answer(summary: SessionSummary) -> CaptureResponse {
    let lines = capture_view::session_lines(&summary);
    CaptureResponse::Stopped { summary, lines }
}

/// Seconds of audio the ring holds: what the writer may fall behind by before frames are lost.
const RING_SECONDS: u32 = 30;

/// How long the writer waits for audio when the ring is empty. It is woken sooner to stop.
const WRITER_NAP: Duration = Duration::from_millis(10);

/// What a capture needs from the node, with the environment's answers injectable.
pub struct Config {
    /// Where sessions are made, one directory each.
    pub spool: PathBuf,
    pub cap: PartCap,
    pub floor: ByteSize,
    pub ring_seconds: u32,
    pub free_space: FreeSpace,
    pub now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    /// Told of every session once its final manifest is written (ADR-044 §8: the adoption is
    /// asked for from here, as `DiskFull` and `DeviceLost` end a session with no client). It
    /// must neither block nor fail: a session is recorded whether or not anyone hears.
    pub on_finished: Arc<dyn Fn(&SessionSummary) + Send + Sync>,
}

impl Config {
    pub fn new(spool: PathBuf) -> Self {
        Self {
            spool,
            cap: PartCap::default(),
            floor: DISK_FLOOR,
            ring_seconds: RING_SECONDS,
            free_space: Arc::new(available_bytes),
            now: Arc::new(Utc::now),
            on_finished: Arc::new(|_| {}),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing guarded here is left half-changed by a panic.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The thread that drains the ring into the parts.
struct Writer {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Writer {
    /// The thread also stops `input` when the session ends by itself, so that the input does
    /// not run on (and count what it loses) until a client comes to ask.
    fn spawn(recorder: Arc<Mutex<Recorder>>, input: Arc<CaptureInput>) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let handle = thread::Builder::new()
            .name("capture-writer".into())
            .spawn(move || loop {
                let pumped = lock(&recorder).pump();
                if pumped.ended.is_some() {
                    input.stop();
                    break;
                }
                if flag.load(Ordering::Acquire) {
                    break;
                }
                if pumped.frames == 0 {
                    thread::park_timeout(WRITER_NAP);
                }
            })?;
        Ok(Self {
            stop,
            handle: Some(handle),
        })
    }

    /// Tell the thread to end, and wait for it.
    fn end(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            handle.thread().unpark();
            let _ = handle.join();
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        // A session dropped while it records (the source is going away): the thread ends on
        // its own at its next turn.
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = &self.handle {
            handle.thread().unpark();
        }
    }
}

struct Active {
    id: SessionId,
    input: Arc<CaptureInput>,
    recorder: Arc<Mutex<Recorder>>,
    writer: Writer,
}

enum State {
    Idle { last: Option<SessionSummary> },
    Recording(Box<Active>),
}

pub struct Capture {
    config: Config,
    state: Mutex<State>,
}

/// The input a start is for: the one named, or the only one the node has.
fn resolve_input(
    inputs: Vec<InputInfo>,
    device: Option<InputName>,
) -> Result<InputInfo, CaptureError> {
    match device {
        Some(name) => inputs
            .into_iter()
            .find(|input| input.name == name)
            .ok_or(CaptureError::NoSuchInput { name }),
        None => {
            let mut inputs = inputs;
            match inputs.len() {
                0 => Err(CaptureError::NoInput),
                1 => Ok(inputs.remove(0)),
                _ => Err(CaptureError::SeveralInputs {
                    names: inputs.into_iter().map(|input| input.name).collect(),
                }),
            }
        }
    }
}

impl Capture {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            state: Mutex::new(State::Idle { last: None }),
        }
    }

    pub fn handle(&self, request: CaptureRequest) -> CaptureResponse {
        let answered = match request {
            CaptureRequest::Start { device, rate, bits } => self.start(device, rate, bits),
            CaptureRequest::Stop => self.stop().map(stopped_answer),
            CaptureRequest::Status => Ok(status_answer(self.status())),
            CaptureRequest::Inputs => Ok(CaptureResponse::Inputs {
                inputs: list_inputs(),
            }),
        };
        answered.unwrap_or_else(|error| CaptureResponse::Error { error })
    }

    /// End a session the writer ended on its own (disk full, a failed write): it is stated
    /// finished and is `last`. Its summary, if there was one to end.
    fn reap(&self, state: &mut State) -> Option<SessionSummary> {
        let ended = match &*state {
            State::Recording(active) => lock(&active.recorder).ended().is_some(),
            State::Idle { .. } => false,
        };
        if !ended {
            return None;
        }
        self.end_session(state, StopReason::Requested).ok()
    }

    fn start(
        &self,
        device: Option<InputName>,
        rate: Option<NonZeroU32>,
        bits: Option<SampleBits>,
    ) -> Result<CaptureResponse, CaptureError> {
        let mut state = lock(&self.state);
        self.reap(&mut state);
        if matches!(*state, State::Recording(_)) {
            return Err(CaptureError::AlreadyRecording);
        }
        let input = resolve_input(list_inputs(), device)?;
        let chosen = choose_format(&input.offered, rate, bits)?;
        let layout = Layout::new(chosen.rate, input.channels, chosen.sample)?;

        let counters = RtCounters::new();
        let (producer, consumer) = ring_for(&layout, self.config.ring_seconds, counters.clone());
        let id = session_id_at((self.config.now)());
        // The recorder asks the input for the clock; the input exists after the recorder (the
        // directory is made first, and removed if the input does not open).
        let input_slot: Arc<OnceLock<Arc<CaptureInput>>> = Arc::new(OnceLock::new());
        let slot = Arc::clone(&input_slot);
        let recorder = Recorder::create(
            &self.config.spool,
            RecorderConfig {
                session: id.clone(),
                device: input.name.clone(),
                layout,
                cap: self.config.cap,
                started_at: (self.config.now)(),
                floor: self.config.floor,
            },
            consumer,
            counters.clone(),
            Box::new(move || {
                slot.get()
                    .map_or(ClockVerdict::Unknown, |input| input.clock())
            }),
            Arc::clone(&self.config.free_space),
        )?;
        let dir = recorder.dir().to_path_buf();
        let opened = open(
            OpenSpec {
                device: input.name.clone(),
                layout,
            },
            producer,
            counters,
        );
        let opened = match opened {
            Ok(opened) => Arc::new(opened),
            Err(error) => {
                // Nothing was recorded: the session leaves no trace.
                drop(recorder);
                let _ = fs::remove_dir_all(&dir);
                return Err(CaptureError::from(error));
            }
        };
        let _ = input_slot.set(Arc::clone(&opened));
        let recorder = Arc::new(Mutex::new(recorder));
        let writer = match Writer::spawn(Arc::clone(&recorder), Arc::clone(&opened)) {
            Ok(writer) => writer,
            Err(error) => {
                opened.stop();
                return Err(CaptureError::failed(error));
            }
        };
        let progress = lock(&recorder).progress(&id);
        *state = State::Recording(Box::new(Active {
            id,
            input: opened,
            recorder,
            writer,
        }));
        Ok(status_answer(CaptureStatus::Recording(progress)))
    }

    /// Stop the input, let the writer finish what the ring holds, and close the session.
    fn end_session(
        &self,
        state: &mut State,
        reason: StopReason,
    ) -> Result<SessionSummary, CaptureError> {
        if !matches!(state, State::Recording(_)) {
            return Err(CaptureError::NotRecording);
        }
        let State::Recording(mut active) = std::mem::replace(state, State::Idle { last: None })
        else {
            return Err(CaptureError::NotRecording);
        };
        active.input.stop();
        active.writer.end();
        let Active { id, recorder, .. } = *active;
        let recorder = Arc::try_unwrap(recorder)
            .map_err(|_| CaptureError::failed("the writer still holds the session"))?
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        let summary = recorder.finish(&id, reason)?;
        *state = State::Idle {
            last: Some(summary.clone()),
        };
        // The manifest is final: whoever adopts sessions may take this one in.
        (self.config.on_finished)(&summary);
        Ok(summary)
    }

    /// End a session the writer ended on its own (disk full, device lost, a failed write), if
    /// there is one: its manifest is then final, and it is announced like any other. The writer
    /// cannot do this itself (it would join its own thread), and no client may be there to ask
    /// for the status that does; so the service calls this now and then.
    pub fn tidy(&self) {
        let mut state = lock(&self.state);
        self.reap(&mut state);
    }

    fn stop(&self) -> Result<SessionSummary, CaptureError> {
        let mut state = lock(&self.state);
        // A session the writer had ended on its own is answered with how it ended.
        if let Some(summary) = self.reap(&mut state) {
            return Ok(summary);
        }
        self.end_session(&mut state, StopReason::Requested)
    }

    fn status(&self) -> CaptureStatus {
        let mut state = lock(&self.state);
        self.reap(&mut state);
        match &*state {
            State::Idle { last } => CaptureStatus::Idle { last: last.clone() },
            State::Recording(active) => {
                CaptureStatus::Recording(lock(&active.recorder).progress(&active.id))
            }
        }
    }

    /// The fake input of the session, for a test to deliver audio through.
    #[cfg(all(test, feature = "fake-input"))]
    pub fn input(&self) -> Option<Arc<CaptureInput>> {
        match &*lock(&self.state) {
            State::Recording(active) => Some(Arc::clone(&active.input)),
            State::Idle { .. } => None,
        }
    }

    /// Write what the ring holds now, as the writer thread would at its next turn.
    #[cfg(all(test, feature = "fake-input"))]
    pub fn pump_now(&self) {
        if let State::Recording(active) = &*lock(&self.state) {
            lock(&active.recorder).pump();
        }
    }
}
