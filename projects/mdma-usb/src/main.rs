use clap::Parser;
use color_eyre::Result;
use cover_store::CoverStore;
use std::sync::Arc;

mod adopt;
mod bin;
#[cfg(test)]
mod console_part;
mod drive_import;
mod exclusion;
mod handlers;
mod hardware;
mod identify;
mod import;
mod known;
mod metadata;
mod playback;
mod poller;
mod purge;
mod register;
mod render;
mod service;
mod table;
#[cfg(test)]
mod test_support;

use ::service::{ServiceConfig, ServiceSockets};
use adopt::worker::AdoptSupervisor;
use adopt::Adopter;
use bin::RecordingBin;
use device_registry::RegistryStore;
use drive_import::{rekordbox_library, DriveImporter, IpcImportLibrary};
use exclusion::JobSlot;
use handlers::RecordingsHandlers;
use hardware::{Mounts, RealHardware};
use import::control::ImportControl;
use import::library::{IpcLibrary, LIBRARY_SOCKET};
use import::worker::ImportSupervisor;
use import::Importer;
use lossless_encoder::Encoder;
use metadata::MetadataWriter;
use playback::{PlaybackProbe, RunBudget, PLAYBACK_SOCKET};
use poller::{Poller, SystemClock, POLL_INTERVAL};
use recordings_facts::TakeLayout;
use register::SystemMint;
use render::worker::RenderSupervisor;
use render::{Budget, BudgetFactory, RenderJob};
use service::UsbService;
use std::path::PathBuf;
use table::DeviceTable;
use take_store::TakeStore;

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

    /// The library, which holds the facts about takes and recordings
    #[arg(long, default_value = LIBRARY_SOCKET)]
    library_socket: String,

    /// The playback service, asked whether music plays: while it does, an import converts with one
    /// thread (ADR-039 §5.7)
    #[arg(long, default_value = PLAYBACK_SOCKET)]
    playback_socket: String,

    /// Where takes are kept: `takes/` and `staging/` are made under it (the package's INSTALL
    /// creates it). Outside `/music/blobs` and `/music/inbox`, so no library sweep sees it.
    #[arg(long, default_value = "/music/recordings")]
    recordings_root: PathBuf,

    /// The shared cover store (ADR-042), where covers are found by their hash. The library adopts
    /// the old `recordings/covers` into it at start; the package's INSTALL creates it.
    #[arg(long, default_value = "/music/covers")]
    covers_dir: PathBuf,

    /// The capture spool (ADR-044): finished sessions of mdma-capture are adopted from here, and
    /// a session that records counts as playing for the encoder's budget
    #[arg(long, default_value = playback_probe::DEFAULT_CAPTURE_SPOOL)]
    capture_spool: PathBuf,

    /// Which recording device each capture input is (settings, ADR-044 §3; the package's INSTALL
    /// creates its directory)
    #[arg(long, default_value = "/metadata/capture/inputs.json")]
    capture_inputs: PathBuf,

    /// The library's inbox: the music of an imported drive is copied to `usb/<label>/` in it,
    /// where the library ingests it
    #[arg(long, default_value = "/music/inbox")]
    inbox: PathBuf,

    /// The hashes of the files of drives read before (keyed by the drive's file system id), so a
    /// drive imported again is not read in full for its plan (ADR-048 §8)
    #[arg(long, default_value = "/metadata/usb/hash-cache.json")]
    hash_cache: PathBuf,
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

    // The take store is opened by each import (an idempotent making of its directories, and a
    // sweep of what an import that died left in `staging/`), so a store that cannot be opened
    // fails that import and not this service, which still lists and registers media.
    let layout = TakeLayout::new(args.recordings_root);
    let covers = CoverStore::new(args.covers_dir);
    let render_layout = layout.clone();
    let bin_layout = layout.clone();
    // The encoder asks playback, per take, how much of the machine it may use. A capture that
    // records counts as playing.
    let playback = Arc::new(PlaybackProbe::connect(&args.playback_socket)?);
    let render_playback = Arc::clone(&playback);
    let render_spool = args.capture_spool.clone();
    let store_factory = |layout: TakeLayout| -> import::StoreFactory {
        let (playback, spool) = (Arc::clone(&playback), args.capture_spool.clone());
        Box::new(move || {
            // Called once per run: a fresh budget, so each run's first decision is logged.
            let run = RunBudget::over(Arc::clone(&playback)).watching_capture(spool.clone());
            let encoder = Encoder::new().with_budget(move || run.budget());
            TakeStore::open(layout.clone(), encoder)
        })
    };
    let open_store = store_factory(layout.clone());
    let adopt_store = store_factory(layout);
    // The render job asks playback the same, once per run: its flac and ffmpeg take one core
    // while music plays.
    let render_budget: BudgetFactory = Box::new(move || {
        let run =
            RunBudget::over(Arc::clone(&render_playback)).watching_capture(render_spool.clone());
        let budget: Budget = Arc::new(move || run.budget());
        budget
    });
    let library: Arc<dyn import::library::RecordingsLibrary> =
        Arc::new(IpcLibrary::connect(&args.library_socket)?);
    let control = Arc::new(ImportControl::default());
    // One mint, for registrations and for the recordings an import makes.
    let mint: Arc<dyn register::Mint> = Arc::new(SystemMint);
    let importer = Arc::new(Importer::new(
        Arc::clone(&mounts),
        table.clone(),
        open_store,
        Arc::clone(&library),
        Arc::clone(&mint),
    ));
    // An import and a render never run together: they share the node's one slot for a job.
    let slot = Arc::new(JobSlot::default());
    let imports = ImportSupervisor::new(
        importer,
        table.clone(),
        Arc::clone(&control),
        Arc::clone(&slot),
    );

    // The import of a drive's music: its own connection to the library (known files, ingest), and
    // the same job slot as every other job. The poll thread tells it when its drive goes.
    let drive_imports = DriveImporter::new(
        Arc::clone(&mounts),
        table.clone(),
        Arc::new(IpcImportLibrary::connect(&args.library_socket)?),
        Arc::clone(&slot),
        args.inbox,
        Some(args.hash_cache),
    )
    // a rekordbox stick (ADR-057): its own connection to the library per job, local IPC
    .with_rekordbox(rekordbox_library(args.library_socket.clone()));
    let poller = Poller::new(Arc::clone(&mounts), table.clone(), POLL_INTERVAL)
        .with_control(Arc::clone(&control))
        .with_drive_import(drive_imports.clone());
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
    let renders = RenderSupervisor::new(
        Arc::new(RenderJob::new(
            Arc::clone(&library),
            render_layout,
            covers.clone(),
            render_budget,
        )),
        Arc::clone(&slot),
    );
    // Finished capture sessions are taken in: on request (mdma-capture asks when a session
    // ends), and by looking at the spool now and then, which catches what a request missed.
    let adopts = Arc::new(AdoptSupervisor::new(
        Arc::new(Adopter::new(
            args.capture_spool,
            args.capture_inputs,
            adopt_store,
            Arc::clone(&library),
            Arc::clone(&mint),
        )),
        Arc::clone(&slot),
    ));
    Arc::clone(&adopts).spawn_sweep()?;
    let bin = RecordingBin::new(Arc::clone(&library), bin_layout, Arc::clone(&slot));
    // A purge that a crash cut short is finished now, on a thread of its own: it waits for the
    // library if that is not up yet, and holds the job slot and the bin lock only while it works.
    bin.start_sweep();
    let recordings = RecordingsHandlers {
        bin,
        metadata: MetadataWriter::new(library, covers),
        renders,
        imports,
        adopts,
    };
    let service = UsbService::new(
        mounts,
        table,
        store,
        mint,
        recordings,
        drive_imports,
        control,
    );

    // This loop answers one request at a time, but nothing relies on that: what must not overlap
    // (a purge, the sweep and the restore of a binned recording) is kept apart by the job slot
    // and the bin lock (`purge.rs`), so answering requests on several threads would stay correct.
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
