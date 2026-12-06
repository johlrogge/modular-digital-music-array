//! In-process NNG playback simulator for BDD tests.
//!
//! Implements the media_protocol Command/Response contract with an in-memory
//! queue. No PipeWire, no audio hardware — just queue management and now_playing state.

use media_protocol::{Command, ContentHash, Response, ResponseData, SourceName};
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

    let handle = std::thread::spawn(move || {
        run_simulator(&addr, &state_clone);
    });

    // Give the server a moment to bind
    std::thread::sleep(std::time::Duration::from_millis(50));

    (state, handle)
}

fn run_simulator(address: &str, state: &Arc<Mutex<PlaybackState>>) {
    let socket = nng::Socket::new(nng::Protocol::Rep0).expect("failed to create nng socket");
    socket.listen(address).expect("failed to listen on address");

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
        Command::QueueAppend { hash, source } => {
            s.queue.push_back((hash, source));
            ok_response()
        }
        Command::QueueNext { hash, source } => {
            s.queue.push_front((hash, source));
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
        Command::QueueNow { entries, .. } => {
            if entries.is_empty() {
                return Response::Err {
                    message: "nothing to play".to_string(),
                };
            }
            for entry in entries.into_iter().rev() {
                s.queue.push_front(entry);
            }
            let (hash, _source) = s.queue.pop_front().expect("entries were just queued");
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
        Command::NowPlaying => Response::Ok {
            data: Some(ResponseData::NowPlaying(s.now_playing.clone())),
        },
        _ => Response::Err {
            message: format!("Unsupported command in simulator: {:?}", cmd),
        },
    }
}

fn ok_response() -> Response {
    Response::Ok { data: None }
}
