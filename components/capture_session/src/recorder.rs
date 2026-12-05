//! The writer half of a capture: `pump` moves what the callback pushed from the ring to the
//! parts, repacking, metering and, every `CHECKPOINT_SECONDS` of audio, syncing the part,
//! rewriting the manifest and looking at the free space.

use crate::format::Layout;
use crate::manifest::{CaptureManifest, MANIFEST_FILE};
use crate::meter::{repack, Meters};
use crate::repair::repair_session;
use crate::rt::{Consumer, RtCounters};
use capture_protocol::{
    CaptureError, ClockVerdict, InputName, RecordingProgress, SessionId, SessionSummary, StopReason,
};
use chrono::{DateTime, Utc};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use storage_primitives::fs::FreeSpace;
use storage_primitives::ByteSize;
use wav_parts::{DirSinks, PartCap, PartWriter, SessionManifest, SessionState};

/// Seconds of audio between two checkpoints.
pub const CHECKPOINT_SECONDS: u64 = 5;

/// The free space a recording is stopped at, so that the node is never filled up.
pub const DISK_FLOOR: ByteSize = ByteSize::new(2 * 1024 * 1024 * 1024);

/// Frames moved by one round of the copy: the size of the buffers, allocated once.
const CHUNK_FRAMES: usize = 8192;

/// What the manifest says of the clock, asked at each checkpoint and by every status.
pub type ClockProbe = Box<dyn Fn() -> ClockVerdict + Send>;

/// What a session is.
pub struct RecorderConfig {
    pub session: SessionId,
    pub device: InputName,
    pub layout: Layout,
    pub cap: PartCap,
    pub started_at: DateTime<Utc>,
    pub floor: ByteSize,
}

/// The space needed to start: two hours of audio in the file's layout, and the floor.
pub fn required_space(layout: &Layout, floor: ByteSize) -> ByteSize {
    let per_hour = u64::from(layout.rate().get())
        .saturating_mul(layout.file_frame_bytes() as u64)
        .saturating_mul(3600);
    floor.saturating_add(ByteSize::new(per_hour).saturating_mul(2))
}

/// What one `pump` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pumped {
    /// Frames written by this call.
    pub frames: u64,
    /// Set once the session cannot go on: the writer has stopped writing.
    pub ended: Option<StopReason>,
}

pub struct Recorder {
    dir: PathBuf,
    writer: PartWriter<DirSinks>,
    consumer: Consumer,
    counters: Arc<RtCounters>,
    clock: ClockProbe,
    free_space: FreeSpace,
    layout: Layout,
    floor: ByteSize,
    manifest: CaptureManifest,
    /// Read from the ring, and written to the file: allocated once, whole frames each.
    ring_buf: Vec<u8>,
    file_buf: Vec<u8>,
    meters: Meters,
    since_checkpoint: u64,
    checkpoint_every: u64,
    free: ByteSize,
    ever_not_exact: bool,
    ended: Option<StopReason>,
    failure: Option<String>,
    /// The frames dropped and the first drop's offset, as they were when the session ended:
    /// the input may run on a while after that, and what it loses then is not the session's.
    drops_at_end: Option<(u64, Option<u64>)>,
}

impl Recorder {
    /// Make the session: check there is room to start, make its directory under `spool`,
    /// write its manifest as `recording`, and open the writer. Nothing is left behind when
    /// there is not room.
    pub fn create(
        spool: &Path,
        config: RecorderConfig,
        consumer: Consumer,
        counters: Arc<RtCounters>,
        clock: ClockProbe,
        free_space: FreeSpace,
    ) -> Result<Self, CaptureError> {
        let RecorderConfig {
            session,
            device,
            layout,
            cap,
            started_at,
            floor,
        } = config;
        let needed = required_space(&layout, floor);
        fs::create_dir_all(spool).map_err(CaptureError::failed)?;
        let free = free_space(spool).map_err(CaptureError::failed)?;
        if free < needed {
            return Err(CaptureError::NotEnoughSpace { free, needed });
        }
        let format = layout.pcm_format()?;
        let dir = spool.join(session.as_str());
        fs::create_dir(&dir).map_err(CaptureError::failed)?;
        let manifest = CaptureManifest {
            session: SessionManifest {
                format,
                cap,
                parts: Vec::new(),
                state: SessionState::Recording,
                started_at: Some(started_at),
            },
            device,
            end: None,
            dropped_frames: 0,
            first_drop_frame: None,
            clips: 0,
            clock: ClockVerdict::Unknown,
            ever_not_exact: false,
        };
        manifest.write(&dir.join(MANIFEST_FILE))?;
        let writer = PartWriter::new(DirSinks::new(&dir), session.as_str(), format, cap)
            .map_err(CaptureError::failed)?;
        Ok(Self {
            dir,
            writer,
            consumer,
            counters,
            clock,
            free_space,
            layout,
            floor,
            manifest,
            ring_buf: vec![0; CHUNK_FRAMES * layout.device_frame_bytes()],
            file_buf: vec![0; CHUNK_FRAMES * layout.device_frame_bytes()],
            meters: Meters::new(layout.channels(), layout.bits()),
            since_checkpoint: 0,
            checkpoint_every: u64::from(layout.rate().get()) * CHECKPOINT_SECONDS,
            free,
            ever_not_exact: false,
            ended: None,
            failure: None,
            drops_at_end: None,
        })
    }

    /// The session's directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Move everything the ring holds to the parts, and run the checkpoints that fall due.
    /// Once the session has ended (disk full, a write failed) nothing more is written.
    pub fn pump(&mut self) -> Pumped {
        if self.ended.is_some() {
            return Pumped {
                frames: 0,
                ended: self.ended,
            };
        }
        // Read before the ring is drained: everything pushed before the loss was flagged is
        // then in the ring this round, and what comes after is nothing.
        let lost = self.counters.device_lost();
        let mut frames = 0;
        loop {
            let read = self.consumer.pop(&mut self.ring_buf);
            if read == 0 {
                break;
            }
            let wrote = repack(
                self.layout.sample(),
                &self.ring_buf[..read],
                &mut self.file_buf,
            );
            let data = &self.file_buf[..wrote];
            if let Err(error) = self.writer.write(data) {
                self.end(StopReason::WriteFailed, Some(error.to_string()));
                break;
            }
            self.meters.update(data);
            let moved = (read / self.layout.device_frame_bytes()) as u64;
            frames += moved;
            self.since_checkpoint += moved;
            if self.since_checkpoint >= self.checkpoint_every {
                self.since_checkpoint = 0;
                if let Some(reason) = self.checkpoint() {
                    self.end(reason, self.failure.clone());
                    break;
                }
            }
        }
        if lost && self.ended.is_none() {
            self.end(StopReason::DeviceLost, None);
        }
        Pumped {
            frames,
            ended: self.ended,
        }
    }

    fn end(&mut self, reason: StopReason, failure: Option<String>) {
        self.ended = Some(reason);
        self.failure = failure;
        self.drops_at_end = Some(self.live_drops());
    }

    fn live_drops(&self) -> (u64, Option<u64>) {
        (
            self.counters.dropped_frames(),
            self.counters.first_drop_at(),
        )
    }

    /// What the session lost: as of its end once it has ended, else as of now.
    fn drops(&self) -> (u64, Option<u64>) {
        self.drops_at_end.unwrap_or_else(|| self.live_drops())
    }

    /// Sync the part, rewrite the manifest and look at the free space. The reason to stop
    /// when one of them says so.
    fn checkpoint(&mut self) -> Option<StopReason> {
        if let Err(error) = self.writer.sync() {
            self.failure = Some(error.to_string());
            return Some(StopReason::WriteFailed);
        }
        if let Err(error) = self.write_manifest() {
            self.failure = Some(error.to_string());
            return Some(StopReason::WriteFailed);
        }
        // A probe that fails is not a reason to lose the recording: the last answer stands.
        if let Ok(free) = (self.free_space)(&self.dir) {
            self.free = free;
        }
        (self.free < self.floor).then_some(StopReason::DiskFull)
    }

    fn write_manifest(&mut self) -> Result<(), CaptureError> {
        let clock = (self.clock)();
        self.ever_not_exact |= clock.is_not_exact();
        self.manifest.session.parts = self.writer.parts();
        (self.manifest.dropped_frames, self.manifest.first_drop_frame) = self.drops();
        self.manifest.clips = self.meters.clips();
        self.manifest.clock = clock;
        self.manifest.ever_not_exact = self.ever_not_exact;
        self.manifest.write(&self.dir.join(MANIFEST_FILE))
    }

    /// How the session is going.
    pub fn progress(&self, session: &SessionId) -> RecordingProgress {
        let parts = self.writer.parts().len() as u32;
        RecordingProgress {
            session: session.clone(),
            device: self.manifest.device.clone(),
            format: self.layout.stream_format(),
            frames: self.writer.frames_written(),
            part: parts.max(1),
            parts,
            free: self.free,
            dropped_frames: self.drops().0,
            peaks: self.meters.peaks(),
            clips: self.meters.clips(),
            clock: (self.clock)(),
        }
    }

    /// Write what the ring still holds, close the last part and state the session `finished`
    /// (with the reason it ended: `end`, unless it had ended on its own before). A writer that
    /// failed leaves the session `recording`, and it is repaired at once as a restart would.
    pub fn finish(
        mut self,
        session: &SessionId,
        end: StopReason,
    ) -> Result<SessionSummary, CaptureError> {
        self.pump();
        let reason = self.ended.unwrap_or(end);
        if self.writer.finish().is_err() {
            let summary = self.summary(session, StopReason::WriteFailed);
            // Best effort: the next start repairs it, if this fails too.
            let _ = repair_session(&self.dir);
            return Ok(summary);
        }
        // The closed writer lists the same parts it finished with.
        self.manifest.session.state = SessionState::Finished;
        self.manifest.end = Some(reason);
        self.write_manifest()?;
        Ok(self.summary(session, reason))
    }

    /// Why the session ended on its own, in words, when the writer or the disk said so.
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// Whether the session has ended on its own, and why.
    pub fn ended(&self) -> Option<StopReason> {
        self.ended
    }

    fn summary(&self, session: &SessionId, end: StopReason) -> SessionSummary {
        SessionSummary {
            session: session.clone(),
            device: self.manifest.device.clone(),
            format: self.layout.stream_format(),
            frames: self.writer.frames_written(),
            parts: self.writer.parts().len() as u32,
            dropped_frames: self.drops().0,
            clips: self.meters.clips(),
            end,
            ever_not_exact: self.ever_not_exact,
        }
    }
}
