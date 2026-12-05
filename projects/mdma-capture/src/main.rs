use capture_session::{repair_spool, Repair};
use clap::Parser;
use color_eyre::Result;
use std::path::PathBuf;

mod service;
mod session;

use ::service::{ServiceConfig, ServiceSockets};
use service::CaptureService;
use session::{Capture, Config};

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
    let service = CaptureService::new(Capture::new(Config::new(args.spool)));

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
