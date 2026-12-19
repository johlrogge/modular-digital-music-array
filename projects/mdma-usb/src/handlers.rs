//! Who answers which recordings request (ADR-039 §8, §9, §11).
//!
//! One place holds the parts that answer `RecordingsRequest`s and routes each request to its
//! part, so the service holds one thing and a new request is routed here:
//! - a metadata edit is the writer's, and a bin or the restore of a binned recording the bin's,
//!   neither touching an import (they run while one does); the restore of a purged recording is
//!   an import job, the import supervisor's; a purge and an empty bin are the bin's too, under
//!   the job slot;
//! - the render requests are the render supervisor's;
//! - the adoption of a capture session is the adopt supervisor's (a job, like an import);
//! - everything else is about the import.

use crate::adopt::worker::AdoptSupervisor;
use crate::bin::{RecordingBin, RestoreOutcome};
use crate::hardware::Hardware;
use crate::import::worker::ImportSupervisor;
use crate::metadata::MetadataWriter;
use crate::render::worker::RenderSupervisor;
use recordings_protocol::{RecordingsRequest, RecordingsResponse};
use std::sync::Arc;

/// The parts that answer the recordings requests.
pub struct RecordingsHandlers<H> {
    pub metadata: MetadataWriter,
    pub bin: RecordingBin,
    pub renders: RenderSupervisor,
    pub imports: ImportSupervisor<H>,
    pub adopts: Arc<AdoptSupervisor>,
}

impl<H: Hardware + 'static> RecordingsHandlers<H> {
    /// The answer to a recordings request.
    pub fn handle(&self, request: RecordingsRequest) -> RecordingsResponse {
        match request {
            RecordingsRequest::SetMetadata { id, fields } => self.metadata.handle(id, &fields),
            RecordingsRequest::Bin { id } => self.bin.bin(id),
            RecordingsRequest::Restore { id } => self.restore(id),
            RecordingsRequest::Purge { id } => self.bin.purge(id),
            RecordingsRequest::EmptyBin => self.bin.empty(),
            RecordingsRequest::AdoptCapture { session } => self.adopts.handle(session),
            RecordingsRequest::ListPendingCaptures => self.adopts.handle_list(),
            request if request.is_render() => self.renders.handle(request),
            other => self.imports.handle(other),
        }
    }

    /// Carry out what a restore of `id` comes to.
    fn restore(&self, id: music_primitives::RecordingId) -> RecordingsResponse {
        match self.bin.restore(id) {
            RestoreOutcome::Answered(response) => *response,
            // The re-import from the card is an import job: it holds the job slot, is refused
            // while another job runs, and is followed through the import status.
            RestoreOutcome::FromCard {
                device,
                device_name,
            } => self.imports.restore(id, device, device_name),
        }
    }
}
