//! The cover store's sweep (ADR-042 §7): the covers nothing refers to are moved to the
//! archive, never deleted.
//!
//! What refers to a cover is decided once, in `library_projection`: the covers every live
//! track shows (`referenced_covers`) and the latest cover of every recording in any state
//! (`RecordingsProjection::referenced_covers`). This module only walks the store and moves
//! files; it counts nothing itself.
//!
//! The sweep fails closed. If the references cannot be computed in full (the index could not
//! be brought up to date, the lineage was not read to the end, the recordings layer cannot be
//! read, a recording's cover could not be decoded) nothing is moved, nothing is counted and
//! the report says why. A recordings layer that does not exist is not a failure: nothing
//! refers to a cover from it. A file is moved only when it is a regular file of a store name,
//! nothing refers to it, and it has not been touched for the grace period: a `put` touches a
//! file it already holds, so an upload that no fact names yet is young. After a move the
//! file is looked at again, and one touched meanwhile goes back.
//!
//! The retire gate is held for the whole sweep, from the catch-up to the last move. A merge
//! holds it from its checks until the loser is retired, so no merge can retire a loser
//! between the moment the lineage was read and the moment the tracks were: the cover an heir
//! inherits is never missing from the references.
//!
//! Only this library removes anything from the store (the console and mdma-usb only `put`).

use super::*;
use crate::ipc::{CoverSweepCounts, CoverSweepOutcome, CoverSweepReport, RecordingId};
use cover_store::{CoverHash, CoverKind};
use std::collections::BTreeSet;
use std::time::{Duration, SystemTime};

/// How long a cover must be untouched before an unreferenced one may be archived.
pub(super) const COVER_GRACE: Duration = Duration::from_secs(24 * 60 * 60);

/// Where the swept covers go, below `archive/`.
const COVERS_ARCHIVE_DIR: &str = "covers";

/// What refers to the covers of the store.
pub(super) struct CoverReferences {
    /// The covers the library's tracks show, with the albums'.
    pub(super) tracks: BTreeSet<CoverHash>,
    /// The latest cover of every recording, in any state.
    pub(super) recordings: BTreeSet<CoverHash>,
    /// The recordings layer does not exist, so nothing in it refers to a cover.
    pub(super) recordings_layer_absent: bool,
}

impl CoverReferences {
    fn contains(&self, hash: &CoverHash) -> bool {
        self.tracks.contains(hash) || self.recordings.contains(hash)
    }
}

/// What the recordings layer says about covers.
pub(super) struct RecordingCovers {
    /// The latest cover of every recording, in any state.
    pub(super) covers: Vec<CoverHash>,
    /// The recordings with a cover fact that could not be read.
    pub(super) unreadable: Vec<RecordingId>,
}

/// Put together what refers to the covers from what was gathered, or say why that is not
/// known. The one place the sweep fails closed, over plain values:
/// - `caught_up`: the index was brought up to date (the cause if it was not);
/// - `lineage_current`: the lineage was read to the end, so an heir's inherited cover is in
///   `tracks`;
/// - `recordings`: the layer's covers. An absent layer has no covers; any other failure, or a
///   cover fact that could not be read (it may name an image in use), refuses.
pub(super) fn assemble_references(
    caught_up: Result<(), String>,
    lineage_current: bool,
    tracks: &[IndexedTrackInfo],
    albums: &AlbumCovers,
    recordings: Result<RecordingCovers, ProtocolError>,
) -> Result<CoverReferences, String> {
    caught_up
        .map_err(|cause| format!("the track index could not be brought up to date: {cause}"))?;
    if !lineage_current {
        return Err("the lineage of replaced tracks was not read to the end".to_owned());
    }
    let (recordings, recordings_layer_absent) = match recordings {
        Ok(read) if read.unreadable.is_empty() => (read.covers, false),
        Ok(read) => {
            let ids: Vec<String> = read.unreadable.iter().map(ToString::to_string).collect();
            return Err(format!(
                "{} recording cover fact(s) could not be read (recordings {}), so what they name may be in use",
                ids.len(),
                ids.join(", ")
            ));
        }
        Err(ProtocolError::LayerAbsent {
            layer: LayerName::Recordings,
        }) => (Vec::new(), true),
        Err(e) => return Err(format!("the recordings layer could not be read: {e}")),
    };
    Ok(CoverReferences {
        tracks: library_projection::referenced_covers(tracks, albums),
        recordings: recordings.into_iter().collect(),
        recordings_layer_absent,
    })
}

/// A regular file of the store with a store name (`<64 hex digits>.<ext>`).
struct StoreFile {
    name: String,
    hash: CoverHash,
    len: u64,
    /// `None` when the file system does not say: the file is then treated as young.
    modified: Option<SystemTime>,
}

/// Whether a file last modified at `modified` is inside the `grace` period at `now`. A time
/// that is unknown or in the future is inside it. The one rule of every store sweep.
pub(super) fn in_grace(modified: Option<SystemTime>, now: SystemTime, grace: Duration) -> bool {
    match modified.map(|at| now.duration_since(at)) {
        Some(Ok(age)) => age < grace,
        Some(Err(_)) | None => true,
    }
}

/// The store's files: regular files named like a store file. Dotfiles (a write's temporary
/// file), symlinks, directories and anything else are not the store's and are left alone.
/// A store that was never made holds nothing.
fn store_files(dir: &Path) -> std::io::Result<Vec<StoreFile>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some((stem, ext)) = name.split_once('.') else {
            continue;
        };
        if stem.is_empty() || !CoverKind::ALL.iter().any(|k| k.extension() == ext) {
            continue;
        }
        let Ok(hash) = format!("sha256:{stem}").parse::<CoverHash>() else {
            continue;
        };
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        files.push(StoreFile {
            name,
            hash,
            len: meta.len(),
            modified: meta.modified().ok(),
        });
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(files)
}

fn refused(applied: bool, reason: String) -> CoverSweepReport {
    tracing::warn!(%reason, "The cover sweep is refused");
    CoverSweepReport {
        applied,
        outcome: CoverSweepOutcome::Refused { reason },
    }
}

impl LibraryService {
    /// Gather what refers to the covers and assemble it. The gate proves the caller holds the
    /// retire gate across this and the sweep that uses the answer.
    fn cover_references(&self, _gate: &RetireGuard<'_>) -> Result<CoverReferences, String> {
        let caught_up = self.refresh_lineage().map_err(|e| e.to_string());
        #[cfg(test)]
        if let Some(hook) = self.cover_sweep_refreshed_hook.lock().unwrap().as_ref() {
            hook(self);
        }
        // The recordings fold takes no other lock, and is read before `tracks` is held.
        let recordings = self.read_recordings(|p| {
            Ok(RecordingCovers {
                covers: p.referenced_covers(),
                unreadable: p.unreadable_covers(),
            })
        });
        let tracks = self.tracks.lock().unwrap();
        let albums = self.album_cover_cache.lock().unwrap();
        // Loaded with `tracks` held, so it is the lineage these tracks were given.
        let current = self.lineage_current.load(Ordering::Relaxed);
        assemble_references(caught_up, current, &tracks, &albums, recordings)
    }

    /// Handle `CoverSweep`.
    pub(super) fn cover_sweep(&self, apply: bool) -> CoverSweepReport {
        self.cover_sweep_at(apply, SystemTime::now())
    }

    /// [`cover_sweep`](Self::cover_sweep) as of `now`. The retire gate is held from before the
    /// catch-up to after the last move.
    pub(super) fn cover_sweep_at(&self, apply: bool, now: SystemTime) -> CoverSweepReport {
        let gate = self.retire_gate.lock().unwrap();
        let references = self.cover_references(&gate);
        self.sweep_store(&gate, references, apply, now)
    }

    /// Sweep the store given what refers to it (or why that is not known).
    pub(super) fn sweep_store(
        &self,
        gate: &RetireGuard<'_>,
        references: Result<CoverReferences, String>,
        apply: bool,
        now: SystemTime,
    ) -> CoverSweepReport {
        let references = match references {
            Ok(references) => references,
            Err(reason) => return refused(apply, reason),
        };
        let archive = self.music_dir.join(dedup::ARCHIVE_DIR);
        let covers_archive = archive.join(COVERS_ARCHIVE_DIR);
        if apply {
            let archive_is_plain = dedup::plain_dir_or_absent(&archive)
                .and_then(|()| dedup::plain_dir_or_absent(&covers_archive));
            if let Err(problem) = archive_is_plain {
                return refused(apply, format!("nothing is archived: {problem}"));
            }
        }
        let store = self.cover_store();
        let files = match store_files(store.dir()) {
            Ok(files) => files,
            Err(e) => return refused(apply, format!("the cover store could not be read: {e}")),
        };

        let mut counts = CoverSweepCounts {
            recordings_layer_absent: references.recordings_layer_absent,
            missing_recording_covers: references
                .recordings
                .iter()
                .filter(|hash| store.find(hash).is_none())
                .cloned()
                .collect(),
            ..Default::default()
        };
        let mut unreferenced = Vec::new();
        for file in files {
            if references.contains(&file.hash) {
                counts.referenced += 1;
            } else if in_grace(file.modified, now, COVER_GRACE) {
                counts.in_grace += 1;
            } else {
                unreferenced.push(file);
            }
        }
        if apply {
            for file in &unreferenced {
                self.archive_cover(gate, &store, &covers_archive, file, now, &mut counts);
            }
        } else {
            counts.would_archive = unreferenced.len();
            counts.would_archive_bytes = unreferenced.iter().map(|f| f.len).sum();
        }
        CoverSweepReport {
            applied: apply,
            outcome: CoverSweepOutcome::Swept(counts),
        }
    }

    /// Move one unreferenced file to `covers_archive`, then look at it again: a file that was
    /// touched meanwhile (a `put` of the same image) is in use, and goes back. A moved file
    /// is stamped with the time it was archived, which is what the archive's listing and
    /// emptying read.
    fn archive_cover(
        &self,
        _gate: &RetireGuard<'_>,
        store: &cover_store::CoverStore,
        covers_archive: &Path,
        file: &StoreFile,
        now: SystemTime,
        counts: &mut CoverSweepCounts,
    ) {
        let src = store.dir().join(&file.name);
        let dst = match dedup::move_into_archive(&src, &covers_archive.join(&file.name)) {
            Ok(Some(dst)) => dst,
            // Gone already (another sweep, a person): nothing to do.
            Ok(None) => return,
            Err(e) => {
                counts
                    .failed
                    .push(format!("failed to archive {}: {e}", file.name));
                return;
            }
        };

        #[cfg(test)]
        if let Some(hook) = self.cover_sweep_moved_hook.lock().unwrap().as_ref() {
            hook(&dst);
        }

        let modified = std::fs::symlink_metadata(&dst)
            .ok()
            .and_then(|meta| meta.modified().ok());
        if modified != file.modified || in_grace(modified, now, COVER_GRACE) {
            return_cover(&src, &dst, file, counts);
            return;
        }
        // Opened read-only: the owner may set times without write permission.
        if let Err(e) = std::fs::File::open(&dst).and_then(|f| f.set_modified(now)) {
            tracing::warn!(
                path = %dst.display(), error = %e,
                "Could not set the archived time; archived anyway"
            );
        }
        counts.archived += 1;
        counts.archived_bytes += file.len;
    }
}

/// Put a file that was touched while it was moved back where it was. A file that is there
/// again (a `put` wrote the image anew) is kept, and the archived copy stays in the archive:
/// nothing is ever deleted here.
fn return_cover(src: &Path, dst: &Path, file: &StoreFile, counts: &mut CoverSweepCounts) {
    if std::fs::symlink_metadata(src).is_ok() {
        counts.returned += 1;
        return;
    }
    match std::fs::rename(dst, src) {
        Ok(()) => counts.returned += 1,
        Err(e) => counts.failed.push(format!(
            "{} was in use again but could not be moved back from {}: {e}",
            file.name,
            dst.display()
        )),
    }
}
