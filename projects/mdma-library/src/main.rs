use clap::Parser;
use color_eyre::Result;

use library_service::service::{
    run_ipc_server, spawn_fact_subscriber, ConversionConfig, DutyFactor, IdentityLaneConfig,
    IdentityPacing, DEFAULT_CAPTURE_SPOOL, DEFAULT_PLAYBACK_SOCKET,
};
use library_service::{LibraryService, ReleaseVersion};
use service::ensure_ipc_dir;

#[derive(Parser, Debug)]
#[command(
    author,
    version,
    about = "MDMA Library - Music library service with nng IPC"
)]
struct Args {
    /// Path to music directory
    #[arg(long, default_value = "/music")]
    music_dir: std::path::PathBuf,

    /// Path to metadata directory
    #[arg(long, default_value = "/metadata")]
    metadata_dir: std::path::PathBuf,

    /// nng IPC socket path
    #[arg(long, default_value = "ipc:///run/mdma/library.sock")]
    socket: String,

    /// ACID service socket address
    #[arg(long, default_value = "ipc:///run/mdma/acid.sock")]
    acid_socket: String,

    /// ACID events pub/sub socket address (Sub0)
    #[arg(long, default_value = "ipc:///run/mdma/acid-events.sock")]
    acid_events_socket: String,

    /// Identity lane: times the work time it sleeps after an item while a deck plays or
    /// playback does not answer (finite, 0 or more)
    #[arg(
        long,
        env = "MDMA_IDENTITY_PLAYING_FACTOR",
        default_value_t = IdentityPacing::default().playing,
    )]
    identity_playing_factor: DutyFactor,

    /// Identity lane: times the work time it sleeps after an item while playback is idle
    /// (finite, 0 or more)
    #[arg(
        long,
        env = "MDMA_IDENTITY_IDLE_FACTOR",
        default_value_t = IdentityPacing::default().idle,
    )]
    identity_idle_factor: DutyFactor,

    /// The playback service's socket: the identity lane asks it whether a deck plays
    #[arg(long, default_value = DEFAULT_PLAYBACK_SOCKET)]
    playback_socket: String,

    /// The capture spool (ADR-044): a session that records counts as playing for the
    /// identity lane
    #[arg(long, default_value = DEFAULT_CAPTURE_SPOOL)]
    capture_spool: std::path::PathBuf,
}

impl Args {
    /// The identity lane as the flags configure it.
    fn identity_lane(&self) -> IdentityLaneConfig {
        IdentityLaneConfig::new(
            IdentityPacing {
                idle: self.identity_idle_factor,
                playing: self.identity_playing_factor,
            },
            &self.playback_socket,
            &self.capture_spool,
        )
    }
}

/// On SIGTERM or SIGINT (the IPC loop never returns on its own): stop the AIFF
/// conversion worker after the job in hand, then exit. An encode longer than the
/// supervisor's grace period is killed with the process; the startup sweep
/// removes what it left in staging (ADR-037).
///
/// This task needs the multi-threaded runtime (the `#[tokio::main]` default):
/// `run_ipc_server` blocks the thread `main` runs on, so the task must run on a
/// worker thread.
fn stop_on_signal(library: std::sync::Arc<LibraryService>) {
    tokio::spawn(async move {
        use tokio::signal::unix::{signal, SignalKind};
        let (Ok(mut term), Ok(mut int)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
        ) else {
            tracing::warn!(
                "Could not listen for SIGTERM; the conversion worker is not stopped on exit"
            );
            return;
        };
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
        tracing::info!("Stopping");
        // Wait briefly for the job in hand, then exit anyway: the crash order makes an
        // interrupted conversion safe, and the flac child dies with us.
        let ended = tokio::task::spawn_blocking(move || {
            library.shutdown_conversions_timeout(std::time::Duration::from_secs(3))
        })
        .await
        .unwrap_or(false);
        if !ended {
            tracing::warn!("A conversion was still running; exiting without it");
        }
        std::process::exit(0);
    });
}

#[tokio::main]
async fn main() -> Result<()> {
    color_eyre::install()?;

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "mdma_library=info".into()),
        )
        .init();

    let args = Args::parse();

    tracing::info!(
        music_dir = %args.music_dir.display(),
        metadata_dir = %args.metadata_dir.display(),
        socket = %args.socket,
        "Starting MDMA Library service"
    );

    // Create directories if they don't exist
    std::fs::create_dir_all(args.music_dir.join("inbox"))?;
    std::fs::create_dir_all(args.music_dir.join("blobs"))?;
    std::fs::create_dir_all(args.music_dir.join("by-artist"))?;
    std::fs::create_dir_all(&args.metadata_dir)?;
    std::fs::create_dir_all(args.metadata_dir.join("playlists"))?;

    // Create socket directory if needed
    ensure_ipc_dir(&args.socket)?;

    // Initialize service
    let identity_lane = args.identity_lane();
    let library = LibraryService::new_with_conversion(
        args.music_dir,
        args.metadata_dir,
        &args.acid_socket,
        &args.acid_events_socket,
        ReleaseVersion::new(env!("CARGO_PKG_VERSION"))?,
        ConversionConfig::default(),
        identity_lane,
    )?;

    tracing::info!(
        tracks = library.tracks_count(),
        facts = library.facts_count(),
        "Loaded library from facts"
    );

    // Spawn background ACID fact subscriber for incremental index updates
    spawn_fact_subscriber(std::sync::Arc::clone(&library));

    // Run IPC server (blocking)
    stop_on_signal(std::sync::Arc::clone(&library));

    let served = run_ipc_server(std::sync::Arc::clone(&library), &args.socket);

    // Stop the AIFF conversion worker after the job in hand, whatever ended the server.
    library.shutdown_conversions();
    served?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_identity_factors_default_to_one_idle_and_three_playing() {
        let args = Args::try_parse_from(["mdma-library"]).unwrap();
        assert_eq!(args.identity_idle_factor.get(), 1.0);
        assert_eq!(args.identity_playing_factor.get(), 3.0);
    }

    #[test]
    fn the_identity_factors_can_be_set() {
        let args = Args::try_parse_from([
            "mdma-library",
            "--identity-idle-factor",
            "0.5",
            "--identity-playing-factor",
            "6",
        ])
        .unwrap();
        assert_eq!(args.identity_idle_factor.get(), 0.5);
        assert_eq!(args.identity_playing_factor.get(), 6.0);
    }

    #[test]
    fn an_invalid_identity_factor_is_refused_with_a_clear_error() {
        for bad in ["-1", "NaN", "inf", "fast"] {
            let flag = format!("--identity-idle-factor={bad}");
            let error = Args::try_parse_from(["mdma-library", flag.as_str()])
                .unwrap_err()
                .to_string();
            assert!(error.contains("finite number, 0 or more"), "{bad}: {error}");
        }
    }
}
