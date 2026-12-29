//! In-process NNG playback simulator for BDD tests.
//!
//! Implements the media_protocol Command/Response contract with an in-memory
//! queue. No PipeWire, no audio hardware — just queue management and now_playing state.

use media_protocol::{
    CanonicalHash, Command, ContentHash, PlayRef, Response, ResponseData, SourceName,
};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Shared state for the playback simulator.
#[derive(Debug, Default)]
pub struct PlaybackState {
    pub queue: VecDeque<(ContentHash, SourceName)>,
    pub now_playing: Option<ContentHash>,
}

/// Start a playback simulator on the given NNG IPC address.
/// Returns the shared state (for assertions) and a join handle.
pub fn start_playback_simulator(
    address: &str,
) -> (Arc<Mutex<PlaybackState>>, std::thread::JoinHandle<()>) {
    let state = Arc::new(Mutex::new(PlaybackState::default()));
    let state_clone = Arc::clone(&state);
    let addr = address.to_string();

    let (bound, bound_rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        run_simulator(&addr, &state_clone, bound);
    });

    // Wait until the server has bound (a bind failure drops the sender).
    bound_rx
        .recv()
        .expect("playback simulator failed to bind its address");

    (state, handle)
}

fn run_simulator(
    address: &str,
    state: &Arc<Mutex<PlaybackState>>,
    bound: std::sync::mpsc::Sender<()>,
) {
    let socket = nng::Socket::new(nng::Protocol::Rep0).expect("failed to create nng socket");
    socket.listen(address).expect("failed to listen on address");
    let _ = bound.send(());
    drop(bound);

    loop {
        let msg = match socket.recv() {
            Ok(m) => m,
            Err(_) => break,
        };

        let cmd: Command = match serde_json::from_slice(&msg) {
            Ok(c) => c,
            Err(e) => {
                let resp = Response::Err {
                    message: format!("Failed to parse command: {}", e),
                };
                let _ = send_response(&socket, &resp);
                continue;
            }
        };

        let resp = handle_command(cmd, state);
        let _ = send_response(&socket, &resp);
    }
}

fn send_response(socket: &nng::Socket, resp: &Response) -> Result<(), nng::Error> {
    let data = serde_json::to_vec(resp).expect("failed to serialize response");
    let msg = nng::Message::from(&data[..]);
    socket.send(msg).map_err(|(_, e)| e)
}

fn handle_command(cmd: Command, state: &Arc<Mutex<PlaybackState>>) -> Response {
    // Like the real playback: a command carrying a hash that is not a full
    // one is refused whole, so the queue is unchanged.
    if let Err(refusal) = cmd.check_canonical() {
        return refusal;
    }
    let mut s = state.lock().unwrap();

    match cmd {
        Command::QueueInsert { at, entries } => {
            if entries.is_empty() {
                return Response::Err {
                    message: "nothing to queue".to_string(),
                };
            }
            at.place(&mut s.queue, entries);
            ok_response()
        }
        Command::QueueList => {
            let hashes: Vec<ContentHash> = s.queue.iter().map(|(h, _)| h.clone()).collect();
            Response::Ok {
                data: Some(ResponseData::Queue(hashes)),
            }
        }
        Command::QueueClear => {
            s.queue.clear();
            ok_response()
        }
        Command::QueueRemove { hashes } => {
            let before = s.queue.len();
            s.queue.retain(|(h, _)| !hashes.contains(h));
            let removed = before - s.queue.len();
            Response::Ok {
                data: Some(ResponseData::Count(removed)),
            }
        }
        Command::QueueReplace { entries } => {
            s.queue = entries.into_iter().collect();
            ok_response()
        }
        Command::QueueNow {
            entries, up_next, ..
        } => {
            if entries.is_empty() {
                return Response::Err {
                    message: "nothing to play".to_string(),
                };
            }
            let mut entries = entries.into_iter();
            let (hash, _source) = entries.next().expect("the set is not empty");
            up_next.place(media_protocol::Deck::A, &mut s.queue, entries.collect());
            s.now_playing = Some(hash);
            ok_response()
        }
        Command::PlayQueue => {
            if let Some((hash, _source)) = s.queue.pop_front() {
                s.now_playing = Some(hash);
                ok_response()
            } else {
                Response::Err {
                    message: "Queue is empty".to_string(),
                }
            }
        }
        Command::Stop { .. } => {
            s.now_playing = None;
            ok_response()
        }
        // Playback holds full hashes only: a simulator holding another says so, it does not
        // answer "nothing".
        Command::NowPlaying => match s
            .now_playing
            .clone()
            .map(CanonicalHash::try_from)
            .transpose()
        {
            Ok(now) => Response::Ok {
                data: Some(ResponseData::NowPlaying(now.map(PlayRef::Track))),
            },
            Err(e) => Response::Err {
                message: e.to_string(),
            },
        },
        _ => Response::Err {
            message: format!("Unsupported command in simulator: {:?}", cmd),
        },
    }
}

fn ok_response() -> Response {
    Response::Ok { data: None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use media_protocol::{Deck, UpNext};

    fn hash(n: u64) -> ContentHash {
        ContentHash::new(format!("sha256:{:064x}", n))
    }

    fn entry(n: u64) -> (ContentHash, SourceName) {
        (hash(n), SourceName::audio())
    }

    fn play_now(entries: Vec<(ContentHash, SourceName)>) -> Command {
        Command::QueueNow {
            deck: Deck::A,
            entries,
            up_next: UpNext::Keep,
        }
    }

    #[test]
    fn play_now_replacing_swaps_out_up_next() {
        let state = Arc::new(Mutex::new(PlaybackState {
            queue: VecDeque::from(vec![entry(9)]),
            now_playing: Some(hash(8)),
        }));
        let cmd = Command::QueueNow {
            deck: Deck::A,
            entries: vec![entry(1), entry(2)],
            up_next: UpNext::Replace,
        };
        handle_command(cmd, &state);
        let s = state.lock().unwrap();
        assert_eq!(s.now_playing, Some(hash(1)));
        assert_eq!(s.queue, VecDeque::from(vec![entry(2)]));
    }

    #[test]
    fn play_now_when_idle_starts_the_first_and_queues_the_rest() {
        let state = Arc::new(Mutex::new(PlaybackState::default()));
        let resp = handle_command(play_now(vec![entry(1), entry(2)]), &state);
        assert!(matches!(resp, Response::Ok { .. }));
        let s = state.lock().unwrap();
        assert_eq!(s.now_playing, Some(hash(1)));
        assert_eq!(s.queue, VecDeque::from(vec![entry(2)]));
    }

    #[test]
    fn play_now_while_playing_cuts_current_and_keeps_up_next() {
        let state = Arc::new(Mutex::new(PlaybackState {
            queue: VecDeque::from(vec![entry(9)]),
            now_playing: Some(hash(8)),
        }));
        let resp = handle_command(play_now(vec![entry(1), entry(2)]), &state);
        assert!(matches!(resp, Response::Ok { .. }));
        let s = state.lock().unwrap();
        assert_eq!(s.now_playing, Some(hash(1)));
        assert_eq!(s.queue, VecDeque::from(vec![entry(2), entry(9)]));
    }

    #[test]
    fn play_now_with_nothing_is_refused_and_changes_nothing() {
        let state = Arc::new(Mutex::new(PlaybackState {
            queue: VecDeque::from(vec![entry(9)]),
            now_playing: Some(hash(8)),
        }));
        let resp = handle_command(play_now(Vec::new()), &state);
        assert!(matches!(resp, Response::Err { .. }));
        let s = state.lock().unwrap();
        assert_eq!(s.now_playing, Some(hash(8)));
        assert_eq!(s.queue, VecDeque::from(vec![entry(9)]));
    }
}
