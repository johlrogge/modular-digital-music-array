use clap::Parser;
use color_eyre::Result;
use std::sync::Arc;

mod hardware;
mod identify;
mod known;
mod poller;
mod register;
mod service;
mod table;

use ::service::{ServiceConfig, ServiceSockets};
use device_registry::RegistryStore;
use hardware::{Mounts, RealHardware};
use poller::{Poller, SystemClock, POLL_INTERVAL};
use register::SystemMint;
use service::UsbService;
use std::path::PathBuf;
use table::DeviceTable;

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

    /// The admin service, which lists, mounts and unmounts removable media
    #[arg(long, default_value = "ipc:///run/mdma/admin.sock")]
    admin_socket: String,

    /// The registry of registered media (created by the package's INSTALL: `/metadata/usb`)
    #[arg(long, default_value = "/metadata/usb/registry.json")]
    registry: PathBuf,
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
    tracing::info!(socket = %args.socket, admin = %args.admin_socket, "Starting MDMA USB service");

    let ServiceSockets { rep_socket, .. } = ::service::create_sockets(&ServiceConfig {
        socket_address: args.socket,
        event_address: None,
    })?;

    let mounts = Arc::new(Mounts::new(RealHardware::connect(&args.admin_socket)?));
    let table = DeviceTable::default();
    // A registry that cannot be read stops the service: starting from an empty one would let the
    // next registration overwrite what could not be read.
    let store = RegistryStore::new(args.registry);
    let registry = store.load()?;
    tracing::info!(registered = registry.len(), path = %store.path().display(), "registry loaded");
    table.set_registry(registry);
    // What a run that died between a mount and its unmount left behind.
    poller::unmount_leftovers(&mounts);
    let poller = Poller::new(Arc::clone(&mounts), table.clone(), POLL_INTERVAL);
    let polling = std::thread::Builder::new()
        .name("usb-poll".into())
        .spawn(move || poller::run(poller, &SystemClock::new()))?;
    // Without its poll thread the service would answer from a table that never changes: if the
    // thread ends (it panicked), exit, and runit starts the service again.
    std::thread::Builder::new()
        .name("usb-poll-watch".into())
        .spawn(move || {
            let _ = polling.join();
            tracing::error!("the poll thread ended; exiting so that the service is restarted");
            std::process::exit(1);
        })?;
    let service = UsbService::new(mounts, table, store, Box::new(SystemMint));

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
