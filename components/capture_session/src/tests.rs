//! The recorder end to end on real files in a temporary spool, fed through the ring.

use super::*;
use capture_protocol::{CaptureError, ClockVerdict, SampleFormat, StopReason};
use pretty_assertions::assert_eq;
use recorder_import::parse_wav;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use storage_primitives::ByteSize;
use tempfile::TempDir;
use wav_parts::{PartCap, PartInfo, SessionState};

/// The first byte of the data of a part: the fixed header's length.
const HEADER: usize = 654;
const FLOOR: u64 = 1000;

struct Rig {
    _dir: TempDir,
    spool: PathBuf,
    session: SessionId,
    producer: Producer,
    counters: Arc<RtCounters>,
    recorder: Recorder,
    free: Arc<AtomicU64>,
    clock: Arc<Mutex<ClockVerdict>>,
}

fn layout(sample: SampleFormat, rate: u32) -> Layout {
    Layout::new(rate, 2, sample).unwrap()
}

fn build(
    layout: Layout,
    cap: u64,
    ring_frames: usize,
    free_at_start: u64,
) -> Result<Rig, CaptureError> {
    let dir = tempfile::tempdir().unwrap();
    let spool = dir.path().join("spool");
    let session = SessionId::new("s1").unwrap();
    let counters = RtCounters::new();
    let (producer, consumer) = ring(layout.device_frame_bytes(), ring_frames, counters.clone());
    let free = Arc::new(AtomicU64::new(free_at_start));
    let probe = Arc::clone(&free);
    let clock = Arc::new(Mutex::new(ClockVerdict::BitExact {
        driver: "dev".into(),
    }));
    let verdict = Arc::clone(&clock);
    let recorder = Recorder::create(
        &spool,
        RecorderConfig {
            session: session.clone(),
            device: "dev".parse().unwrap(),
            layout,
            cap: PartCap::new(cap),
            started_at: "2026-12-05T10:00:00Z".parse().unwrap(),
            floor: ByteSize::new(FLOOR),
        },
        consumer,
        counters.clone(),
        Box::new(move || verdict.lock().unwrap().clone()),
        Arc::new(move |_: &Path| Ok(ByteSize::new(probe.load(Ordering::SeqCst)))),
    )?;
    Ok(Rig {
        _dir: dir,
        spool,
        session,
        producer,
        counters,
        recorder,
        free,
        clock,
    })
}

fn rig(layout: Layout, cap: u64, ring_frames: usize) -> Rig {
    build(layout, cap, ring_frames, 1_000_000_000).unwrap()
}

/// 0, 1, 2 ... 250, 0, 1 ...: any lost, repeated or reordered byte shows.
fn counting(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

/// Lengths of 1 to 40 from a fixed-seed xorshift: the chunks the callback delivers.
fn chunk_lengths() -> impl Iterator<Item = usize> {
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    std::iter::repeat_with(move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % 40) as usize + 1
    })
}

/// The data of a part of session `s1`, parsed with the import path's parser.
fn part_data(spool: &Path, n: u32) -> Vec<u8> {
    let path = spool.join("s1").join(format!("s1_{n:04}.wav"));
    let file = std::fs::read(&path).unwrap();
    let info = parse_wav(&mut std::io::Cursor::new(&file)).unwrap();
    file[HEADER..HEADER + info.data_size as usize].to_vec()
}

fn manifest(spool: &Path) -> CaptureManifest {
    CaptureManifest::read(&spool.join("s1").join(MANIFEST_FILE)).unwrap()
}

#[test]
fn a_counting_stream_pushed_in_random_chunks_comes_out_whole_across_rollovers() {
    // 16-bit stereo: 4-byte frames. A cap of 40 bytes: 10 frames to a part.
    let mut rig = rig(layout(SampleFormat::S16Le, 4), 40, 64);
    let stream = counting(4 * 1000);
    let mut at = 0;
    for frames in chunk_lengths() {
        if at >= stream.len() {
            break;
        }
        let end = (at + frames * 4).min(stream.len());
        assert_eq!(rig.producer.push(&stream[at..end]), (end - at) / 4);
        rig.recorder.pump();
        at = end;
    }
    let summary = rig
        .recorder
        .finish(&rig.session, StopReason::Requested)
        .unwrap();
    assert_eq!(summary.frames, 1000);
    assert_eq!(summary.parts, 100);
    assert_eq!(summary.dropped_frames, 0);
    assert_eq!(summary.end, StopReason::Requested);

    let joined: Vec<u8> = (1..=100).flat_map(|n| part_data(&rig.spool, n)).collect();
    assert_eq!(joined, stream);
    let done = manifest(&rig.spool);
    assert_eq!(done.session.state, SessionState::Finished);
    assert_eq!(done.end, Some(StopReason::Requested));
    assert_eq!(done.session.parts.len(), 100);
    assert_eq!(done.session.parts[99].start_frame, 990);
}

#[test]
fn a_ring_that_overflows_drops_whole_frames_exactly_and_the_manifest_says_where() {
    // Room for 8 frames, 10 pushed before the writer gets to run.
    let mut rig = rig(layout(SampleFormat::S16Le, 4), 4000, 8);
    let stream = counting(4 * 10);
    assert_eq!(rig.producer.push(&stream), 8);
    assert_eq!(rig.counters.dropped_frames(), 2);
    assert_eq!(rig.recorder.pump().frames, 8);
    let summary = rig
        .recorder
        .finish(&rig.session, StopReason::Requested)
        .unwrap();
    assert_eq!((summary.frames, summary.dropped_frames), (8, 2));
    assert_eq!(part_data(&rig.spool, 1), stream[..32]);
    let done = manifest(&rig.spool);
    assert_eq!((done.dropped_frames, done.first_drop_frame), (2, Some(8)));
}

#[test]
fn a_24_bit_sample_in_4_bytes_is_written_in_3() {
    let mut rig = rig(layout(SampleFormat::S24In32Le, 4), 4000, 16);
    // Frames of two words: [n, n+1, n+2, junk] each.
    let words: Vec<u8> = (0..6u8).flat_map(|n| [n, n + 1, n + 2, 0xAA]).collect();
    rig.producer.push(&words);
    rig.recorder.pump();
    let summary = rig
        .recorder
        .finish(&rig.session, StopReason::Requested)
        .unwrap();
    assert_eq!(summary.frames, 3);
    assert_eq!(summary.format.bits, capture_protocol::SampleBits::B24);
    let expected: Vec<u8> = (0..6u8).flat_map(|n| [n, n + 1, n + 2]).collect();
    assert_eq!(part_data(&rig.spool, 1), expected);
}

#[test]
fn the_session_stops_when_the_free_space_falls_to_the_floor() {
    // Rate 4: a checkpoint every 20 frames.
    let mut rig = rig(layout(SampleFormat::S16Le, 4), 4000, 128);
    let frames = |n: usize| counting(4 * n);
    rig.producer.push(&frames(20));
    let first = rig.recorder.pump();
    assert_eq!((first.frames, first.ended), (20, None));
    assert_eq!(
        rig.recorder.progress(&rig.session).free,
        ByteSize::new(1_000_000_000)
    );

    rig.free.store(FLOOR - 1, Ordering::SeqCst);
    rig.producer.push(&frames(20));
    let second = rig.recorder.pump();
    assert_eq!(
        (second.frames, second.ended),
        (20, Some(StopReason::DiskFull))
    );
    assert_eq!(
        rig.recorder.progress(&rig.session).free,
        ByteSize::new(FLOOR - 1)
    );

    // Nothing more is written once it has ended.
    rig.producer.push(&frames(10));
    let third = rig.recorder.pump();
    assert_eq!((third.frames, third.ended), (0, Some(StopReason::DiskFull)));

    let summary = rig
        .recorder
        .finish(&rig.session, StopReason::Requested)
        .unwrap();
    assert_eq!((summary.frames, summary.end), (40, StopReason::DiskFull));
    let done = manifest(&rig.spool);
    assert_eq!(done.end, Some(StopReason::DiskFull));
    assert_eq!(done.session.state, SessionState::Finished);
}

#[test]
fn what_the_input_loses_after_the_session_ended_is_not_the_sessions() {
    // A ring of 40 frames; the session ends at the checkpoint after 20.
    let mut rig = rig(layout(SampleFormat::S16Le, 4), 4000, 40);
    rig.free.store(FLOOR - 1, Ordering::SeqCst);
    rig.producer.push(&counting(4 * 20));
    assert_eq!(rig.recorder.pump().ended, Some(StopReason::DiskFull));
    assert_eq!(rig.counters.dropped_frames(), 0);

    // The input runs on and overflows the ring, as it would until someone stops it.
    rig.producer.push(&counting(4 * 100));
    assert!(rig.counters.dropped_frames() > 0);
    assert!(rig.counters.first_drop_at().is_some());
    assert_eq!(rig.recorder.progress(&rig.session).dropped_frames, 0);

    let summary = rig
        .recorder
        .finish(&rig.session, StopReason::Requested)
        .unwrap();
    assert_eq!(
        (summary.end, summary.dropped_frames),
        (StopReason::DiskFull, 0)
    );
    let done = manifest(&rig.spool);
    assert_eq!((done.dropped_frames, done.first_drop_frame), (0, None));
}

#[test]
fn a_lost_device_ends_the_session_after_what_it_delivered_is_written() {
    let mut rig = rig(layout(SampleFormat::S16Le, 4), 4000, 40);
    rig.producer.push(&counting(4 * 7));
    // The frames pushed before the loss are written, and the session ends with it.
    rig.counters.set_device_lost();
    let pumped = rig.recorder.pump();
    assert_eq!(
        (pumped.frames, pumped.ended),
        (7, Some(StopReason::DeviceLost))
    );
    assert_eq!(rig.recorder.pump().frames, 0, "nothing more is written");

    // Stopping afterwards says how it ended, not that it was asked.
    let summary = rig
        .recorder
        .finish(&rig.session, StopReason::Requested)
        .unwrap();
    assert_eq!((summary.end, summary.frames), (StopReason::DeviceLost, 7));
    assert_eq!(part_data(&rig.spool, 1), counting(4 * 7));
    let done = manifest(&rig.spool);
    assert_eq!(done.session.state, SessionState::Finished);
    assert_eq!(done.end, Some(StopReason::DeviceLost));
}

#[test]
fn a_device_that_is_not_lost_does_not_end_the_session() {
    let mut rig = rig(layout(SampleFormat::S16Le, 4), 4000, 40);
    rig.producer.push(&counting(4 * 7));
    assert_eq!(rig.recorder.pump().ended, None);
    assert!(!rig.counters.device_lost());
}

#[test]
fn a_session_is_refused_without_room_for_two_hours_and_the_floor_and_leaves_nothing() {
    let wanted = required_space(&layout(SampleFormat::S16Le, 4), ByteSize::new(FLOOR));
    // 4 frames a second of 4 bytes, for two hours, and the floor.
    assert_eq!(wanted, ByteSize::new(4 * 4 * 3600 * 2 + FLOOR));

    let dir = tempfile::tempdir().unwrap();
    let spool = dir.path().join("spool");
    let (_, consumer) = ring(4, 8, RtCounters::new());
    let refused = Recorder::create(
        &spool,
        RecorderConfig {
            session: SessionId::new("s1").unwrap(),
            device: "dev".parse().unwrap(),
            layout: layout(SampleFormat::S16Le, 4),
            cap: PartCap::default(),
            started_at: "2026-12-05T10:00:00Z".parse().unwrap(),
            floor: ByteSize::new(FLOOR),
        },
        consumer,
        RtCounters::new(),
        Box::new(|| ClockVerdict::Unknown),
        Arc::new(move |_: &Path| Ok(ByteSize::new(wanted.bytes() - 1))),
    );
    match refused {
        Err(CaptureError::NotEnoughSpace { free, needed }) => {
            assert_eq!((free, needed), (ByteSize::new(wanted.bytes() - 1), wanted));
        }
        Err(other) => panic!("another error: {other}"),
        Ok(_) => panic!("started without room"),
    }
    assert!(!spool.join("s1").exists());

    // Exactly enough is enough.
    assert!(build(layout(SampleFormat::S16Le, 4), 4000, 8, wanted.bytes()).is_ok());
}

#[test]
fn a_session_id_that_is_taken_is_not_reused() {
    let rig = rig(layout(SampleFormat::S16Le, 4), 4000, 8);
    let (_, consumer) = ring(4, 8, RtCounters::new());
    let again = Recorder::create(
        &rig.spool,
        RecorderConfig {
            session: rig.session.clone(),
            device: "dev".parse().unwrap(),
            layout: layout(SampleFormat::S16Le, 4),
            cap: PartCap::default(),
            started_at: "2026-12-05T10:00:00Z".parse().unwrap(),
            floor: ByteSize::new(0),
        },
        consumer,
        RtCounters::new(),
        Box::new(|| ClockVerdict::Unknown),
        Arc::new(|_: &Path| Ok(ByteSize::from_tb(1))),
    );
    assert!(matches!(again, Err(CaptureError::Failed { .. })));
}

#[test]
fn the_progress_has_the_meters_the_parts_and_the_clock() {
    // Rate 4, so a 4-byte frame and a cap of 8 bytes: 2 frames to a part.
    let mut rig = rig(layout(SampleFormat::S16Le, 4), 8, 64);
    let samples: [i16; 6] = [100, 0, -200, -32768, 32767, 50];
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    rig.producer.push(&bytes);
    rig.counters.set_driver(7, 4);
    rig.recorder.pump();
    let progress = rig.recorder.progress(&rig.session);
    assert_eq!(progress.frames, 3);
    assert_eq!((progress.part, progress.parts), (2, 2));
    assert_eq!(progress.clips, 2);
    assert_eq!(progress.peaks, [32767.0 / 32768.0, 1.0]);
    assert_eq!(
        progress.clock,
        ClockVerdict::BitExact {
            driver: "dev".into()
        }
    );
    assert_eq!(progress.format.channels, 2);
    assert_eq!(progress.dropped_frames, 0);
}

#[test]
fn a_clock_that_was_ever_off_leaves_the_recording_marked_not_bit_exact() {
    let mut rig = rig(layout(SampleFormat::S16Le, 4), 4000, 128);
    let frames = counting(4 * 20);
    // Checkpoint one: the graph is on another clock.
    *rig.clock.lock().unwrap() = ClockVerdict::NotBitExact {
        driver: "other".into(),
        graph_rate: 44_100,
    };
    rig.producer.push(&frames);
    rig.recorder.pump();
    assert!(manifest(&rig.spool).ever_not_exact);
    // Checkpoint two: back on the device's clock. The mark stays.
    *rig.clock.lock().unwrap() = ClockVerdict::BitExact {
        driver: "dev".into(),
    };
    rig.producer.push(&frames);
    rig.recorder.pump();
    let summary = rig
        .recorder
        .finish(&rig.session, StopReason::Requested)
        .unwrap();
    assert!(summary.ever_not_exact);
    let done = manifest(&rig.spool);
    assert!(done.ever_not_exact);
    assert_eq!(
        done.clock,
        ClockVerdict::BitExact {
            driver: "dev".into()
        }
    );
}

/// A session killed mid-write: two parts of 10 and 5 frames, the manifest from before either,
/// 3 stray bytes of a half frame on the last part, and the stub of a part never given a header.
fn crashed() -> (TempDir, PathBuf, PathBuf) {
    let mut rig = rig(layout(SampleFormat::S16Le, 4), 40, 64);
    rig.producer.push(&counting(4 * 15));
    assert_eq!(rig.recorder.pump().frames, 15);
    let Rig {
        _dir,
        spool,
        recorder,
        ..
    } = rig;
    drop(recorder);
    let session_dir = spool.join("s1");
    let mut last = std::fs::OpenOptions::new()
        .append(true)
        .open(session_dir.join("s1_0002.wav"))
        .unwrap();
    std::io::Write::write_all(&mut last, &[9, 9, 9]).unwrap();
    std::fs::write(session_dir.join("s1_0003.wav"), b"RIFF\0\0\0\0WA").unwrap();
    std::fs::write(session_dir.join("notes.txt"), b"not a part").unwrap();
    (_dir, spool, session_dir)
}

#[test]
fn startup_repair_finds_every_part_cuts_the_half_frame_deletes_the_stub_and_marks_it() {
    let (_dir, spool, session_dir) = crashed();
    // The manifest was written at the start: it lists no part, though two are there.
    let before = CaptureManifest::read(&session_dir.join(MANIFEST_FILE)).unwrap();
    assert_eq!(before.session.state, SessionState::Recording);
    assert_eq!(before.session.parts, []);

    let repaired = repair_spool(&spool);
    assert_eq!(repaired.len(), 1);
    assert_eq!(repaired[0].0, "s1");
    assert_eq!(
        *repaired[0].1.as_ref().unwrap(),
        Repair::Repaired {
            parts: 2,
            frames: 15,
            stubs_removed: 1,
            truncated_bytes: 3
        }
    );

    let after = CaptureManifest::read(&session_dir.join(MANIFEST_FILE)).unwrap();
    assert_eq!(after.session.state, SessionState::Interrupted);
    assert_eq!(
        after.session.parts,
        [
            PartInfo {
                name: "s1_0001.wav".into(),
                start_frame: 0,
                frames: 10,
                data_bytes: 40
            },
            PartInfo {
                name: "s1_0002.wav".into(),
                start_frame: 10,
                frames: 5,
                data_bytes: 20
            },
        ]
    );
    assert!(!session_dir.join("s1_0003.wav").exists());
    assert!(session_dir.join("notes.txt").exists());
    // The last part parses and holds the whole frames only.
    let file = std::fs::read(session_dir.join("s1_0002.wav")).unwrap();
    let info = parse_wav(&mut std::io::Cursor::new(&file)).unwrap();
    assert_eq!(info.data_size, 20);
    assert_eq!(&file[HEADER..HEADER + 20], &counting(60)[40..]);
}

#[test]
fn repairing_twice_changes_nothing_the_second_time() {
    let (_dir, spool, session_dir) = crashed();
    repair_spool(&spool);
    let once = std::fs::read(session_dir.join(MANIFEST_FILE)).unwrap();
    let again = repair_spool(&spool);
    assert_eq!(*again[0].1.as_ref().unwrap(), Repair::NothingToDo);
    assert_eq!(
        std::fs::read(session_dir.join(MANIFEST_FILE)).unwrap(),
        once
    );
}

#[test]
fn a_finished_session_is_left_alone_and_a_broken_directory_does_not_stop_the_rest() {
    let mut rig = rig(layout(SampleFormat::S16Le, 4), 4000, 64);
    rig.producer.push(&counting(40));
    rig.recorder.pump();
    let spool = rig.spool.clone();
    rig.recorder
        .finish(&rig.session, StopReason::Requested)
        .unwrap();
    std::fs::create_dir(spool.join("broken")).unwrap();
    std::fs::write(spool.join("loose-file"), b"x").unwrap();
    let before = std::fs::read(spool.join("s1").join(MANIFEST_FILE)).unwrap();

    let repaired = repair_spool(&spool);
    let names: Vec<_> = repaired.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["broken", "s1"]);
    assert!(repaired[0].1.is_err());
    assert_eq!(*repaired[1].1.as_ref().unwrap(), Repair::NothingToDo);
    assert_eq!(
        std::fs::read(spool.join("s1").join(MANIFEST_FILE)).unwrap(),
        before
    );
    assert!(repair_spool(&spool.join("no-such-spool")).is_empty());
}
