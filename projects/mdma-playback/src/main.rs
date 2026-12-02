mod error;
mod playback_state;
mod server;
pub(crate) mod stream_client;

use acid_client::AcidClient;
use server::{Server, LIBRARY_REQUEST_TIMEOUT};
use service::{ServiceConfig, ServiceSockets};
use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use color_eyre::Result;
use library_ipc_client::LibraryClient;
use stream_client::StreamClient;
use tokio::runtime::Runtime;
use tracing::info;

#[derive(Parser, Debug)]
#[command(
    author,
    version,
    about = "MDMA Playback - Audio playback server with nng IPC"
)]
struct Args {
    /// nng IPC socket path
    #[arg(long, default_value = "ipc:///run/mdma/playback.sock")]
    socket: String,

    /// Path to queue persistence file
    #[arg(long, default_value = "/metadata/queue.json")]
    queue_file: PathBuf,

    /// Event publishing socket (Pub0) for real-time notifications
    #[arg(long, default_value = "ipc:///run/mdma/events.sock")]
    event_socket: String,

    /// ACID service socket address for writing play history facts
    #[arg(long, default_value = "ipc:///run/mdma/acid.sock")]
    acid_socket: String,

    /// Socket address of the mdma-audio source
    #[arg(long, default_value = "ipc:///run/mdma/streams/audio.sock")]
    audio_socket: String,

    /// Library service socket address, used only to migrate a persisted queue
    /// written with short hashes (ADR-026)
    #[arg(
        long,
        env = "MDMA_LIBRARY_SOCKET",
        default_value = "ipc:///run/mdma/library.sock"
    )]
    library_socket: String,
}

fn main() -> Result<()> {
    color_eyre::install()?;
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "mdma_playback=info".into()),
        )
        .init();

    let args = Args::parse();

    let runtime = Runtime::new()?;

    // The dial is in the background (like the acid and library ones): playback
    // starts whether or not the audio source is up. A request made while it is
    // down fails with an error naming the source, and is logged.
    let audio_client = StreamClient::connect(&args.audio_socket)?;
    let audio = Arc::new(tokio::sync::Mutex::new(audio_client));

    // Restore the queue before the command socket exists: a request that
    // arrived during the restore would be served after its client gave up. The
    // dial does not wait for the library; each request is bounded.
    let library =
        LibraryClient::connect_with_timeout(&args.library_socket, LIBRARY_REQUEST_TIMEOUT)?;
    // Blocking is fine: nothing else runs on the runtime yet.
    let restored = server::restore(&args.queue_file, &library);

    let ServiceSockets {
        rep_socket: socket,
        event_socket: event_pub_opt,
    } = service::create_sockets(&ServiceConfig {
        socket_address: args.socket.clone(),
        event_address: Some(args.event_socket.clone()),
    })?;
    info!("Listening on {}", args.socket);
    let event_pub = event_pub_opt.expect("event socket configured for mdma-playback");
    info!("Event publishing on {}", args.event_socket);

    let acid_client = Arc::new(AcidClient::connect(&args.acid_socket)?);
    let server = Server::new(
        audio,
        socket,
        args.queue_file,
        event_pub,
        acid_client,
        restored,
    );
    runtime.block_on(server.run())?;

    Ok(())
}
