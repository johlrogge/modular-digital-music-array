use capture_session::{repair_spool, Repair};
use clap::Parser;
use color_eyre::Result;
use std::path::PathBuf;

#[cfg(test)]
mod console_part;
mod notify;
mod service;
mod session;

use ::service::{ServiceConfig, ServiceSockets};
use notify::{Notifier, RECORDINGS_SOCKET};
use service::CaptureService;
use session::{Capture, Config};
use std::sync::Arc;
use std::time::Duration;

/// How often a session that ended by itself (disk full, device lost) is closed and announced.
const TIDY_PERIOD: Duration = Duration::from_secs(2);

#[derive(Parser, Debug)]
#[command(
    author,
    version,
    about = "MDMA Capture - records a live input as WAV parts (plugin)"
)]
struct Args {
    /// NNG IPC socket path
    #[arg(long, default_value = "ipc:///run/mdma/sources/capture.sock")]
    socket: String,

    /// Where sessions are recorded, one directory each (the package's INSTALL creates it)
    #[arg(long, default_value = "/music/capture")]
    spool: PathBuf,

    /// The recordings source, asked to adopt each session once it has ended (it also looks at
    /// the spool itself, so a session is taken in even when this is not heard)
    #[arg(long, default_value = RECORDINGS_SOCKET)]
    recordings_socket: String,
}

/// Repair what a run that died left in the spool, and say what was found.
fn repair_at_start(spool: &std::path::Path) {
    for (session, outcome) in repair_spool(spool) {
        match outcome {
            Ok(Repair::NothingToDo) => {}
            Ok(Repair::Repaired {
                parts,
                frames,
                stubs_removed,
                truncated_bytes,
            }) => tracing::warn!(
                %session, parts, frames, stubs_removed, truncated_bytes,
                "repaired a session that was cut off"
            ),
            Err(error) => tracing::error!(%session, %error, "cannot repair a session"),
        }
    }
}

fn main() -> Result<()> {
    color_eyre::install()?;

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "mdma_capture=info".into()),
        )
        .init();

    let args = Args::parse();
    tracing::info!(socket = %args.socket, spool = %args.spool.display(), "Starting MDMA Capture service");

    repair_at_start(&args.spool);

    let ServiceSockets { rep_socket, .. } = ::service::create_sockets(&ServiceConfig {
        socket_address: args.socket,
        event_address: None,
    })?;
    let mut config = Config::new(args.spool);
    // The adoption is asked for when a session ends, without waiting for the answer. A source
    // that cannot be dialled leaves the session to its own look at the spool.
    match Notifier::connect(&args.recordings_socket) {
        Ok(notifier) => {
            // Not waited for: the request runs on by itself.
            config.on_finished = Arc::new(move |ended| drop(notifier.adopt(ended.session.clone())))
        }
        Err(error) => tracing::warn!(
            %error, socket = %args.recordings_socket,
            "cannot reach the recordings source; sessions are adopted when it looks at the spool"
        ),
    }
    let capture = Arc::new(Capture::new(config));
    // A session the writer ends on its own is closed (and announced) here, with no client asking.
    let tidying = Arc::clone(&capture);
    std::thread::Builder::new()
        .name("capture-tidy".into())
        .spawn(move || loop {
            std::thread::sleep(TIDY_PERIOD);
            tidying.tidy();
        })?;
    let service = CaptureService::new(capture);

    loop {
        let request = match rep_socket.recv() {
            Ok(message) => message,
            Err(nng::Error::TimedOut) => continue,
            Err(e) => {
                // A socket that cannot receive will not recover: exit, so runit restarts the
                // service, instead of spinning here.
                return Err(color_eyre::eyre::eyre!("NNG recv error: {e}"));
            }
        };
        let reply = serde_json::to_vec(&service.answer(request.as_slice()))?;
        if let Err((_, e)) = rep_socket.send(nng::Message::from(&reply[..])) {
            tracing::error!(error = %e, "Failed to send reply");
        }
    }
}
