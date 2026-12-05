//! Whether the graph ran on the capture device's clock at the recorded rate (design §3): the
//! recording is bit-exact only if nothing resampled between the device and the file.

use capture_protocol::ClockVerdict;
use pipewire_dump::NodeInfo;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// What the callbacks have reported of the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Graph {
    /// The node that drives the graph (the id of `spa_io_clock`), 0 before it is known.
    pub driver_id: u32,
    /// The rate the graph runs at, 0 before it is known.
    pub rate: u32,
    /// Buffers received so far.
    pub callbacks: u64,
}

/// The verdict for a graph driven by `driver_id` at `graph.rate`, for the capture `device`
/// recorded at `wanted_rate`. `driver` is the driving node, when it could be looked up.
///
/// Bit-exact when the driver is the device's own node, or a node of the same card (its sink,
/// say, which shares the card's clock), and the graph runs at the recorded rate. Anything else
/// means the graph may have resampled: not bit-exact. Unknown until a buffer has arrived and
/// told who drives.
pub fn verdict(
    device: &NodeInfo,
    wanted_rate: u32,
    graph: Graph,
    driver: Option<&NodeInfo>,
) -> ClockVerdict {
    if graph.callbacks == 0 || graph.driver_id == 0 || graph.rate == 0 {
        return ClockVerdict::Unknown;
    }
    let same_node = graph.driver_id == device.id;
    let same_card = match (driver.and_then(|d| d.device_id), device.device_id) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    };
    let name = match driver {
        Some(driver) => driver.name.clone(),
        None if same_node => device.name.clone(),
        None => format!("node {}", graph.driver_id),
    };
    if (same_node || same_card) && graph.rate == wanted_rate {
        ClockVerdict::BitExact { driver: name }
    } else {
        ClockVerdict::NotBitExact {
            driver: name,
            graph_rate: graph.rate,
        }
    }
}

/// Finds a node of the graph by its id (a `pw-dump`: slow, and it may fail).
pub type NodeLookup = Arc<dyn Fn(u32) -> Option<NodeInfo> + Send + Sync>;

/// Starts a job on a thread of its own; an error when no thread could be started.
pub type Spawner = Box<dyn Fn(Box<dyn FnOnce() + Send>) -> std::io::Result<()> + Send + Sync>;

/// How long after a failed lookup the driver is looked up again.
pub const RETRY_AFTER: Duration = Duration::from_secs(5);

/// What is known of a driver other than the device.
enum Entry {
    /// A lookup is running.
    Pending,
    Found(NodeInfo),
    /// The lookup found nothing, at this time.
    Failed(Instant),
}

/// Judges the graph for one device and rate. The driver is looked up by a job of its own, the
/// first time it is seen: `judge` is called under the recorder's lock, by the writer at each
/// checkpoint and by every status, and must never wait for a `pw-dump`. Until the lookup is
/// answered the verdict is `Unknown` (which does not mark the recording as not bit-exact). A
/// lookup that found nothing is tried again after [`RETRY_AFTER`].
pub struct ClockJudge {
    device: NodeInfo,
    wanted_rate: u32,
    lookup: NodeLookup,
    spawn: Spawner,
    known: Arc<Mutex<HashMap<u32, Entry>>>,
}

fn lock(known: &Mutex<HashMap<u32, Entry>>) -> MutexGuard<'_, HashMap<u32, Entry>> {
    // A panic in a lookup leaves nothing half-done in the map.
    known.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ClockJudge {
    pub fn new(device: NodeInfo, wanted_rate: u32, lookup: NodeLookup) -> Self {
        let spawn: Spawner = Box::new(|job| {
            thread::Builder::new()
                .name("capture-driver-lookup".into())
                .spawn(job)
                .map(|_| ())
        });
        Self::with_spawner(device, wanted_rate, lookup, spawn)
    }

    pub fn with_spawner(
        device: NodeInfo,
        wanted_rate: u32,
        lookup: NodeLookup,
        spawn: Spawner,
    ) -> Self {
        Self {
            device,
            wanted_rate,
            lookup,
            spawn,
            known: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn judge(&self, graph: Graph) -> ClockVerdict {
        self.judge_at(graph, Instant::now())
    }

    /// As [`judge`](Self::judge), at the time `now`.
    pub fn judge_at(&self, graph: Graph, now: Instant) -> ClockVerdict {
        if graph.callbacks == 0 || graph.driver_id == 0 || graph.rate == 0 {
            return ClockVerdict::Unknown;
        }
        // The device's own node needs no lookup.
        if graph.driver_id == self.device.id {
            return verdict(&self.device, self.wanted_rate, graph, Some(&self.device));
        }
        let id = graph.driver_id;
        let found = {
            let mut known = lock(&self.known);
            match known.get(&id) {
                Some(Entry::Found(node)) => Some(node.clone()),
                Some(Entry::Pending) => return ClockVerdict::Unknown,
                Some(Entry::Failed(at)) if now.saturating_duration_since(*at) < RETRY_AFTER => {
                    return ClockVerdict::Unknown
                }
                Some(Entry::Failed(_)) | None => {
                    known.insert(id, Entry::Pending);
                    None
                }
            }
        };
        match found {
            Some(node) => verdict(&self.device, self.wanted_rate, graph, Some(&node)),
            None => {
                self.start_lookup(id, now);
                ClockVerdict::Unknown
            }
        }
    }

    /// Look the driver `id` up on a thread of its own and record the answer. The map is not
    /// held while the lookup runs.
    fn start_lookup(&self, id: u32, now: Instant) {
        let lookup = Arc::clone(&self.lookup);
        let known = Arc::clone(&self.known);
        let job = Box::new(move || {
            let entry = match lookup(id) {
                Some(node) => Entry::Found(node),
                None => Entry::Failed(now),
            };
            lock(&known).insert(id, entry);
        });
        if (self.spawn)(job).is_err() {
            lock(&self.known).insert(id, Entry::Failed(now));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    fn node(id: u32, name: &str, device_id: Option<u32>) -> NodeInfo {
        NodeInfo {
            id,
            name: name.to_string(),
            description: String::new(),
            media_class: String::new(),
            device_id,
            current_rate: None,
        }
    }

    fn tascam() -> NodeInfo {
        node(66, "tascam_in", Some(51))
    }

    fn graph(driver_id: u32, rate: u32) -> Graph {
        Graph {
            driver_id,
            rate,
            callbacks: 10,
        }
    }

    #[test]
    fn the_device_driving_the_graph_at_the_recorded_rate_is_bit_exact() {
        assert_eq!(
            verdict(&tascam(), 48_000, graph(66, 48_000), Some(&tascam())),
            ClockVerdict::BitExact {
                driver: "tascam_in".into()
            }
        );
        // The driver need not have been looked up for its own node.
        assert_eq!(
            verdict(&tascam(), 48_000, graph(66, 48_000), None),
            ClockVerdict::BitExact {
                driver: "tascam_in".into()
            }
        );
    }

    #[test]
    fn a_node_of_the_same_card_drives_the_same_clock() {
        let sink = node(65, "tascam_out", Some(51));
        assert_eq!(
            verdict(&tascam(), 48_000, graph(65, 48_000), Some(&sink)),
            ClockVerdict::BitExact {
                driver: "tascam_out".into()
            }
        );
    }

    #[test]
    fn another_clock_is_not_bit_exact_and_says_who_and_at_what_rate() {
        let fosi = node(67, "fosi_out", Some(52));
        assert_eq!(
            verdict(&tascam(), 48_000, graph(67, 44_100), Some(&fosi)),
            ClockVerdict::NotBitExact {
                driver: "fosi_out".into(),
                graph_rate: 44_100
            }
        );
        // A driver that is not a card at all (a dummy driver), or one that is not known.
        let dummy = node(3, "Dummy-Driver", None);
        assert!(verdict(&tascam(), 48_000, graph(3, 48_000), Some(&dummy)).is_not_exact());
        assert_eq!(
            verdict(&tascam(), 48_000, graph(99, 48_000), None),
            ClockVerdict::NotBitExact {
                driver: "node 99".into(),
                graph_rate: 48_000
            }
        );
    }

    #[test]
    fn the_right_clock_at_the_wrong_rate_is_not_bit_exact() {
        assert_eq!(
            verdict(&tascam(), 48_000, graph(66, 96_000), Some(&tascam())),
            ClockVerdict::NotBitExact {
                driver: "tascam_in".into(),
                graph_rate: 96_000
            }
        );
    }

    #[test]
    fn nothing_is_known_before_a_buffer_has_told_who_drives() {
        for unknown in [
            Graph {
                callbacks: 0,
                ..graph(66, 48_000)
            },
            graph(0, 48_000),
            graph(66, 0),
        ] {
            assert_eq!(
                verdict(&tascam(), 48_000, unknown, Some(&tascam())),
                ClockVerdict::Unknown
            );
        }
    }

    /// What the graph has: the Tascam's sink on its card, the Fosi's on another.
    fn graph_node(id: u32) -> Option<NodeInfo> {
        match id {
            65 => Some(node(65, "tascam_out", Some(51))),
            67 => Some(node(67, "fosi_out", Some(52))),
            _ => None,
        }
    }

    type Handles = Arc<Mutex<Vec<thread::JoinHandle<()>>>>;

    /// A judge whose lookups run on real threads, which the test joins; the lookup of a driver
    /// waits for `gate` to send, and is counted.
    fn judge_with_gate(
        lookups: &Arc<AtomicUsize>,
        gate: mpsc::Receiver<()>,
    ) -> (ClockJudge, Handles) {
        let counted = Arc::clone(lookups);
        let gate = Mutex::new(gate);
        let handles: Handles = Arc::new(Mutex::new(Vec::new()));
        let spawned = Arc::clone(&handles);
        let judge = ClockJudge::with_spawner(
            tascam(),
            48_000,
            Arc::new(move |id| {
                counted.fetch_add(1, Ordering::SeqCst);
                gate.lock().unwrap().recv().unwrap();
                graph_node(id)
            }),
            Box::new(move |job| {
                spawned.lock().unwrap().push(thread::spawn(job));
                Ok(())
            }),
        );
        (judge, handles)
    }

    fn join_all(handles: &Handles) {
        let all: Vec<_> = handles.lock().unwrap().drain(..).collect();
        for handle in all {
            handle.join().unwrap();
        }
    }

    #[test]
    fn a_driver_is_not_waited_for_and_is_looked_up_once() {
        let lookups = Arc::new(AtomicUsize::new(0));
        let (release, gate) = mpsc::channel();
        let (judge, handles) = judge_with_gate(&lookups, gate);

        // The lookup blocks until released: were it inline, this would never return.
        for _ in 0..3 {
            assert_eq!(judge.judge(graph(67, 44_100)), ClockVerdict::Unknown);
        }
        release.send(()).unwrap();
        join_all(&handles);
        assert_eq!(
            judge.judge(graph(67, 44_100)),
            ClockVerdict::NotBitExact {
                driver: "fosi_out".into(),
                graph_rate: 44_100
            }
        );
        assert!(judge.judge(graph(67, 44_100)).is_not_exact());
        assert_eq!(lookups.load(Ordering::SeqCst), 1, "one lookup per driver");
        assert!(
            handles.lock().unwrap().is_empty(),
            "no second lookup started"
        );
    }

    #[test]
    fn the_device_itself_is_never_looked_up_and_nothing_is_known_before_a_buffer() {
        let lookups = Arc::new(AtomicUsize::new(0));
        let (_release, gate) = mpsc::channel();
        let (judge, handles) = judge_with_gate(&lookups, gate);
        assert!(matches!(
            judge.judge(graph(66, 48_000)),
            ClockVerdict::BitExact { .. }
        ));
        assert_eq!(
            judge.judge(Graph {
                callbacks: 0,
                ..graph(67, 44_100)
            }),
            ClockVerdict::Unknown
        );
        assert_eq!(lookups.load(Ordering::SeqCst), 0);
        assert!(handles.lock().unwrap().is_empty());
    }

    /// A judge whose lookups run at once, in the caller; the lookup finds nothing the first
    /// `misses` times it is asked.
    fn judge_that_misses(lookups: &Arc<AtomicUsize>, misses: usize) -> ClockJudge {
        let counted = Arc::clone(lookups);
        ClockJudge::with_spawner(
            tascam(),
            48_000,
            Arc::new(move |id| {
                let before = counted.fetch_add(1, Ordering::SeqCst);
                (before >= misses).then(|| graph_node(id)).flatten()
            }),
            Box::new(|job| {
                job();
                Ok(())
            }),
        )
    }

    #[test]
    fn a_lookup_that_found_nothing_is_unknown_and_is_tried_again_later() {
        let lookups = Arc::new(AtomicUsize::new(0));
        let judge = judge_that_misses(&lookups, 1);
        let t0 = Instant::now();

        // Not found: unknown, which is not "not bit-exact".
        assert_eq!(judge.judge_at(graph(65, 48_000), t0), ClockVerdict::Unknown);
        assert_eq!(lookups.load(Ordering::SeqCst), 1);
        // Not asked again before the retry time.
        let soon = t0 + RETRY_AFTER - Duration::from_millis(1);
        assert_eq!(
            judge.judge_at(graph(65, 48_000), soon),
            ClockVerdict::Unknown
        );
        assert_eq!(lookups.load(Ordering::SeqCst), 1);
        // Asked again after it, and found.
        let later = t0 + RETRY_AFTER;
        assert_eq!(
            judge.judge_at(graph(65, 48_000), later),
            ClockVerdict::Unknown
        );
        assert_eq!(lookups.load(Ordering::SeqCst), 2);
        assert_eq!(
            judge.judge_at(graph(65, 48_000), later),
            ClockVerdict::BitExact {
                driver: "tascam_out".into()
            }
        );
        assert_eq!(lookups.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_lookup_that_could_not_be_started_is_a_failure_to_retry_not_a_hang() {
        let judge = ClockJudge::with_spawner(
            tascam(),
            48_000,
            Arc::new(graph_node),
            Box::new(|_| Err(std::io::Error::other("no threads"))),
        );
        let t0 = Instant::now();
        assert_eq!(judge.judge_at(graph(65, 48_000), t0), ClockVerdict::Unknown);
        assert_eq!(judge.judge_at(graph(65, 48_000), t0), ClockVerdict::Unknown);
    }
}
