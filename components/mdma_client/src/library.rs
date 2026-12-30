//! Library backend abstraction — works in both gateway and direct mode.

use crate::error::map_gw_to_lib_error;
use crate::queue_resolve::{resolve_queue_replace, QueueReplaceResolution};
use library_ipc_client::{
    content_to_hashes, dotted_service_value, energy_sources, interpret_archive_emptied,
    interpret_archive_listing, interpret_cover_sweep, interpret_dedup_merged, interpret_dedup_scan,
    interpret_identity_backfill, interpret_identity_backfill_status,
    interpret_identity_prioritised, interpret_ingest_settings, interpret_known_files,
    interpret_playlist_entries, interpret_recording, interpret_recordings,
    interpret_tracks_resolved, resolve_full_hashes, ArchiveEmptyReport, ArchiveListing,
    BeatGridInfo, CanonicalHash, ClientError, ContentHash, CoverSweepReport, CueEdit, CueInfo,
    DedupApplyReport, DedupScanReport, EnergyLevel, FactSource, FactType, FileIdentity, FileMatch,
    GridStep, IdentityBackfillScope, IdentityBackfillStart, IdentityBackfillStatus,
    IdentityPriority, InboxPath, IngestAllItem, IngestResult, IngestSettings, IngestSource,
    LayerName, LibraryClient, LibraryRequest, LibraryResponse, Mark, MarkFilter, MarkWrite,
    MusicValue, OpaqueValue, OrphanInfo, PlaylistEntry, PlaylistName, ProtocolError, RecordingId,
    RecordingInfo, ResolveError, SectionEdit, Sections, ServiceFactList, ServiceKey, ServiceStatus,
    TrackInfo, TrackQuery, Unmark,
};
use playlist_import::PlaylistWriteOps;

/// Abstraction for library requests, works in both gateway and direct mode.
/// A clone shares the connection.
#[derive(Clone)]
pub enum LibraryBackend {
    Direct(LibraryClient),
    Gateway(gateway_client::GatewayClient),
}

impl LibraryBackend {
    /// Connect directly to the library IPC socket.
    pub fn connect_direct(socket: &str) -> Result<Self, ClientError> {
        let client = LibraryClient::connect(socket)?;
        Ok(LibraryBackend::Direct(client))
    }

    /// Connect to the library via gateway.
    pub fn connect_gateway(gateway: &str) -> Result<Self, ClientError> {
        let gw = gateway_client::GatewayClient::connect(gateway).map_err(map_gw_to_lib_error)?;
        Ok(LibraryBackend::Gateway(gw))
    }

    /// Connect using gateway if provided, otherwise direct.
    pub fn connect(gateway: Option<&str>, socket: &str) -> Result<Self, ClientError> {
        match gateway {
            Some(gw) => Self::connect_gateway(gw),
            None => Self::connect_direct(socket),
        }
    }

    /// Why a request on this connection found the node unreachable since this was
    /// last asked, if one did. The `Node` asks, and drops a connection that went dead.
    pub fn take_unreachable(&self) -> Option<String> {
        match self {
            LibraryBackend::Direct(c) => c.take_unreachable(),
            LibraryBackend::Gateway(gw) => gw.take_unreachable(),
        }
    }

    pub fn request(&self, req: &LibraryRequest) -> Result<LibraryResponse, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.request(req),
            LibraryBackend::Gateway(gw) => gw.library_request(req).map_err(map_gw_to_lib_error),
        }
    }

    pub fn ping(&self) -> Result<(), ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.ping(),
            LibraryBackend::Gateway(_) => interpret_ping(self.request(&LibraryRequest::Ping)?),
        }
    }

    pub fn status(&self) -> Result<ServiceStatus, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.status(),
            LibraryBackend::Gateway(_) => {
                interpret_status(self.request(&LibraryRequest::GetStatus)?)
            }
        }
    }

    pub fn list_tracks(&self, limit: Option<usize>) -> Result<Vec<TrackInfo>, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.list_tracks(limit),
            LibraryBackend::Gateway(_) => interpret_tracks(
                self.request(&LibraryRequest::ListTracks { limit })?,
                "ListTracks",
            ),
        }
    }

    pub fn get_track(&self, hash: &ContentHash) -> Result<TrackInfo, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.get_track(hash),
            LibraryBackend::Gateway(_) => {
                interpret_track(self.request(&LibraryRequest::GetTrack { hash: hash.clone() })?)
            }
        }
    }

    /// The canonical hash of each of `hashes`, which playback needs (ADR-026).
    /// See [`library_ipc_client::resolve_full_hashes`].
    pub fn resolve_for_playback(
        &self,
        hashes: &[ContentHash],
    ) -> Result<Vec<CanonicalHash>, ResolveError> {
        resolve_full_hashes(hashes, |hash| self.get_track(hash))
    }

    /// The canonical hash of each of `hashes`, for making them the whole `queue`
    /// (an edit or a replace): every hash is resolved against what `queue` already
    /// holds and against the library, and the two answers are combined (see
    /// [`combine`](crate::queue_resolve::combine)). So an entry whose track has left
    /// the library survives, a new entry must exist in the library, and a hash that
    /// names different tracks in the two is refused rather than silently taken from
    /// one. The library is asked
    /// in batches (`ResolveTracks`, one per `MAX_RESOLVE_TRACKS` hashes), never once
    /// per row; a node that predates the request fails the lot.
    pub fn resolve_for_queue_replace(
        &self,
        queue: &[ContentHash],
        hashes: &[ContentHash],
    ) -> Result<QueueReplaceResolution, ResolveError> {
        resolve_queue_replace(queue, hashes, |batch| {
            interpret_tracks_resolved(self.request(&LibraryRequest::ResolveTracks {
                hashes: batch.to_vec(),
            })?)
        })
    }

    pub fn get_facts(
        &self,
        hash: &ContentHash,
    ) -> Result<(ContentHash, Vec<(String, String)>), ClientError> {
        interpret_facts(self.request(&LibraryRequest::GetFacts {
            hash: hash.clone(),
            layer: LayerName::default(),
        })?)
    }

    /// The current service facts of `namespace` about `hash` in `layer`: the latest live
    /// value of each key. A node that predates the request refuses it (a protocol error),
    /// so a refusal is never read as "no facts".
    pub fn get_service_facts(
        &self,
        hash: &ContentHash,
        namespace: &str,
        layer: LayerName,
    ) -> Result<ServiceFactList, ClientError> {
        interpret_service_facts(self.request(&LibraryRequest::GetServiceFacts {
            hash: hash.clone(),
            namespace: namespace.to_owned(),
            layer,
        })?)
    }

    pub fn search(&self, query: &TrackQuery) -> Result<Vec<TrackInfo>, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.search(query),
            LibraryBackend::Gateway(_) => {
                interpret_search_results(self.request(&LibraryRequest::Search {
                    query: query.clone(),
                })?)
            }
        }
    }

    pub fn get_fact_values(&self, fact_type: &str) -> Result<Vec<String>, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.get_fact_values(fact_type),
            LibraryBackend::Gateway(_) => {
                interpret_fact_values(self.request(&LibraryRequest::GetFactValues {
                    fact_type: FactType::new(fact_type),
                })?)
            }
        }
    }

    pub fn inbox_queue(&self) -> Result<Vec<InboxPath>, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.inbox_queue(),
            LibraryBackend::Gateway(_) => {
                interpret_inbox_queue(self.request(&LibraryRequest::GetInboxQueue)?)
            }
        }
    }

    pub fn ingest_file(&self, path: &InboxPath) -> Result<IngestResult, ClientError> {
        self.ingest_file_with_source(path, None)
    }

    pub fn ingest_file_with_source(
        &self,
        path: &InboxPath,
        source: Option<IngestSource>,
    ) -> Result<IngestResult, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.ingest_file_with_source(path, source),
            LibraryBackend::Gateway(_) => {
                interpret_ingest_result(self.request(&LibraryRequest::IngestFile {
                    path: path.clone(),
                    source,
                    writer: None,
                    facts: Vec::new(),
                })?)
            }
        }
    }

    /// Ingest a file as `writer`, who also states its own provenance `facts` about it.
    pub fn ingest_file_as(
        &self,
        path: &InboxPath,
        writer: &FactSource,
        facts: Vec<MusicValue>,
    ) -> Result<IngestResult, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.ingest_file_as(path, writer, facts),
            LibraryBackend::Gateway(_) => {
                interpret_ingest_result(self.request(&LibraryRequest::IngestFile {
                    path: path.clone(),
                    source: None,
                    writer: Some(writer.clone()),
                    facts: facts.into_iter().map(Into::into).collect(),
                })?)
            }
        }
    }

    pub fn delete_inbox_file(&self, path: &InboxPath) -> Result<IngestResult, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.delete_inbox_file(path),
            LibraryBackend::Gateway(_) => interpret_ingest_result(
                self.request(&LibraryRequest::DeleteInboxFile { path: path.clone() })?,
            ),
        }
    }

    pub fn ingest_all(&self) -> Result<Vec<IngestAllItem>, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.ingest_all(),
            LibraryBackend::Gateway(_) => {
                interpret_ingest_all(self.request(&LibraryRequest::IngestAll)?)
            }
        }
    }

    // =========================================================================
    // Playlist Methods
    // =========================================================================

    pub fn playlist_list(&self) -> Result<Vec<PlaylistName>, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.playlist_list(),
            LibraryBackend::Gateway(_) => {
                interpret_playlist_names(self.request(&LibraryRequest::PlaylistList)?)
            }
        }
    }

    pub fn playlist_get(&self, name: &PlaylistName) -> Result<Vec<ContentHash>, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.playlist_get(name),
            LibraryBackend::Gateway(_) => interpret_playlist_content(
                self.request(&LibraryRequest::PlaylistGet { name: name.clone() })?,
            ),
        }
    }

    /// A playlist's entries resolved to full hashes, in file order.
    pub fn playlist_entries(&self, name: &PlaylistName) -> Result<Vec<PlaylistEntry>, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.playlist_entries(name),
            LibraryBackend::Gateway(_) => interpret_playlist_entries(
                self.request(&LibraryRequest::PlaylistEntries { name: name.clone() })?,
            ),
        }
    }

    /// Create a new playlist with pre-formatted content.
    ///
    /// `content` must be in the canonical `{12-hex short hash}  {Artist} - {Title}  [{duration}]`
    /// format produced by `track_formatter::format_playlist_content`.
    pub fn playlist_new(&self, name: &PlaylistName, content: String) -> Result<(), ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.playlist_new(name, content.clone()),
            LibraryBackend::Gateway(_) => {
                interpret_playlist_ok(self.request(&LibraryRequest::PlaylistNew {
                    name: name.clone(),
                    content,
                })?)
            }
        }
    }

    /// Append pre-formatted content lines to an existing playlist.
    ///
    /// `content` must be in the canonical `{12-hex short hash}  {Artist} - {Title}  [{duration}]`
    /// format produced by `track_formatter::format_playlist_content`.
    pub fn playlist_append(&self, name: &PlaylistName, content: String) -> Result<(), ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.playlist_append(name, content),
            LibraryBackend::Gateway(_) => {
                interpret_playlist_ok(self.request(&LibraryRequest::PlaylistAppend {
                    name: name.clone(),
                    content,
                })?)
            }
        }
    }

    /// Replace a playlist with pre-formatted content.
    ///
    /// `content` must be in the canonical `{12-hex short hash}  {Artist} - {Title}  [{duration}]`
    /// format produced by `track_formatter::format_playlist_content`.
    pub fn playlist_replace(
        &self,
        name: &PlaylistName,
        content: String,
    ) -> Result<(), ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.playlist_replace(name, content),
            LibraryBackend::Gateway(_) => {
                interpret_playlist_ok(self.request(&LibraryRequest::PlaylistReplace {
                    name: name.clone(),
                    content,
                })?)
            }
        }
    }

    /// Resolve a slice of content hashes to `TrackInfo` records and format them
    /// as canonical playlist content.
    ///
    /// Fails on the first hash that cannot be resolved, so a transient error
    /// never yields a partial playlist. Returns the formatted string ready to
    /// pass to `playlist_replace` or `playlist_append`.
    pub fn resolve_and_format_playlist(
        &self,
        hashes: &[ContentHash],
    ) -> Result<String, ClientError> {
        playlist_import::resolve_and_format_playlist(hashes, |h| self.get_track(h))
    }

    pub fn playlist_remove(&self, name: &PlaylistName) -> Result<(), ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.playlist_remove(name),
            LibraryBackend::Gateway(_) => interpret_playlist_ok(
                self.request(&LibraryRequest::PlaylistRemove { name: name.clone() })?,
            ),
        }
    }

    pub fn playlist_rename(
        &self,
        from: &PlaylistName,
        to: &PlaylistName,
    ) -> Result<(), ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.playlist_rename(from, to),
            LibraryBackend::Gateway(_) => {
                interpret_playlist_ok(self.request(&LibraryRequest::PlaylistRename {
                    from: from.clone(),
                    to: to.clone(),
                })?)
            }
        }
    }

    /// List every visible track that carries a live mark admitted by `filter`.
    pub fn list_marked(&self, filter: &MarkFilter) -> Result<Vec<TrackInfo>, ClientError> {
        interpret_tracks(
            self.request(&LibraryRequest::ListMarked {
                filter: filter.clone(),
            })?,
            "ListMarked",
        )
    }

    /// Apply `mark` to a track, unless the track already carries it live.
    pub fn write_mark(&self, hash: &ContentHash, mark: &Mark) -> Result<MarkWrite, ClientError> {
        interpret_mark_written(self.request(&LibraryRequest::WriteMark {
            hash: hash.clone(),
            mark: mark.clone(),
        })?)
    }

    /// Retract every live assertion of `mark` on a track.
    pub fn unmark(&self, hash: &ContentHash, mark: &Mark) -> Result<Unmark, ClientError> {
        interpret_track_unmarked(self.request(&LibraryRequest::UnmarkTrack {
            hash: hash.clone(),
            mark: mark.clone(),
        })?)
    }

    /// Set the track's grid as the user's, or revert it with `grid: None` (ADR-059 §5), if the
    /// grid shown now is the lattice `expect`. Answers the grid shown afterwards and who it is by;
    /// a stale `expect` is `ProtocolError::GridChanged`, a revert of a track with no grid
    /// `ProtocolError::NoGrid`.
    pub fn set_user_grid(
        &self,
        hash: &ContentHash,
        grid: Option<&BeatGridInfo>,
        expect: Option<&BeatGridInfo>,
    ) -> Result<UserGrid, ClientError> {
        interpret_user_grid_set(self.request(&LibraryRequest::SetUserGrid {
            hash: hash.clone(),
            grid: grid.copied(),
            expect: expect.copied(),
        })?)
    }

    /// Set a hot cue or a memory cue on the beat of the shown grid nearest `position_ms`, or
    /// delete the user's cues (the beat's, its memory cue, or a hot slot's wherever it is, by the
    /// delete's target; ADR-059 §3), if `seen` is the cues shown now. Answers like
    /// [`set_user_grid`](Self::set_user_grid); stale cues are `ProtocolError::CueChanged`, a
    /// delete naming none of the user's cues `ProtocolError::NoCueHere`, a track with no grid
    /// `ProtocolError::NoGrid`.
    pub fn edit_user_cue(
        &self,
        hash: &ContentHash,
        edit: CueEdit,
        position_ms: u32,
        seen: &[CueInfo],
    ) -> Result<UserGrid, ClientError> {
        interpret_user_grid_set(self.request(&LibraryRequest::EditUserCue {
            hash: hash.clone(),
            edit,
            position_ms,
            seen: seen.to_vec(),
        })?)
    }

    /// Undo or redo the user's last edit, grid or cue (ADR-059 §6), if the grid shown now is the
    /// lattice `expect` and the cues shown now are `seen`. The node reads the step from its own
    /// history; answers like [`set_user_grid`](Self::set_user_grid). A stale grid is
    /// `ProtocolError::GridChanged`, then stale cues `CueChanged`; at an end of the history the
    /// refusal is `ProtocolError::NothingToUndo` or `NothingToRedo`.
    pub fn step_user_grid(
        &self,
        hash: &ContentHash,
        step: GridStep,
        expect: Option<&BeatGridInfo>,
        seen: &[CueInfo],
        sections: Option<&Sections>,
    ) -> Result<UserGrid, ClientError> {
        interpret_user_grid_set(self.request(&LibraryRequest::StepUserGrid {
            hash: hash.clone(),
            step,
            expect: expect.copied(),
            seen: seen.to_vec(),
            sections: sections.cloned(),
        })?)
    }

    /// Edit the user's phrase sections (#305) at the cursor (`position_ms` in the edit): place a
    /// start of a kind on the cursor's bar (one there takes the kind), remove the start of the
    /// cursor's phrase, or move the next start after the cursor by bars. Written only if the grid
    /// shown now is the lattice `expect` and the sections shown now are `sections` (beats and
    /// kinds). Answers like [`set_user_grid`](Self::set_user_grid). Refused with
    /// `ProtocolError::NoGrid` on a track with no grid, `GridChanged` for a stale grid,
    /// `SectionsChanged` for stale sections, `NoPhrase` for a remove before the first start,
    /// `NoNextStart` for a move with no start after the cursor, `WouldCross` for one onto or past
    /// a neighbouring start or out of the track, `NoLength` for one on a track of unknown length.
    pub fn edit_sections(
        &self,
        hash: &ContentHash,
        edit: SectionEdit,
        expect: Option<&BeatGridInfo>,
        sections: Option<&Sections>,
    ) -> Result<UserGrid, ClientError> {
        interpret_user_grid_set(self.request(&LibraryRequest::EditSections {
            hash: hash.clone(),
            edit,
            expect: expect.copied(),
            sections: sections.cloned(),
        })?)
    }

    /// Make the cues that show the user's own (#250 C4), if `seen` is the cues shown now: they
    /// show as before, as the user's. Answers like [`set_user_grid`](Self::set_user_grid); stale
    /// cues are `ProtocolError::CueChanged`, a track with no grid `NoGrid`, one whose cues are
    /// all the user's already `NothingToAdopt`, cues not all rekordbox's `NotRekordbox`.
    pub fn adopt_cues(
        &self,
        hash: &ContentHash,
        seen: &[CueInfo],
    ) -> Result<UserGrid, ClientError> {
        interpret_user_grid_set(self.request(&LibraryRequest::AdoptCues {
            hash: hash.clone(),
            seen: seen.to_vec(),
        })?)
    }

    /// Go back to the imported cues (#250 C4), dropping the user's cue edits since the
    /// adoption, if `seen` is the cues shown now. Answers like
    /// [`set_user_grid`](Self::set_user_grid); stale cues are `ProtocolError::CueChanged`, a
    /// track whose cues were not adopted `NotAdopted`.
    pub fn revert_cues(
        &self,
        hash: &ContentHash,
        seen: &[CueInfo],
    ) -> Result<UserGrid, ClientError> {
        interpret_user_grid_set(self.request(&LibraryRequest::RevertCues {
            hash: hash.clone(),
            seen: seen.to_vec(),
        })?)
    }

    /// Write a single fact for a track under the writer's own `source` (the binary
    /// states it, with its own version; the user's is `user_fact_source`). Used for
    /// importing metadata from external sources.
    pub fn write_fact_as(
        &self,
        hash: &ContentHash,
        fact: MusicValue,
        source: &FactSource,
    ) -> Result<(), ClientError> {
        interpret_fact_written(self.request(&LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: fact.into(),
            source: Some(source.clone()),
            layer: LayerName::default(),
        })?)
    }

    /// Write a service fact (ADR-035, ADR-053) about a track: the dotted tag `key` with
    /// `value`, under the writer's own `source`. The owned log holds service kinds as dotted
    /// tags (`{"t":"rekordbox.composer","v":"..."}`); the library never reads them.
    pub fn write_service_fact_as(
        &self,
        hash: &ContentHash,
        key: &ServiceKey,
        value: OpaqueValue,
        source: &FactSource,
    ) -> Result<(), ClientError> {
        interpret_fact_written(self.request(&LibraryRequest::WriteFact {
            hash: hash.clone(),
            fact: dotted_service_value(key, value),
            source: Some(source.clone()),
            layer: LayerName::default(),
        })?)
    }

    /// Retract a single fact for a track under the writer's own `source`. Used for
    /// removing metadata. `false` when nothing matched, so nothing was retracted.
    pub fn retract_fact_as(
        &self,
        hash: &ContentHash,
        fact: MusicValue,
        source: &FactSource,
    ) -> Result<bool, ClientError> {
        interpret_fact_retracted(self.request(&LibraryRequest::RetractFact {
            hash: hash.clone(),
            fact: fact.into(),
            source: Some(source.clone()),
            layer: LayerName::default(),
        })?)
    }

    /// Retract every energy level of every source that writes energy
    /// ([`energy_sources`]), so that none an older write left behind shows again
    /// (ADR-034 §4). `false` when the track had none. `version` is the writer's.
    pub fn retract_energy(&self, hash: &ContentHash, version: &str) -> Result<bool, ClientError> {
        let mut retracted = false;
        for source in energy_sources(version) {
            for level in EnergyLevel::all() {
                retracted |= self.retract_fact_as(hash, MusicValue::Energy(level), &source)?;
            }
        }
        Ok(retracted)
    }

    // =========================================================================
    // Track lifecycle methods
    // =========================================================================

    /// Soft-delete a track. File/blob retained; recoverable via `track_restore`.
    pub fn track_delete(&self, hash: &ContentHash) -> Result<(), ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.track_delete(hash),
            LibraryBackend::Gateway(_) => interpret_track_deleted(
                self.request(&LibraryRequest::TrackDelete { hash: hash.clone() })?,
            ),
        }
    }

    /// Restore a soft-deleted track (retracts the Deleted fact).
    pub fn track_restore(&self, hash: &ContentHash) -> Result<(), ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.track_restore(hash),
            LibraryBackend::Gateway(_) => interpret_track_restored(
                self.request(&LibraryRequest::TrackRestore { hash: hash.clone() })?,
            ),
        }
    }

    /// Replace an old track with a new file. `new_file_path` must be on the device.
    pub fn track_replace(
        &self,
        old_hash: &ContentHash,
        new_file_path: &str,
    ) -> Result<(ContentHash, usize), ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.track_replace(old_hash, new_file_path),
            LibraryBackend::Gateway(_) => {
                interpret_track_replaced(self.request(&LibraryRequest::TrackReplace {
                    old_hash: old_hash.clone(),
                    new_file_path: new_file_path.to_string(),
                })?)
            }
        }
    }

    /// List hidden (deleted or superseded) tracks.
    pub fn track_orphans(&self) -> Result<Vec<OrphanInfo>, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.track_orphans(),
            LibraryBackend::Gateway(_) => {
                interpret_orphans_list(self.request(&LibraryRequest::TrackOrphans)?)
            }
        }
    }

    /// Find duplicate tracks; with `apply`, merge the automatic groups.
    pub fn dedup_scan(&self, apply: bool) -> Result<DedupScanReport, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.dedup_scan(apply),
            LibraryBackend::Gateway(_) => {
                interpret_dedup_scan(self.request(&LibraryRequest::DedupScan { apply })?)
            }
        }
    }

    /// What the library holds of each of `files` (1 to `MAX_KNOWN_FILES`), in order.
    pub fn known_files(&self, files: &[FileIdentity]) -> Result<Vec<FileMatch>, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.known_files(files),
            LibraryBackend::Gateway(_) => {
                interpret_known_files(self.request(&LibraryRequest::KnownFiles {
                    files: files.to_vec(),
                })?)
            }
        }
    }

    /// Merge `losers` into `winner` (a user-confirmed duplicate group).
    pub fn dedup_merge(
        &self,
        winner: &ContentHash,
        losers: &[ContentHash],
    ) -> Result<DedupApplyReport, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.dedup_merge(winner, losers),
            LibraryBackend::Gateway(_) => {
                interpret_dedup_merged(self.request(&LibraryRequest::DedupMerge {
                    winner: winner.clone(),
                    losers: losers.to_vec(),
                })?)
            }
        }
    }

    /// Every recording of the recordings layer, newest recorded first.
    pub fn list_recordings(&self) -> Result<Vec<RecordingInfo>, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.list_recordings(),
            LibraryBackend::Gateway(_) => {
                interpret_recordings(self.request(&LibraryRequest::ListRecordings)?)
            }
        }
    }

    /// The binned and purged recordings, which `list_recordings` hides.
    pub fn list_binned_recordings(&self) -> Result<Vec<RecordingInfo>, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.list_binned_recordings(),
            LibraryBackend::Gateway(_) => {
                interpret_recordings(self.request(&LibraryRequest::ListBinnedRecordings)?)
            }
        }
    }

    /// One recording, whatever its state, or `RecordingNotFound`.
    pub fn get_recording(&self, id: &RecordingId) -> Result<RecordingInfo, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.get_recording(id),
            LibraryBackend::Gateway(_) => {
                interpret_recording(self.request(&LibraryRequest::GetRecording { id: *id })?)
            }
        }
    }

    /// List the files that merges moved to the archive.
    pub fn archive_list(&self) -> Result<ArchiveListing, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.archive_list(),
            LibraryBackend::Gateway(_) => {
                interpret_archive_listing(self.request(&LibraryRequest::ArchiveList)?)
            }
        }
    }

    /// Permanently delete the archive's files archived at or before `up_to` (RFC 3339,
    /// as listed); `None` deletes everything.
    pub fn archive_empty(&self, up_to: Option<&str>) -> Result<ArchiveEmptyReport, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.archive_empty(up_to),
            LibraryBackend::Gateway(_) => {
                interpret_archive_emptied(self.request(&LibraryRequest::ArchiveEmpty {
                    up_to: up_to.map(str::to_owned),
                })?)
            }
        }
    }

    /// Find the covers nothing refers to; with `apply`, archive the ones past the grace
    /// period (ADR-042 §7).
    pub fn cover_sweep(&self, apply: bool) -> Result<CoverSweepReport, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.cover_sweep(apply),
            LibraryBackend::Gateway(_) => {
                interpret_cover_sweep(self.request(&LibraryRequest::CoverSweep { apply })?)
            }
        }
    }

    /// Start the identity-hash backfill (or learn that one is already running).
    pub fn identity_backfill(
        &self,
        scope: IdentityBackfillScope,
    ) -> Result<IdentityBackfillStart, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.identity_backfill(scope),
            LibraryBackend::Gateway(_) => {
                interpret_identity_backfill(self.request(&LibraryRequest::IdentityBackfill(scope))?)
            }
        }
    }

    /// Report progress of the identity-hash backfill.
    pub fn identity_backfill_status(&self) -> Result<IdentityBackfillStatus, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.identity_backfill_status(),
            LibraryBackend::Gateway(_) => interpret_identity_backfill_status(
                self.request(&LibraryRequest::GetIdentityBackfillStatus)?,
            ),
        }
    }

    /// Ask a running identity-hash backfill to stop; returns the current status.
    pub fn identity_backfill_cancel(&self) -> Result<IdentityBackfillStatus, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.identity_backfill_cancel(),
            LibraryBackend::Gateway(_) => interpret_identity_backfill_status(
                self.request(&LibraryRequest::CancelIdentityBackfill)?,
            ),
        }
    }

    /// The node's ingest settings (ADR-074).
    pub fn ingest_settings(&self) -> Result<IngestSettings, ClientError> {
        interpret_ingest_settings(self.request(&LibraryRequest::GetIngestSettings)?)
    }

    /// Keep `settings` as the node's ingest settings; answers what the node keeps now.
    pub fn set_ingest_settings(
        &self,
        settings: IngestSettings,
    ) -> Result<IngestSettings, ClientError> {
        interpret_ingest_settings(self.request(&LibraryRequest::SetIngestSettings { settings })?)
    }

    /// Have the node compute what one track still lacks now, ahead of any backfill.
    pub fn prioritise_identity(&self, hash: &ContentHash) -> Result<IdentityPriority, ClientError> {
        match self {
            LibraryBackend::Direct(c) => c.prioritise_identity(hash),
            LibraryBackend::Gateway(_) => interpret_identity_prioritised(
                self.request(&LibraryRequest::PrioritiseIdentity { hash: hash.clone() })?,
            ),
        }
    }
}

impl PlaylistWriteOps for LibraryBackend {
    fn resolve_and_format_playlist(&self, hashes: &[ContentHash]) -> Result<String, ClientError> {
        self.resolve_and_format_playlist(hashes)
    }

    fn playlist_new(&self, name: &PlaylistName, content: String) -> Result<(), ClientError> {
        self.playlist_new(name, content)
    }

    fn playlist_replace(&self, name: &PlaylistName, content: String) -> Result<(), ClientError> {
        self.playlist_replace(name, content)
    }
}

// =========================================================================
// Shared response interpreters (used by Gateway arm)
// =========================================================================

fn unexpected(operation: &str) -> ClientError {
    ClientError::Protocol(ProtocolError::Internal {
        message: format!("Unexpected response to {}", operation),
    })
}

fn interpret_ping(response: LibraryResponse) -> Result<(), ClientError> {
    match response {
        LibraryResponse::Pong => Ok(()),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("Ping")),
    }
}

fn interpret_status(response: LibraryResponse) -> Result<ServiceStatus, ClientError> {
    match response {
        LibraryResponse::Status(status) => Ok(status),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("GetStatus")),
    }
}

fn interpret_tracks(
    response: LibraryResponse,
    operation: &str,
) -> Result<Vec<TrackInfo>, ClientError> {
    match response {
        LibraryResponse::Tracks(tracks) => Ok(tracks),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected(operation)),
    }
}

fn interpret_track(response: LibraryResponse) -> Result<TrackInfo, ClientError> {
    match response {
        LibraryResponse::Track(track) => Ok(*track),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("GetTrack")),
    }
}

fn interpret_facts(
    response: LibraryResponse,
) -> Result<(ContentHash, Vec<(String, String)>), ClientError> {
    match response {
        LibraryResponse::Facts { hash, facts } => Ok((hash, facts)),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("GetFacts")),
    }
}

fn interpret_service_facts(response: LibraryResponse) -> Result<ServiceFactList, ClientError> {
    match response {
        LibraryResponse::ServiceFacts { facts, .. } => Ok(facts),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("GetServiceFacts")),
    }
}

fn interpret_search_results(response: LibraryResponse) -> Result<Vec<TrackInfo>, ClientError> {
    match response {
        LibraryResponse::SearchResults(tracks) => Ok(tracks),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("Search")),
    }
}

fn interpret_fact_values(response: LibraryResponse) -> Result<Vec<String>, ClientError> {
    match response {
        LibraryResponse::FactValues(values) => Ok(values),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("GetFactValues")),
    }
}

fn interpret_inbox_queue(response: LibraryResponse) -> Result<Vec<InboxPath>, ClientError> {
    match response {
        LibraryResponse::InboxQueue(paths) => Ok(paths),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("GetInboxQueue")),
    }
}

fn interpret_ingest_result(response: LibraryResponse) -> Result<IngestResult, ClientError> {
    match response {
        LibraryResponse::IngestResult(result) => Ok(result),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("IngestFile")),
    }
}

fn interpret_ingest_all(response: LibraryResponse) -> Result<Vec<IngestAllItem>, ClientError> {
    match response {
        LibraryResponse::IngestAllResult(results) => Ok(results),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("IngestAll")),
    }
}

fn interpret_playlist_names(response: LibraryResponse) -> Result<Vec<PlaylistName>, ClientError> {
    match response {
        LibraryResponse::PlaylistNames(names) => Ok(names),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("PlaylistList")),
    }
}

fn interpret_playlist_content(response: LibraryResponse) -> Result<Vec<ContentHash>, ClientError> {
    match response {
        LibraryResponse::PlaylistContent(content) => Ok(content_to_hashes(&content)),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("PlaylistGet")),
    }
}

fn interpret_playlist_ok(response: LibraryResponse) -> Result<(), ClientError> {
    match response {
        LibraryResponse::PlaylistContent(_) => Ok(()),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("PlaylistOperation")),
    }
}

fn interpret_mark_written(response: LibraryResponse) -> Result<MarkWrite, ClientError> {
    match response {
        LibraryResponse::MarkWritten(outcome) => Ok(outcome),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("WriteMark")),
    }
}

fn interpret_track_unmarked(response: LibraryResponse) -> Result<Unmark, ClientError> {
    match response {
        LibraryResponse::TrackUnmarked(outcome) => Ok(outcome),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("UnmarkTrack")),
    }
}

/// What a user edit leaves showing (the grid, who it is by, the cues as they show with it, whose
/// they are and the phrase starts; ADR-059 §3): the one `ShownNow`, as a refusal of a stale
/// write carries it too.
pub type UserGrid = library_ipc_client::ShownNow;

fn interpret_user_grid_set(response: LibraryResponse) -> Result<UserGrid, ClientError> {
    match response {
        LibraryResponse::UserGridSet {
            shown,
            by,
            cues,
            cue_owner,
            sections,
        } => Ok(UserGrid {
            shown,
            by,
            cues,
            cue_owner,
            sections,
        }),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("SetUserGrid")),
    }
}

fn interpret_fact_written(response: LibraryResponse) -> Result<(), ClientError> {
    match response {
        LibraryResponse::FactWritten => Ok(()),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("WriteFact")),
    }
}

/// `true` when the fact was retracted, `false` when it matched nothing.
fn interpret_fact_retracted(response: LibraryResponse) -> Result<bool, ClientError> {
    match response {
        LibraryResponse::FactRetracted => Ok(true),
        LibraryResponse::NothingToRetract => Ok(false),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("RetractFact")),
    }
}

fn interpret_track_deleted(response: LibraryResponse) -> Result<(), ClientError> {
    match response {
        LibraryResponse::TrackDeleted => Ok(()),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("TrackDelete")),
    }
}

fn interpret_track_restored(response: LibraryResponse) -> Result<(), ClientError> {
    match response {
        LibraryResponse::TrackRestored => Ok(()),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("TrackRestore")),
    }
}

fn interpret_track_replaced(
    response: LibraryResponse,
) -> Result<(ContentHash, usize), ClientError> {
    match response {
        LibraryResponse::TrackReplaced {
            new_hash,
            playlists_rewritten,
        } => Ok((new_hash, playlists_rewritten)),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("TrackReplace")),
    }
}

fn interpret_orphans_list(response: LibraryResponse) -> Result<Vec<OrphanInfo>, ClientError> {
    match response {
        LibraryResponse::OrphansList(items) => Ok(items),
        LibraryResponse::Error(e) => Err(ClientError::Protocol(e)),
        _ => Err(unexpected("TrackOrphans")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use library_ipc_client::CueOwner;

    #[test]
    fn content_to_hashes_parses_one_per_line() {
        let content = "sha256:aaa\nsha256:bbb\n";
        let result = content_to_hashes(content);
        assert_eq!(
            result,
            vec![
                ContentHash::new("sha256:aaa"),
                ContentHash::new("sha256:bbb")
            ]
        );
    }

    #[test]
    fn content_to_hashes_skips_empty_lines_and_comments() {
        let content = "sha256:aaa\n\n# comment\nsha256:bbb";
        let result = content_to_hashes(content);
        assert_eq!(
            result,
            vec![
                ContentHash::new("sha256:aaa"),
                ContentHash::new("sha256:bbb")
            ]
        );
    }

    #[test]
    fn content_to_hashes_takes_first_whitespace_token() {
        let content = "sha256:abc  Artist - Title  [3:45]";
        let result = content_to_hashes(content);
        assert_eq!(result, vec![ContentHash::new("sha256:abc")]);
    }

    #[test]
    fn interpret_tracks_names_the_operation_on_an_unexpected_response() {
        let err = interpret_tracks(LibraryResponse::BookmarkWritten, "ListMarked").unwrap_err();
        assert!(err.to_string().contains("ListMarked"), "{err}");
    }

    #[test]
    fn unexpected_error_contains_operation_name() {
        let err = unexpected("Ping");
        assert!(err.to_string().contains("Ping"));
    }

    #[test]
    fn interpret_ping_pong_ok() {
        assert!(interpret_ping(LibraryResponse::Pong).is_ok());
    }

    #[test]
    fn interpret_ping_unexpected_variant_is_err() {
        assert!(interpret_ping(LibraryResponse::Tracks(vec![])).is_err());
    }

    #[test]
    fn interpret_service_facts_gives_the_facts() {
        let key = library_ipc_client::ServiceKey::new("rekordbox.composer").unwrap();
        let value = library_ipc_client::OpaqueValue::new(serde_json::json!("B")).unwrap();
        let got = interpret_service_facts(LibraryResponse::ServiceFacts {
            hash: ContentHash::new("sha256:aa"),
            facts: vec![(key.clone(), value.clone())],
        })
        .unwrap();
        assert_eq!(got, vec![(key, value)]);
    }

    /// A node that predates the request refuses it as invalid: a protocol error, never
    /// read as "no facts".
    #[test]
    fn interpret_service_facts_of_an_old_node_is_its_refusal() {
        let refusal = LibraryResponse::Error(ProtocolError::InvalidRequest {
            message: "unknown variant `GetServiceFacts`".to_string(),
        });
        assert!(matches!(
            interpret_service_facts(refusal),
            Err(ClientError::Protocol(ProtocolError::InvalidRequest { .. }))
        ));
    }

    #[test]
    fn interpret_service_facts_unexpected_variant_names_the_operation() {
        let err = interpret_service_facts(LibraryResponse::Pong).unwrap_err();
        assert!(err.to_string().contains("GetServiceFacts"), "{err}");
    }

    #[test]
    fn interpret_mark_written_returns_the_outcome() {
        for outcome in [MarkWrite::Written, MarkWrite::AlreadyLive] {
            let got = interpret_mark_written(LibraryResponse::MarkWritten(outcome));
            assert_eq!(got.unwrap(), outcome);
        }
    }

    #[test]
    fn interpret_mark_written_error_propagates() {
        let err = LibraryResponse::Error(ProtocolError::Internal {
            message: "fail".to_string(),
        });
        assert!(matches!(
            interpret_mark_written(err),
            Err(ClientError::Protocol(_))
        ));
    }

    #[test]
    fn interpret_mark_written_names_the_operation_on_an_unexpected_response() {
        let err = interpret_mark_written(LibraryResponse::BookmarkWritten).unwrap_err();
        assert!(err.to_string().contains("WriteMark"), "{err}");
    }

    #[test]
    fn interpret_track_unmarked_returns_the_outcome() {
        let two = std::num::NonZeroUsize::new(2).unwrap();
        for outcome in [Unmark::Retracted { count: two }, Unmark::NotLive] {
            let got = interpret_track_unmarked(LibraryResponse::TrackUnmarked(outcome));
            assert_eq!(got.unwrap(), outcome);
        }
    }

    #[test]
    fn interpret_track_unmarked_error_propagates() {
        let err = LibraryResponse::Error(ProtocolError::Internal {
            message: "fail".to_string(),
        });
        assert!(matches!(
            interpret_track_unmarked(err),
            Err(ClientError::Protocol(_))
        ));
    }

    #[test]
    fn interpret_track_unmarked_names_the_operation_on_an_unexpected_response() {
        let err = interpret_track_unmarked(LibraryResponse::Pong).unwrap_err();
        assert!(err.to_string().contains("UnmarkTrack"), "{err}");
    }

    #[test]
    fn interpret_user_grid_set_returns_the_shown_grid_and_refusals_propagate() {
        let got = interpret_user_grid_set(LibraryResponse::UserGridSet {
            shown: None,
            by: None,
            cues: vec![],
            cue_owner: Some(CueOwner::Imported),
            sections: None,
        });
        assert_eq!(
            got.unwrap(),
            UserGrid {
                shown: None,
                by: None,
                cues: vec![],
                cue_owner: Some(CueOwner::Imported),
                sections: None,
            }
        );
        assert!(matches!(
            interpret_user_grid_set(LibraryResponse::Error(ProtocolError::GridChanged(
                Box::new(library_ipc_client::ShownNow {
                    shown: None,
                    by: None,
                    cues: vec![],
                    cue_owner: None,
                    sections: None,
                })
            ))),
            Err(ClientError::Protocol(ProtocolError::GridChanged(_)))
        ));
        let err = interpret_user_grid_set(LibraryResponse::Pong).unwrap_err();
        assert!(err.to_string().contains("SetUserGrid"), "{err}");
    }

    #[test]
    fn interpret_fact_written_ok() {
        assert!(interpret_fact_written(LibraryResponse::FactWritten).is_ok());
    }

    #[test]
    fn interpret_fact_written_error_propagates() {
        let err = LibraryResponse::Error(ProtocolError::Internal {
            message: "fail".to_string(),
        });
        assert!(interpret_fact_written(err).is_err());
    }

    #[test]
    fn interpret_fact_written_unexpected_variant_is_err() {
        assert!(interpret_fact_written(LibraryResponse::Pong).is_err());
    }

    #[test]
    fn interpret_fact_retracted_ok() {
        assert!(interpret_fact_retracted(LibraryResponse::FactRetracted).unwrap());
    }

    #[test]
    fn interpret_nothing_to_retract_is_false() {
        assert!(!interpret_fact_retracted(LibraryResponse::NothingToRetract).unwrap());
    }

    #[test]
    fn interpret_fact_retracted_error_propagates() {
        let err = LibraryResponse::Error(ProtocolError::Internal {
            message: "fail".to_string(),
        });
        assert!(interpret_fact_retracted(err).is_err());
    }

    #[test]
    fn interpret_fact_retracted_unexpected_variant_is_err() {
        assert!(interpret_fact_retracted(LibraryResponse::Pong).is_err());
    }
}
