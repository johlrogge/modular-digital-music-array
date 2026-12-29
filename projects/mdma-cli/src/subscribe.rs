use crate::ctx::Ctx;
use color_eyre::eyre::eyre;
use color_eyre::Result;
use colored::Colorize;
use event_protocol::{from_topic_message, PlaybackEvent, TOPIC_PLAYBACK};
use hicli::Arg;
use mdma_client::LibraryBackend;
use nng::options::Options;
use track_formatter::short_hash;

/// Topic filter, e.g. "playback/track_started" (default: all playback events)
// Stays a String: a topic is a free-form subscription prefix with no domain rule.
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "topic", metavar = "TOPIC", complete = complete_topics)]
pub(crate) struct TopicArg(pub Option<String>);

/// The topics the services publish, that start with `typed` (a topic is a prefix, so
/// the group topics `playback/` and `acid/` are offered too).
fn complete_topics(typed: &str) -> Vec<hicli::Candidate> {
    use event_protocol::*;
    [
        TOPIC_PLAYBACK,
        TOPIC_TRACK_STARTED,
        TOPIC_TRACK_ENDED,
        TOPIC_TRACK_STOPPED,
        TOPIC_TRACK_PAUSED,
        TOPIC_TRACK_RESUMED,
        TOPIC_QUEUE_CHANGED,
        TOPIC_POSITION_UPDATE,
        TOPIC_SESSION_STARTED,
        TOPIC_SESSION_ENDED,
        TOPIC_ACID,
        TOPIC_ACID_FACTS_ASSERTED,
        TOPIC_ACID_FACTS_RETRACTED,
    ]
    .into_iter()
    .filter(|topic| topic.starts_with(typed))
    .map(|topic| (topic.to_string(), None))
    .collect()
}

/// Subscribe to real-time events from the playback system
#[hicli::command]
pub(crate) fn subscribe(topic: TopicArg, ctx: &Ctx) -> Result<()> {
    let TopicArg(topic) = topic;
    // Event gateway of the resolved node (tcp://<ip>:5556)
    let addr = ctx.node().event_gateway()?.ok_or_else(needs_remote_node)?;
    let library = ctx.node().library()?;
    listen(&addr, topic.as_deref(), Some(&library))
}

fn needs_remote_node() -> color_eyre::Report {
    eyre!(
        "Subscribe needs a remote node.\n\
         Set --node or MDMA_NODE to the hostname of your MDMA device"
    )
}

fn listen(
    event_gateway: &str,
    topic: Option<&str>,
    library: Option<&LibraryBackend>,
) -> Result<()> {
    use std::io::IsTerminal;

    let socket = nng::Socket::new(nng::Protocol::Sub0)
        .map_err(|e| color_eyre::eyre::eyre!("Failed to create Sub0 socket: {}", e))?;

    // Subscribe to the requested topic prefix, or all playback events
    let sub_topic = topic.unwrap_or(TOPIC_PLAYBACK);
    socket
        .set_opt::<nng::options::protocol::pubsub::Subscribe>(sub_topic.as_bytes().to_vec())
        .map_err(|e| color_eyre::eyre::eyre!("Failed to set subscription: {}", e))?;

    // Resolve hostname for .local mDNS addresses
    let resolved = nng_transport::resolve_tcp_hostname(event_gateway)
        .map_err(|e| color_eyre::eyre::eyre!("Failed to resolve address: {}", e))?;

    socket
        .dial(&resolved)
        .map_err(|e| color_eyre::eyre::eyre!("Failed to connect to {}: {}", event_gateway, e))?;

    let is_tty = std::io::stdout().is_terminal();

    if is_tty {
        eprintln!("Subscribed to {} (topic: {})", event_gateway, sub_topic);
        eprintln!("Waiting for events... (Ctrl-C to stop)");
    }

    loop {
        let msg = socket
            .recv()
            .map_err(|e| color_eyre::eyre::eyre!("Receive error: {}", e))?;

        match from_topic_message(msg.as_slice()) {
            // A newer playback's event: nothing to show.
            Ok((_topic, PlaybackEvent::Unknown)) => {}
            Ok((_topic, event)) => {
                if is_tty {
                    print_event_human(&event, library);
                } else {
                    // Pipe mode: raw JSON, one line per event
                    println!(
                        "{}",
                        serde_json::to_string(&event).unwrap_or_else(|_| format!("{:?}", event))
                    );
                }
            }
            Err(e) => {
                eprintln!("Failed to parse event: {}", e);
            }
        }
    }
}

/// The deck an event is about as a line prefix, `[A] `; empty for node-scoped events.
fn deck_prefix(event: &PlaybackEvent) -> String {
    event
        .deck()
        .map(|deck| format!("[{deck}] "))
        .unwrap_or_default()
}

fn print_event_human(event: &PlaybackEvent, library: Option<&LibraryBackend>) {
    if let Some(line) = human_line(event, library) {
        println!("{}{}", deck_prefix(event).bright_black(), line);
    }
}

/// The human-readable line for an event, or `None` for one that is not shown
/// (position updates are high-frequency).
fn human_line(event: &PlaybackEvent, library: Option<&LibraryBackend>) -> Option<String> {
    let line = match event {
        PlaybackEvent::TrackStarted { hash, .. } => {
            let track_info = library.and_then(|lib| lib.get_track(hash).ok());
            match track_info {
                Some(track) => {
                    let artist = track.artist.as_deref().unwrap_or("Unknown");
                    let title = track.title.as_deref().unwrap_or("Unknown");
                    let duration = track
                        .duration
                        .map(|d| format!(" [{}]", d))
                        .unwrap_or_default();
                    format!(
                        "{} {} {} - {}{}",
                        "▶".green().bold(),
                        short_hash(&track.content_hash).bright_black(),
                        artist.green(),
                        title.bold(),
                        duration.bright_black()
                    )
                }
                None => format!(
                    "{} {}",
                    "▶ started".green().bold(),
                    hash.as_str().bright_black()
                ),
            }
        }
        PlaybackEvent::TrackEnded { hash, .. } => format!(
            "{} {}",
            "■ ended".yellow().bold(),
            hash.as_str().bright_black()
        ),
        PlaybackEvent::TrackStopped { hash, .. } => format!(
            "{} {}",
            "⏹ stopped".red().bold(),
            hash.as_str().bright_black()
        ),
        PlaybackEvent::TrackPaused { hash, .. } => format!(
            "{} {}",
            "⏸ paused".yellow().bold(),
            hash.to_string().bright_black()
        ),
        PlaybackEvent::TrackResumed { hash, .. } => format!(
            "{} {}",
            "▶ resumed".green().bold(),
            hash.to_string().bright_black()
        ),
        PlaybackEvent::QueueChanged { length } => format!(
            "{} {} track(s)",
            "♫ queue".blue().bold(),
            length.to_string().bold()
        ),
        PlaybackEvent::PositionUpdate { .. } => return None,
        PlaybackEvent::SessionStarted { id } => format!(
            "{} {}",
            "◉ session started".cyan().bold(),
            id.to_string().bright_black()
        ),
        PlaybackEvent::SessionEnded { id } => format!(
            "{} {}",
            "◎ session ended".cyan().bold(),
            id.to_string().bright_black()
        ),
        PlaybackEvent::OutputChanged { health } => {
            format!("{} {}", "◈ output".cyan().bold(), health)
        }
        // A newer playback's event: nothing this CLI can say about it.
        PlaybackEvent::Unknown => return None,
        PlaybackEvent::MuteChanged { muted } => format!(
            "{} {}",
            "◈ output".cyan().bold(),
            if *muted { "muted" } else { "unmuted" }
        ),
        PlaybackEvent::PreviewStarted { hash, back_to, .. } => format!(
            "{} {} {}",
            "◐ preview".magenta().bold(),
            hash.to_string().bright_black(),
            match back_to {
                Some(held) => format!("(back to {})", held.as_str()),
                None => "(back stops)".to_string(),
            }
            .bright_black()
        ),
        PlaybackEvent::PreviewEnded { hash, resumed, .. } => format!(
            "{} {} {}",
            "◑ preview ended".magenta().bold(),
            hash.to_string().bright_black(),
            match resumed {
                Some(held) => format!("(back to {})", held.as_str()),
                None => "(stopped)".to_string(),
            }
            .bright_black()
        ),
    };
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::{deck_prefix, human_line, subscribe, TopicArg};
    use crate::test_support::{failure_text, local_ctx, run_arg};
    use event_protocol::PlaybackEvent;
    use mdma_client::{ContentHash, Deck, PlayRef};

    fn audible() -> PlayRef {
        PlayRef::Track(
            ContentHash::new(format!("sha256:{}", "a".repeat(64)))
                .try_into()
                .unwrap(),
        )
    }

    #[test]
    fn a_recording_held_as_a_listen_is_named_by_its_id() {
        let recording = PlayRef::Recording("1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9".parse().unwrap());
        let line = human_line(
            &PlaybackEvent::PreviewStarted {
                hash: recording,
                back_to: Some(ContentHash::new("sha256:held")),
                deck: Deck::A,
            },
            None,
        )
        .unwrap();
        let line = crate::test_support::strip_ansi(&line);
        assert!(
            line.contains("recording:1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9 (back to sha256:held)"),
            "{line}"
        );
    }

    #[test]
    fn human_output_names_the_deck_of_deck_events_only() {
        let hash = audible();
        assert_eq!(
            deck_prefix(&PlaybackEvent::TrackPaused {
                hash,
                deck: Deck::B
            }),
            "[B] "
        );
        assert_eq!(deck_prefix(&PlaybackEvent::QueueChanged { length: 1 }), "");
    }

    #[test]
    fn human_output_hides_position_updates_and_shows_the_rest() {
        let hash = audible();
        assert_eq!(
            human_line(
                &PlaybackEvent::PositionUpdate {
                    hash: hash.clone(),
                    position_ms: 1,
                    duration_ms: 2,
                    deck: Deck::A,
                },
                None
            ),
            None
        );
        assert!(human_line(
            &PlaybackEvent::TrackPaused {
                hash,
                deck: Deck::A
            },
            None
        )
        .is_some());
    }

    #[test]
    fn human_output_says_when_the_node_is_muted() {
        let line = human_line(&PlaybackEvent::MuteChanged { muted: true }, None).expect("a line");
        assert!(
            line.contains("muted") && !line.contains("unmuted"),
            "{line}"
        );
        let line = human_line(&PlaybackEvent::MuteChanged { muted: false }, None).expect("a line");
        assert!(line.contains("unmuted"), "{line}");
    }

    #[test]
    fn subscribe_needs_a_remote_node() {
        assert_eq!(
            failure_text(subscribe(TopicArg(None), &local_ctx())),
            "Subscribe needs a remote node.\n\
             Set --node or MDMA_NODE to the hostname of your MDMA device"
        );
    }

    #[test]
    fn topic_arg_parser_is_an_optional_option() {
        assert_eq!(run_arg::<TopicArg>(&[]), Ok(TopicArg(None)));
        assert_eq!(
            run_arg::<TopicArg>(&["--topic", "playback/track_started"]),
            Ok(TopicArg(Some("playback/track_started".to_string())))
        );
        assert!(run_arg::<TopicArg>(&["--topic"]).is_err());
    }
}
