use crate::ctx::Ctx;
use crate::output::{display_error, library_error};
use crate::preview::PreviewTarget;
use crate::seek::SeekArg;
use color_eyre::eyre::eyre;
use color_eyre::Result;
use hicli::Arg;
use library_ipc_client::ContentHash;
use mdma_client::{AudioOutputConfig, Deck, PlayRef, PlaybackBackend, RateConversion};
use track_formatter::short_hash;

/// Start playback from the queue (use `mdma queue append <hash>` to enqueue tracks)
#[hicli::command]
pub(crate) fn start(ctx: &Ctx) -> Result<()> {
    let playback = ctx.node().playback()?;
    playback.play_queue().map_err(display_error)?;
    println!("Playing from queue");
    Ok(())
}

/// Stop playback on deck A
#[hicli::command]
pub(crate) fn stop(ctx: &Ctx) -> Result<()> {
    let playback = ctx.node().playback()?;
    playback.stop(Deck::A).map_err(display_error)?;

    println!("Stopped");
    Ok(())
}

/// Pause playback on deck A (keeps the current track loaded; resume to continue)
#[hicli::command]
pub(crate) fn pause(ctx: &Ctx) -> Result<()> {
    let playback = ctx.node().playback()?;
    playback.pause(Deck::A).map_err(display_error)?;

    println!("Paused");
    Ok(())
}

/// Resume playback on deck A after a pause
#[hicli::command]
pub(crate) fn resume(ctx: &Ctx) -> Result<()> {
    let playback = ctx.node().playback()?;
    playback.resume(Deck::A).map_err(display_error)?;

    println!("Resumed");
    Ok(())
}

/// Seek the track that is playing on deck A
///
/// TIME is seconds, or M:SS or H:MM:SS, and goes exactly there. +Nb and -Nb
/// move N beats from the nearest beat and need the track to have a beat grid.
/// A time past the end goes to the end. Playing stays playing and paused stays
/// paused. A value that starts with - needs `--` before it.
///
/// # Examples
///
/// ```sh
/// mdma playback seek 1:30
/// mdma playback seek +8b
/// mdma playback seek -- -8b
/// ```
#[hicli::command]
pub(crate) fn seek(target: SeekArg, ctx: &Ctx) -> Result<()> {
    let playback = ctx.node().playback()?;
    let SeekArg(target) = target;
    println!(
        "{}",
        crate::seek::run(&playback, || ctx.node().library(), target)?
    );
    Ok(())
}

/// Preview a track over what is playing on deck A, or go back
///
/// Give a HASH to hear that track at once. What was playing is held (which
/// track, where in it, and whether it played), and playback goes back to it by
/// itself when the preview ends. Previewing again replaces the preview and
/// keeps what is held. `--back` goes back now. While previewing, pause, resume
/// and seek act on the preview, skip and starting the queue are refused, and
/// stop ends everything. A preview is not a play.
///
/// # Examples
///
/// ```sh
/// mdma playback preview abcd1234
/// mdma playback preview --back
/// ```
#[hicli::command]
pub(crate) fn preview(target: PreviewTarget, ctx: &Ctx) -> Result<()> {
    let playback = ctx.node().playback()?;
    println!(
        "{}",
        crate::preview::run(&playback, || ctx.node().library(), target)?
    );
    Ok(())
}

/// Skip to the next track in the queue
#[hicli::command]
pub(crate) fn skip(ctx: &Ctx) -> Result<()> {
    let playback = ctx.node().playback()?;
    playback.skip().map_err(display_error)?;

    println!("Skipped");
    Ok(())
}

/// The hash of the track that is playing; an error when nothing is, or when a recording is (it is
/// no library track).
pub(crate) fn playing_track(playback: &PlaybackBackend) -> Result<ContentHash> {
    match playback.now_playing().map_err(display_error)? {
        None => Err(eyre!("Nothing playing")),
        Some(PlayRef::Track(hash)) => Ok(hash.into()),
        Some(PlayRef::Recording(id)) => {
            Err(eyre!("A recording is playing ({id}), not a library track"))
        }
    }
}

/// Show what is currently playing
#[hicli::command]
pub(crate) fn now(ctx: &Ctx) -> Result<()> {
    use std::io::IsTerminal;
    let playback = ctx.node().playback()?;
    // The library is only consulted on a terminal, where the track is shown in full.
    let library = std::io::stdout()
        .is_terminal()
        .then(|| ctx.node().library())
        .transpose()?;
    let h = match playback.now_playing().map_err(display_error)? {
        None => return Err(eyre!("Nothing playing")),
        Some(PlayRef::Recording(id)) => {
            println!("recording {id}");
            return Ok(());
        }
        Some(PlayRef::Track(hash)) => ContentHash::from(hash),
    };
    match library {
        None => println!("{}", h.as_str()),
        Some(library) => {
            let track = library.get_track(&h).map_err(library_error)?;
            let artist = track.artist.as_deref().unwrap_or("-");
            let title = track.title.as_deref().unwrap_or("-");
            let duration = track
                .duration
                .map(|d| d.to_string())
                .unwrap_or_else(|| "-".to_string());
            println!("{}  {} - {}  [{}]", short_hash(&h), artist, title, duration);
        }
    }
    Ok(())
}

/// Show the current session ID (a session spans from first play to queue empty)
#[hicli::command]
pub(crate) fn session(ctx: &Ctx) -> Result<()> {
    let playback = ctx.node().playback()?;
    match playback.session().map_err(display_error)? {
        Some(id) => println!("{}", id),
        None => println!("No active session"),
    }
    Ok(())
}

/// List available audio output devices
#[hicli::command]
pub(crate) fn outputs(ctx: &Ctx) -> Result<()> {
    let playback = ctx.node().playback()?;
    let sinks = playback.list_audio_outputs().map_err(display_error)?;
    println!("{:<40} {:<40} MAX RATE", "NAME", "DESCRIPTION");
    println!("{}", "-".repeat(90));
    for sink in &sinks {
        println!(
            "{:<40} {:<40} {}",
            sink.name,
            sink.description.as_deref().unwrap_or("-"),
            sink.max_sample_rate
                .map(|r| r.to_string())
                .unwrap_or_else(|| "-".to_string())
        );
    }
    Ok(())
}

/// Device name as shown by `mdma playback outputs`
// Stays a String: device names have no domain rule; the service reports unknown ones.
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "NAME")]
pub(crate) struct OutputNameArg(pub String);

/// Select an audio output device by name
#[hicli::command]
pub(crate) fn set_output(name: OutputNameArg, ctx: &Ctx) -> Result<()> {
    let OutputNameArg(name) = name;
    let playback = ctx.node().playback()?;
    let cfg = playback.set_audio_output(name).map_err(display_error)?;
    let device = cfg.device_name.as_deref().unwrap_or("auto");
    let stream = describe_stream(&cfg);
    println!("Audio output set to: {device} ({stream})");
    Ok(())
}

/// Mute the node: it plays on, its clock and plays unchanged, with no sound
#[hicli::command]
pub(crate) fn mute(ctx: &Ctx) -> Result<()> {
    set_mute(true, ctx)
}

/// Unmute the node
#[hicli::command]
pub(crate) fn unmute(ctx: &Ctx) -> Result<()> {
    set_mute(false, ctx)
}

fn set_mute(muted: bool, ctx: &Ctx) -> Result<()> {
    let playback = ctx.node().playback()?;
    let now = playback.set_mute(muted).map_err(display_error)?;
    println!("{}", mute_line(now));
    Ok(())
}

/// What `mute` and `unmute` say the node now is.
fn mute_line(muted: bool) -> &'static str {
    if muted {
        "Muted: the node plays on with no sound"
    } else {
        "Unmuted"
    }
}

/// Show the currently selected audio output
#[hicli::command]
pub(crate) fn get_output(ctx: &Ctx) -> Result<()> {
    let playback = ctx.node().playback()?;
    let cfg = playback.get_audio_output().map_err(display_error)?;
    let device = cfg.device_name.as_deref().unwrap_or("auto");
    println!("{device} ({})", describe_stream(&cfg));
    Ok(())
}

/// How the output stream runs now: its rate, and how the track gets there
/// when the source says.
fn describe_stream(cfg: &AudioOutputConfig) -> String {
    let Some(rate) = cfg.sample_rate else {
        return "no output".to_string();
    };
    match cfg.conversion {
        None => format!("{rate} Hz"),
        Some(RateConversion::BitPerfect) => format!("{rate} Hz (bit-perfect)"),
        Some(RateConversion::Resampled { from, .. }) => {
            format!("{rate} Hz (resampled from {from})")
        }
        Some(RateConversion::Unchecked) => format!("{rate} Hz (unchecked)"),
    }
}

#[cfg(test)]
mod tests {
    use super::{describe_stream, mute_line, OutputNameArg};
    use crate::test_support::run_arg;
    use mdma_client::{AudioOutputConfig, RateConversion};

    fn config(sample_rate: Option<u32>, conversion: Option<RateConversion>) -> AudioOutputConfig {
        AudioOutputConfig {
            device_name: Some("dac".to_string()),
            sample_rate,
            channels: None,
            conversion,
        }
    }

    #[test]
    fn mute_says_the_node_plays_on() {
        assert_eq!(mute_line(true), "Muted: the node plays on with no sound");
        assert_eq!(mute_line(false), "Unmuted");
    }

    #[test]
    fn no_stream_rate_says_there_is_no_output() {
        assert_eq!(describe_stream(&config(None, None)), "no output");
    }

    #[test]
    fn the_stream_rate_and_how_the_track_gets_there_are_shown() {
        let bit_perfect = config(Some(44_100), Some(RateConversion::BitPerfect));
        assert_eq!(describe_stream(&bit_perfect), "44100 Hz (bit-perfect)");
        let resampled = config(
            Some(48_000),
            Some(RateConversion::Resampled {
                from: 44_100,
                to: 48_000,
            }),
        );
        assert_eq!(
            describe_stream(&resampled),
            "48000 Hz (resampled from 44100)"
        );
        let unchecked = config(Some(44_100), Some(RateConversion::Unchecked));
        assert_eq!(describe_stream(&unchecked), "44100 Hz (unchecked)");
    }

    #[test]
    fn a_source_that_does_not_say_how_gives_just_the_rate() {
        assert_eq!(describe_stream(&config(Some(96_000), None)), "96000 Hz");
    }

    #[test]
    fn output_name_arg_parser_reads_a_positional() {
        assert_eq!(
            run_arg::<OutputNameArg>(&["alsa_output.usb"]),
            Ok(OutputNameArg("alsa_output.usb".to_string()))
        );
        assert!(run_arg::<OutputNameArg>(&[]).is_err());
    }
}
