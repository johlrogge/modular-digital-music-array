//! The track bin (ADR-055): list, purge one, empty. A binned track is today's `Deleted`
//! fact; a purge writes the `Purged` tombstone FIRST, then deletes the track's stored file(s).
//! Every other fact stays, so plays, cues, grid and ItemId survive, and a Bandcamp sync still
//! knows the purchase.
//!
//! Locking: a purge (one or all) holds `retire_gate`, taken with `try_lock`. The gate is the
//! lock every retiring path (merge, dedup, duplicate ingest, identity backfill) already holds
//! across its check-then-write, and a restore takes it too, so a purge cannot interleave with
//! any of them and the bin answers `BinBusy` instead of waiting behind a long merge. Listing
//! takes no gate: it reads a snapshot (`playlists_lock` -> `tracks`).

use super::dedup::{is_archive_path, plain_dir_or_absent};
use super::*;
use library_ipc_protocol::BinTotals;
use std::sync::TryLockError;
use storage_primitives::ByteSize;

/// A file of a track's stored blob(s): its path, and the bytes it frees.
struct StoredFile {
    path: PathBuf,
    bytes: u64,
}

/// What one purge did.
struct Purged {
    totals: BinTotals,
    /// The tombstone was written now, or a file went: the track counts in an emptying.
    worked: bool,
}

impl LibraryService {
    /// The stored files of a track: the regular files (and links, which are only unlinked,
    /// never followed) in `blobs/xx/` whose name is the track's hash, whatever the extension.
    /// Both directories on the way must be plain directories or absent, so a symlink in
    /// their place can never steer a delete out of the store.
    fn stored_files(&self, blob: &Path) -> Result<Vec<StoredFile>, String> {
        let (Some(dir), Some(stem)) = (blob.parent(), blob.file_stem()) else {
            return Ok(Vec::new());
        };
        if !is_archive_path(blob) {
            return Err(format!("{} is not a path inside the store", blob.display()));
        }
        let dir = self.music_dir.join(dir);
        for checked in dir.ancestors().take(2) {
            plain_dir_or_absent(checked)?;
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("{}: {e}", dir.display())),
        };
        let mut files = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
            let path = entry.path();
            if path.file_stem() != Some(stem) {
                continue;
            }
            match path.symlink_metadata() {
                Ok(meta) if meta.is_file() => files.push(StoredFile {
                    bytes: meta.len(),
                    path,
                }),
                Ok(meta) if meta.is_symlink() => files.push(StoredFile { bytes: 0, path }),
                _ => {}
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(files)
    }

    /// The playlists' texts (not the bin's), read under `playlists_lock`.
    pub(super) fn playlist_texts(&self) -> Vec<String> {
        let _lock = self.playlists_lock.lock().unwrap();
        self.playlist_names()
            .iter()
            .filter_map(|name| std::fs::read_to_string(self.resolve_playlist_path(name)).ok())
            .collect()
    }

    /// `TrackBinList`: the binned tracks, newest first, with what a purge would free.
    pub(super) fn track_bin_list(&self) -> LibraryResponse {
        let texts = self.playlist_texts();
        let tracks = self.tracks.lock().unwrap();
        let rows = library_projection::binned_tracks(&tracks)
            .into_iter()
            .map(|track| {
                let bytes = self
                    .stored_files(&track.blob_path)
                    .map(|files| files.iter().map(|f| f.bytes).sum())
                    .unwrap_or(0);
                let refs = library_projection::playlist_refs(
                    &tracks,
                    texts.iter().map(String::as_str),
                    &track.content_hash,
                );
                library_projection::binned_row(track, bytes, refs)
            })
            .collect();
        LibraryResponse::BinnedTracks(rows)
    }

    /// The gate, or `BinBusy` when a merge, dedup, ingest or another purge holds it.
    pub(super) fn try_gate(&self) -> Result<RetireGuard<'_>, ProtocolError> {
        match self.retire_gate.try_lock() {
            Ok(gate) => Ok(gate),
            Err(TryLockError::Poisoned(poisoned)) => Ok(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => Err(ProtocolError::BinBusy),
        }
    }

    /// `TrackPurge`.
    pub(super) fn track_purge(&self, hash: &ContentHash) -> LibraryResponse {
        let gate = match self.try_gate() {
            Ok(gate) => gate,
            Err(e) => return LibraryResponse::Error(e),
        };
        match self.purge_locked(&gate, hash) {
            Ok(purged) => LibraryResponse::TrackPurged {
                totals: purged.totals,
            },
            Err(e) => LibraryResponse::Error(e),
        }
    }

    /// `TrackBinEmpty`: purge every binned track, and finish every half-done purge. It stops
    /// at the first failure, answering what was done so far; a repeat carries on.
    pub(super) fn track_bin_empty(&self) -> LibraryResponse {
        let hashes: Vec<ContentHash> = self
            .tracks
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.in_bin())
            .map(|t| t.content_hash.clone())
            .collect();
        let mut tracks = 0;
        let mut totals = BinTotals::none();
        for (i, hash) in hashes.into_iter().enumerate() {
            #[cfg(test)]
            if let Some(hook) = self.bin_empty_hook.lock().unwrap().as_ref() {
                hook(self, i);
            }
            // The gate is taken per track, so a merge or an ingest waits for one purge and not
            // for the whole bin. The first try is a `try_lock`: a bin that finds the library
            // busy says so at once. Once it has the gate it is part of the job, and the next
            // tracks wait for it (for at most one ingest or restore), so contention in the
            // middle never turns into a failure.
            let gate = if i == 0 {
                match self.try_gate() {
                    Ok(gate) => gate,
                    Err(e) => return LibraryResponse::Error(e),
                }
            } else {
                self.retire_gate
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
            };
            match self.purge_locked(&gate, &hash) {
                // restored (or purged by another job) since the list was read: not ours
                Err(ProtocolError::TrackNotBinned { .. } | ProtocolError::TrackNotFound { .. }) => {
                    continue
                }
                Ok(purged) => {
                    totals.add(purged.totals);
                    tracks += usize::from(purged.worked);
                }
                Err(ProtocolError::TrackPurgeFailed {
                    hash,
                    done,
                    message,
                }) => {
                    totals.add(done);
                    return LibraryResponse::Error(ProtocolError::TrackPurgeFailed {
                        hash,
                        done: totals,
                        message,
                    });
                }
                Err(e) => return LibraryResponse::Error(e),
            }
        }
        LibraryResponse::TrackBinEmptied { tracks, totals }
    }

    /// Finish the purges a crash cut short: every purged track whose files are still there.
    pub(super) fn finish_purges_at_start(&self) {
        let gate = self.retire_gate.lock().unwrap();
        let purged: Vec<ContentHash> = self
            .tracks
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.is_purged())
            .map(|t| t.content_hash.clone())
            .collect();
        for hash in purged {
            match self.purge_locked(&gate, &hash) {
                Ok(done) if done.worked => {
                    tracing::info!(hash = %hash.as_str(), "Finished a purge that was cut short");
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e, "Could not finish a purge at start"),
            }
        }
    }

    /// A file that is added again whose track was purged (ADR-055): the file is the audio
    /// again, so it is moved to the track's blob path and the track leaves the bin (the
    /// `Purged` and `Deleted` facts are retracted: the restore). Does nothing for a track that
    /// is not in the bin with its audio gone (purged, or its file missing), or when the file is
    /// not the track's own bytes (`hash`).
    ///
    /// The order keeps the user's file safe: the audio is copied next to its place, verified and
    /// renamed in; THEN the facts are retracted; the caller removes `file` only after an `Ok`.
    /// When the retract fails, the copy is removed again, so `file` stays the one source of truth.
    pub(super) fn restore_purged_with(
        &self,
        hash: &ContentHash,
        file: &Path,
    ) -> Result<(), String> {
        let _gate = self.retire_gate.lock().unwrap();
        let (blob, purged_at, deleted_at, missing) = {
            let tracks = self.tracks.lock().unwrap();
            let Some(track) = tracks
                .iter()
                .find(|t| t.content_hash == *hash && t.in_bin())
            else {
                return Ok(());
            };
            let missing = self
                .stored_files(&track.blob_path)
                .map(|files| files.is_empty())
                .unwrap_or(false);
            (
                track.blob_path.clone(),
                track.purged_at,
                track.deleted_at,
                missing,
            )
        };
        if purged_at.is_none() && !missing {
            return Ok(());
        }
        let created = self.put_blob_back(&blob, file, hash)?;
        let source = self.sources.user_default.clone();
        let mut facts = Vec::new();
        if let Some(timestamp) = purged_at {
            facts.push((MusicValue::Purged { timestamp }, source.clone()));
        }
        if let Some(timestamp) = deleted_at {
            facts.push((MusicValue::Deleted { timestamp }, source));
        }
        #[cfg(test)]
        let injected = self
            .restore_retract_fails
            .load(std::sync::atomic::Ordering::SeqCst);
        #[cfg(not(test))]
        let injected = false;
        let retracted = if injected {
            Err("injected failure".to_string())
        } else {
            self.retract_and_project(hash, &facts)
                .map(drop)
                .map_err(|e| e.to_string())
        };
        if let Err(message) = retracted {
            if let Some(dest) = created {
                let _ = std::fs::remove_file(dest);
            }
            return Err(format!("could not bring the track back: {message}"));
        }
        Ok(())
    }

    /// Put the audio `file` (whose hash is `hash`) at `blob` (relative to the store): copied to
    /// `<dest>.tmp` in the same folder, checked, and renamed in. A file already at `blob` is
    /// accepted only when it hashes to `hash`. The folders on the way must be plain directories
    /// or absent. Answers the path it created, `None` when a verified file was there already.
    fn put_blob_back(
        &self,
        blob: &Path,
        file: &Path,
        hash: &ContentHash,
    ) -> Result<Option<PathBuf>, String> {
        let Some(dir) = blob.parent() else {
            return Err("the track names no file".to_owned());
        };
        if !is_archive_path(blob) {
            return Err(format!("{} is not a path inside the store", blob.display()));
        }
        let dir = self.music_dir.join(dir);
        for checked in dir.ancestors().take(2) {
            plain_dir_or_absent(checked)?;
        }
        let dest = self.music_dir.join(blob);
        let same_bytes = |path: &Path| match crate::pipeline::compute_hash(path) {
            Ok(found) if found == *hash => Ok(()),
            Ok(_) => Err(format!("{} is not this track's audio", path.display())),
            Err(e) => Err(format!("{}: {e}", path.display())),
        };
        match dest.symlink_metadata() {
            Ok(meta) if meta.is_file() => {
                same_bytes(&dest)?;
                return Ok(None);
            }
            Ok(_) => return Err(format!("{} is not a plain file", dest.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", dest.display())),
        }
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let tmp = PathBuf::from(format!("{}.tmp", dest.display()));
        let _ = std::fs::remove_file(&tmp);
        let put = std::fs::copy(file, &tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))
            .and_then(|_| same_bytes(&tmp))
            .and_then(|()| {
                std::fs::rename(&tmp, &dest).map_err(|e| format!("{}: {e}", dest.display()))
            });
        if let Err(message) = put {
            let _ = std::fs::remove_file(&tmp);
            return Err(message);
        }
        Ok(Some(dest))
    }

    /// Purge one binned track: tombstone first, then the files. Idempotent: a track that is
    /// purged already (its files gone) answers zero totals.
    fn purge_locked(
        &self,
        _gate: &RetireGuard<'_>,
        hash: &ContentHash,
    ) -> Result<Purged, ProtocolError> {
        let full = self.resolve_hash(hash)?;
        let (binned, purged, blob) = {
            let tracks = self.tracks.lock().unwrap();
            let Some(track) = tracks.iter().find(|t| t.content_hash == full) else {
                return Err(ProtocolError::TrackNotFound {
                    hash: hash.as_str().to_owned(),
                });
            };
            (track.in_bin(), track.is_purged(), track.blob_path.clone())
        };
        if !binned {
            return Err(ProtocolError::TrackNotBinned {
                hash: full.as_str().to_owned(),
            });
        }
        if !purged {
            let fact = MusicValue::Purged {
                timestamp: chrono::Utc::now(),
            };
            let source = self.sources.user_default.clone();
            self.write_and_project(&full, &[(fact, source)])
                .map_err(acid_error)?;
        }
        let failed = |done: BinTotals, message: String| ProtocolError::TrackPurgeFailed {
            hash: full.as_str().to_owned(),
            done,
            message,
        };
        let files = self
            .stored_files(&blob)
            .map_err(|message| failed(BinTotals::none(), message))?;
        let mut totals = BinTotals::none();
        for file in files {
            match std::fs::remove_file(&file.path) {
                Ok(()) => {}
                // gone since the listing: another purge's work, nothing of ours to count
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    let message = format!("{}: {e}", file.path.display());
                    return Err(failed(totals, message));
                }
            }
            totals.freed = totals.freed.saturating_add(ByteSize::new(file.bytes));
            totals.deleted += 1;
        }
        Ok(Purged {
            totals,
            worked: !purged || totals.deleted > 0,
        })
    }
}
