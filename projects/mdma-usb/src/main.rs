use clap::Parser;
use color_eyre::Result;

mod service;

use ::service::{ServiceConfig, ServiceSockets};

#[derive(Parser, Debug)]
#[command(
    author,
    version,
    about = "MDMA USB - USB sources and recordings (plugin)"
)]
struct Args {
    /// NNG IPC socket path
    #[arg(long, default_value = "ipc:///run/mdma/sources/usb.sock")]
    socket: String,
}

fn main() -> Result<()> {
    color_eyre::install()?;

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "mdma_usb=info".into()),
        )
        .init();

    let args = Args::parse();
    tracing::info!(socket = %args.socket, "Starting MDMA USB service");

    let ServiceSockets { rep_socket, .. } = ::service::create_sockets(&ServiceConfig {
        socket_address: args.socket,
        event_address: None,
    })?;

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
        let reply = serde_json::to_vec(&service::answer(request.as_slice()))?;
        if let Err((_, e)) = rep_socket.send(nng::Message::from(&reply[..])) {
            tracing::error!(error = %e, "Failed to send reply");
        }
    }
}
