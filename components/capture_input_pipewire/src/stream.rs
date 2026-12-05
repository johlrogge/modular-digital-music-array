//! The PipeWire thread of a capture: one input stream whose process callback pushes what the
//! device delivered into the ring, and nothing else. Like `audio-output`'s thread, it owns the
//! loop; the caller starts it, waits for `Streaming`, and ends it with a command.
//!
//! The process callback is real-time: it calls `Producer::push` and bumps atomics, and does not
//! allocate, log or lock.

use crate::props::stream_properties;
use crate::watch::{is_loss, StallWatch, WATCH_EVERY};
use capture_protocol::SampleFormat;
use capture_session::{InputError, Producer, RtCounters};
use pipewire as pw;
use pw::spa;
use spa::param::audio::{AudioFormat, AudioInfoRaw, MAX_CHANNELS};
use spa::pod::Pod;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{error, info, warn};

/// How long `start` waits for the stream to run.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(1);
/// How long `Running::end` waits for the thread to finish.
const STOP_TIMEOUT: Duration = Duration::from_secs(1);

/// What the stream is to deliver.
#[derive(Debug, Clone)]
pub struct Request {
    /// The `node.name` of the source.
    pub target: String,
    pub rate: u32,
    pub channels: u32,
    pub format: SampleFormat,
}

/// The SPA format of a sample format that is recorded.
pub fn spa_format(format: SampleFormat) -> Option<AudioFormat> {
    match format {
        SampleFormat::S16Le => Some(AudioFormat::S16LE),
        SampleFormat::S24Le => Some(AudioFormat::S24LE),
        SampleFormat::S24In32Le => Some(AudioFormat::S24_32LE),
        SampleFormat::S32Le => Some(AudioFormat::S32LE),
        SampleFormat::F32Le | SampleFormat::Other => None,
    }
}

/// The channel positions to ask for: mono, front left and right, or numbered auxiliary
/// channels, which is all a multi-channel interface says nothing more of.
pub fn channel_positions(channels: u32) -> [u32; MAX_CHANNELS] {
    let mut position = [0; MAX_CHANNELS];
    match channels {
        1 => position[0] = spa_sys::SPA_AUDIO_CHANNEL_MONO,
        2 => {
            position[0] = spa_sys::SPA_AUDIO_CHANNEL_FL;
            position[1] = spa_sys::SPA_AUDIO_CHANNEL_FR;
        }
        n => {
            for (i, slot) in position.iter_mut().enumerate().take(n as usize) {
                *slot = spa_sys::SPA_AUDIO_CHANNEL_AUX0 + i as u32;
            }
        }
    }
    position
}

/// What was negotiated, against what was asked: a words describing the difference, if any. The
/// recording is of what the device delivers, so a format PipeWire converted to is refused.
pub fn mismatch(asked: (u32, u32, AudioFormat), got: (u32, u32, AudioFormat)) -> Option<String> {
    let (rate, channels, format) = asked;
    let (got_rate, got_channels, got_format) = got;
    if got_format.as_raw() != format.as_raw() || got_rate != rate || got_channels != channels {
        Some(format!(
            "PipeWire negotiated {got_rate} Hz, {got_channels} channels, format {got_format:?} \
             instead of {rate} Hz, {channels} channels, {format:?}"
        ))
    } else {
        None
    }
}

/// The clock of the graph, as `spa_io_position` has it: the driver's id and the rate.
///
/// # Safety
/// `position` is null, or the area PipeWire gave in `io_changed` for `SPA_IO_Position` and has
/// not taken back (a null area is passed then).
unsafe fn read_clock(position: *const spa_sys::spa_io_position) -> Option<(u32, u32)> {
    if position.is_null() {
        return None;
    }
    // The driver's thread writes the area: volatile reads of each field, no reference to it.
    let id = std::ptr::addr_of!((*position).clock.id).read_volatile();
    let rate = std::ptr::addr_of!((*position).clock.rate.denom).read_volatile();
    Some((id, rate))
}

/// Owned by the process callback only: the ring's producer and what the callback reports.
/// `io_changed` never touches it (both callbacks get it as `&mut`, from different threads);
/// they share the clock's location through an `AtomicPtr` instead.
struct UserData {
    producer: Producer,
    counters: Arc<RtCounters>,
}

enum Command {
    Shutdown,
}

/// Signals the end of the thread, on every way out.
struct Done(mpsc::SyncSender<()>);

impl Drop for Done {
    fn drop(&mut self) {
        let _ = self.0.try_send(());
    }
}

/// The running thread.
pub struct Running {
    commands: pw::channel::Sender<Command>,
    thread: JoinHandle<()>,
    done: mpsc::Receiver<()>,
}

impl Running {
    /// Ask the thread to disconnect and end, and wait for it (not for ever).
    pub fn end(self) {
        let _ = self.commands.send(Command::Shutdown);
        match self.done.recv_timeout(STOP_TIMEOUT) {
            // Disconnected: the thread has gone, and with it the sender.
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = self.thread.join();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                warn!("the PipeWire capture thread did not end within {STOP_TIMEOUT:?}");
            }
        }
    }
}

/// Start the stream for `request`, delivering into `producer`. Returns once it is `Streaming`,
/// else an error: PipeWire not there, no such node, a format that was not given, or no start
/// within a second.
pub fn start(
    request: Request,
    producer: Producer,
    counters: Arc<RtCounters>,
    stopping: Arc<AtomicBool>,
) -> Result<Running, InputError> {
    let asked_format = spa_format(request.format)
        .ok_or_else(|| InputError::Failed(format!("{:?} is not recorded", request.format)))?;
    let (commands, receiver) = pw::channel::channel::<Command>();
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);
    let (done_tx, done_rx) = mpsc::sync_channel::<()>(1);
    let ready_for_err = ready_tx.clone();

    let run = move || -> Result<(), pw::Error> {
        let _done = Done(done_tx);
        pw::init();
        let mainloop = pw::main_loop::MainLoop::new(None)?;
        let context = pw::context::Context::new(&mainloop)?;
        let core = context.connect(None)?;

        let mut properties = pw::properties::Properties::new();
        for (key, value) in stream_properties(&request.target, request.rate, request.channels) {
            properties.insert(key, value);
        }
        let stream = Rc::new(pw::stream::Stream::new(&core, "mdma-capture", properties)?);

        // Touched by the main loop only: the state callback starts it, the timer reads it.
        let watch: Rc<RefCell<Option<StallWatch>>> = Rc::new(RefCell::new(None));
        let state_watch = Rc::clone(&watch);
        let state_counters = Arc::clone(&counters);
        let state_stopping = Arc::clone(&stopping);
        let state_ready = ready_tx.clone();
        let format_ready = ready_tx;
        let format_counters = Arc::clone(&counters);
        let asked = (request.rate, request.channels, asked_format);
        // Where PipeWire keeps the graph's clock: stored by `io_changed`, loaded by `process`.
        let io_position: Arc<AtomicPtr<spa_sys::spa_io_position>> =
            Arc::new(AtomicPtr::new(std::ptr::null_mut()));
        let process_position = Arc::clone(&io_position);

        let listener = stream
            .add_local_listener_with_user_data(UserData {
                producer,
                counters: Arc::clone(&counters),
            })
            .state_changed(move |_, _, old, new| {
                // Ending the stream ourselves is not a loss.
                if state_stopping.load(Ordering::Acquire) {
                    return;
                }
                match &new {
                    pw::stream::StreamState::Streaming => {
                        *state_watch.borrow_mut() = Some(StallWatch::new(Instant::now()));
                        let _ = state_ready.try_send(Ok(()));
                    }
                    pw::stream::StreamState::Error(message) => {
                        let _ = state_ready.try_send(Err(message.clone()));
                    }
                    _ => {}
                }
                if is_loss(&old, &new) {
                    warn!(?old, ?new, "the capture stream lost its device");
                    state_counters.set_device_lost();
                } else {
                    info!(?old, ?new, "capture stream state changed");
                }
            })
            .param_changed(move |_, _, id, param| {
                if id != spa_sys::SPA_PARAM_Format {
                    return;
                }
                let Some(param) = param else { return };
                let mut info = AudioInfoRaw::new();
                if info.parse(param).is_err() {
                    return;
                }
                let got = (info.rate(), info.channels(), info.format());
                if let Some(difference) = mismatch(asked, got) {
                    error!("{difference}");
                    let _ = format_ready.try_send(Err(difference));
                    format_counters.set_device_lost();
                }
            })
            .io_changed(move |_, _, id, area, size| {
                if id != spa_sys::SPA_IO_Position {
                    return;
                }
                let fits = size as usize >= std::mem::size_of::<spa_sys::spa_io_position>();
                let position = if area.is_null() || !fits {
                    std::ptr::null_mut()
                } else {
                    area.cast()
                };
                // Release: the process callback that loads it (Acquire) sees the area.
                io_position.store(position, Ordering::Release);
            })
            .process(move |stream, user_data| {
                // Real-time: no allocation, no logging, no lock.
                user_data.counters.callback();
                // SAFETY: the pointer is what `io_changed` last gave: the area stays valid
                // until `io_changed` is called again with another (null when it is taken
                // back). The same contract `pw_stream_get_time` relies on.
                let clock = unsafe { read_clock(process_position.load(Ordering::Acquire)) };
                if let Some((driver, rate)) = clock {
                    user_data.counters.set_driver(driver, rate);
                }
                let Some(mut buffer) = stream.dequeue_buffer() else {
                    user_data.counters.missing_buffer();
                    return;
                };
                let Some(data) = buffer.datas_mut().first_mut() else {
                    return;
                };
                let offset = data.chunk().offset() as usize;
                let size = data.chunk().size() as usize;
                if let Some(bytes) = data.data() {
                    let end = offset.saturating_add(size).min(bytes.len());
                    let start = offset.min(end);
                    user_data.producer.push(&bytes[start..end]);
                }
            })
            .register()?;

        let mut audio_info = AudioInfoRaw::new();
        audio_info.set_format(asked_format);
        audio_info.set_rate(request.rate);
        audio_info.set_channels(request.channels);
        audio_info.set_position(channel_positions(request.channels));
        let values: Vec<u8> = spa::pod::serialize::PodSerializer::serialize(
            std::io::Cursor::new(Vec::new()),
            &spa::pod::Value::Object(spa::pod::Object {
                type_: spa_sys::SPA_TYPE_OBJECT_Format,
                id: spa_sys::SPA_PARAM_EnumFormat,
                properties: audio_info.into(),
            }),
        )
        .map_err(|_| pw::Error::CreationFailed)?
        .0
        .into_inner();
        let mut params = [Pod::from_bytes(&values).ok_or(pw::Error::CreationFailed)?];

        stream.connect(
            spa::utils::Direction::Input,
            None,
            pw::stream::StreamFlags::AUTOCONNECT
                | pw::stream::StreamFlags::MAP_BUFFERS
                | pw::stream::StreamFlags::RT_PROCESS,
            &mut params,
        )?;

        // A device that stops delivering without saying so is found by the silence.
        let timer_counters = Arc::clone(&counters);
        let timer_stopping = Arc::clone(&stopping);
        let timer_watch = Rc::clone(&watch);
        let timer = mainloop.loop_().add_timer(move |_| {
            if timer_stopping.load(Ordering::Acquire) || timer_counters.device_lost() {
                return;
            }
            if let Some(watch) = timer_watch.borrow_mut().as_mut() {
                if watch.stalled(Instant::now(), timer_counters.callbacks()) {
                    warn!("the capture stream delivered nothing for 2 s: the device is lost");
                    timer_counters.set_device_lost();
                }
            }
        });
        let _ = timer.update_timer(Some(WATCH_EVERY), Some(WATCH_EVERY));

        let stream_for_cmd = Rc::clone(&stream);
        let mainloop_for_cmd = mainloop.clone();
        // Set if the disconnect failed: the callback may still be running.
        let disconnect_failed = Rc::new(std::cell::Cell::new(false));
        let failed_for_cmd = Rc::clone(&disconnect_failed);
        let attached = receiver.attach(mainloop.loop_(), move |command| match command {
            Command::Shutdown => {
                // Disconnect first: the callback cannot run once the user data is dropped.
                if let Err(e) = stream_for_cmd.disconnect() {
                    error!("capture stream: disconnect failed: {e}");
                    failed_for_cmd.set(true);
                }
                mainloop_for_cmd.quit();
            }
        });

        mainloop.run();

        if disconnect_failed.get() {
            // The callback may still run: dropping its user data would be a use-after-free.
            error!("capture stream: leaking its state (disconnect failed)");
            std::mem::forget(listener);
            std::mem::forget(attached);
            std::mem::forget(timer);
            std::mem::forget(stream);
            std::mem::forget(core);
            std::mem::forget(context);
            std::mem::forget(mainloop);
            return Ok(());
        }
        drop(listener);
        Ok(())
    };

    let thread = thread::Builder::new()
        .name("capture-pipewire".into())
        .spawn(move || {
            if let Err(e) = run() {
                error!("the PipeWire capture thread failed: {e}");
                // No effect if the stream already ran (the channel is full).
                let _ = ready_for_err.try_send(Err(e.to_string()));
            }
        })
        .map_err(|e| InputError::Failed(e.to_string()))?;
    let running = Running {
        commands,
        thread,
        done: done_rx,
    };

    match ready_rx.recv_timeout(STARTUP_TIMEOUT) {
        Ok(Ok(())) => Ok(running),
        Ok(Err(message)) => {
            running.end();
            Err(InputError::Failed(message))
        }
        Err(e) => {
            running.end();
            Err(InputError::Failed(format!(
                "the stream did not run within {STARTUP_TIMEOUT:?}: {e}"
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn the_recorded_formats_have_a_spa_format_and_the_others_do_not() {
        assert_eq!(
            spa_format(SampleFormat::S24Le).map(|f| f.as_raw()),
            Some(AudioFormat::S24LE.as_raw())
        );
        assert_eq!(
            spa_format(SampleFormat::S24In32Le).map(|f| f.as_raw()),
            Some(AudioFormat::S24_32LE.as_raw())
        );
        assert!(spa_format(SampleFormat::F32Le).is_none());
        assert!(spa_format(SampleFormat::Other).is_none());
    }

    #[test]
    fn positions_are_mono_front_pair_or_numbered() {
        let stereo = channel_positions(2);
        assert_eq!(
            (stereo[0], stereo[1], stereo[2]),
            (
                spa_sys::SPA_AUDIO_CHANNEL_FL,
                spa_sys::SPA_AUDIO_CHANNEL_FR,
                0
            )
        );
        assert_eq!(channel_positions(1)[0], spa_sys::SPA_AUDIO_CHANNEL_MONO);
        let four = channel_positions(4);
        assert_eq!(four[3], spa_sys::SPA_AUDIO_CHANNEL_AUX0 + 3);
        assert_eq!(four[4], 0);
    }

    #[test]
    fn what_was_not_asked_for_is_a_mismatch_with_both_in_the_words() {
        let asked = (48_000, 2, AudioFormat::S24LE);
        assert_eq!(mismatch(asked, asked), None);
        let converted = mismatch(asked, (48_000, 2, AudioFormat::S32LE)).unwrap();
        assert!(
            converted.contains("S32LE") && converted.contains("S24LE"),
            "{converted}"
        );
        assert!(mismatch(asked, (44_100, 2, AudioFormat::S24LE))
            .unwrap()
            .contains("44100 Hz"));
        assert!(mismatch(asked, (48_000, 1, AudioFormat::S24LE)).is_some());
    }

    #[test]
    fn an_absent_clock_reads_as_nothing() {
        // SAFETY: a null position is allowed.
        assert_eq!(unsafe { read_clock(std::ptr::null()) }, None);
    }
}
