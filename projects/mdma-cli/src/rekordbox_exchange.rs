//! What `mdma rekordbox import` and `export` remember of the last exchange (ADR-034).
//!
//! Rekordbox XML has no modification time per field, so "the most recent value wins" is
//! decided against the last value exchanged: the stars, per track, as of the last import
//! or export ([`Bases`]; the merge itself is `rekordbox_import::EnergySync`). The bases
//! live in a state file of the CLI, never in the library (the library holds no Pioneer
//! data), and per machine and, within it, per node.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use color_eyre::eyre::{eyre, Context};
use color_eyre::Result;
use library_ipc_client::ContentHash;
use mdma_client::Locations;
use rekordbox_import::Bases;
use rekordbox_roundtrip::Stars;
use serde::{Deserialize, Serialize};

/// Name of the state file, in `mdma/` of the XDG state directory.
const FILE_NAME: &str = "rekordbox-exchange.json";

/// The state file: what was last exchanged with each node. Another node's content
/// hashes are not ours, so the bases of the nodes never mix.
#[derive(Debug, Default, Serialize, Deserialize)]
struct StateFile {
    nodes: BTreeMap<String, NodeState>,
}

/// What was last exchanged with one node.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct NodeState {
    /// Content hash to the stars last exchanged.
    tracks: Bases,
    last_import: Option<String>,
    last_export: Option<String>,
}

/// The state of one node, as loaded from the state file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Exchange {
    node: String,
    state: NodeState,
}

/// `mdma/rekordbox-exchange.json` in the state directory of `locations` (`$XDG_STATE_HOME`,
/// else `~/.local/state`: `Locations` has already made that choice).
pub(crate) fn state_file(locations: &Locations) -> Result<PathBuf> {
    locations
        .state
        .as_ref()
        .map(|dir| dir.join("mdma").join(FILE_NAME))
        .ok_or_else(|| eyre!("cannot tell where to keep the exchange state: no home directory"))
}

/// What names the node in the state file: the lowercased host of a remote node, `local`
/// for the services on this machine. An error when the node cannot be resolved: a
/// guess would mix the bases of two nodes.
pub(crate) fn node_key(node: &mdma_client::Node) -> Result<String> {
    Ok(node
        .remote_host()?
        .map_or_else(|| "local".to_string(), |(host, _)| host.to_lowercase()))
}

impl Exchange {
    /// A fresh start for `node`: every base is 0 stars.
    pub(crate) fn new(node: &str) -> Self {
        Self {
            node: node.to_string(),
            state: NodeState::default(),
        }
    }

    /// The state of `node` in `path`. Nothing there, or nothing of this node, is a fresh
    /// start (every base is 0 stars); a file that cannot be read, or holds a value that
    /// is not 0 to 5 stars, is an error, so that a damaged file never passes for
    /// "nothing exchanged".
    pub(crate) fn load(path: &Path, node: &str) -> Result<Self> {
        let mut file = read_file(path)?;
        Ok(Self {
            state: file.nodes.remove(node).unwrap_or_default(),
            ..Self::new(node)
        })
    }

    /// Write the state of this node atomically and for the owner only, leaving the
    /// entries of the other nodes as the file has them now.
    pub(crate) fn save(&self, path: &Path) -> Result<()> {
        let mut file = read_file(path)?;
        file.nodes.insert(self.node.clone(), self.state.clone());
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .wrap_err_with(|| format!("cannot create {}", dir.display()))?;
        }
        let json = serde_json::to_string_pretty(&file)?;
        private_file::write_private_file(path, json.as_bytes())
            .wrap_err_with(|| format!("cannot write {}", path.display()))
    }

    /// The stars last exchanged for `hash`; none counts as 0.
    #[cfg(test)]
    pub(crate) fn base(&self, hash: &ContentHash) -> Stars {
        self.state.tracks.base(hash)
    }

    pub(crate) fn set_base(&mut self, hash: &ContentHash, stars: Stars) {
        self.state.tracks.set_base(hash, stars);
    }

    /// The bases of this node, for the energy merge of an import.
    pub(crate) fn bases(&self) -> &Bases {
        &self.state.tracks
    }

    /// Remember what an import's energy merge leaves (`EnergySync::finish`) as the bases,
    /// stamped as the last import.
    pub(crate) fn record_import(&mut self, bases: Bases) {
        self.state.tracks = bases;
        self.state.last_import = Self::stamp();
    }

    fn stamp() -> Option<String> {
        Some(chrono::Utc::now().to_rfc3339())
    }
}

/// The state file at `path`: empty when there is none, an error when it is damaged.
fn read_file(path: &Path) -> Result<StateFile> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(StateFile::default()),
        Err(e) => return Err(e).wrap_err_with(|| format!("cannot read {}", path.display())),
    };
    serde_json::from_str(&text).wrap_err_with(|| {
        format!(
            "{} is not valid; remove it to start the exchange over",
            path.display()
        )
    })
}

/// Remember `exported` as the base of those tracks: what an export wrote is what was
/// last exchanged.
pub(crate) fn record_export(
    path: &Path,
    node: &str,
    exported: &[(ContentHash, Stars)],
) -> Result<()> {
    let mut exchange = Exchange::load(path, node)?;
    for (hash, stars) in exported {
        exchange.set_base(hash, *stars);
    }
    exchange.state.last_export = Exchange::stamp();
    exchange.save(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use library_ipc_client::rekordbox_source;
    use pretty_assertions::assert_eq;
    use rekordbox_import::test_support::{hash, level, rb, stars, FakeLibrary};
    use rekordbox_import::{EnergyReport, EnergySync};

    /// One import of `tracks` (character, rating) into `lib`, state at `path`.
    fn import(
        lib: &FakeLibrary,
        path: &Path,
        tracks: &[(char, u32)],
        dry_run: bool,
    ) -> EnergyReport {
        let mut exchange = Exchange::load(path, "node.local").unwrap();
        let mut sync = EnergySync::new(exchange.bases().clone(), dry_run);
        for (c, rating) in tracks {
            let shown = lib.backend.get_track(&hash(*c));
            sync.track(
                &lib.backend,
                &rekordbox_source("any"),
                &rb(&format!("Track {c}"), *rating),
                &hash(*c),
                shown.as_ref(),
            );
        }
        let (report, bases) = sync.finish();
        if let Some(bases) = bases {
            exchange.record_import(bases);
            exchange.save(path).unwrap();
        }
        report
    }

    fn state_in(dir: &tempfile::TempDir) -> PathBuf {
        dir.path().join("mdma").join(FILE_NAME)
    }

    // ── dry run ──────────────────────────────────────────────────────────────

    #[test]
    fn a_dry_run_writes_neither_facts_nor_base() {
        let lib = FakeLibrary::with(&[('a', None), ('b', Some(3))]);
        let dir = tempfile::tempdir().unwrap();
        let path = state_in(&dir);
        record_export(&path, "node.local", &[(hash('b'), stars(2))]).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();

        let report = import(&lib, &path, &[('a', 204), ('b', 0)], true);
        assert_eq!((report.tally.applied, report.tally.cleared), (1, 1));
        assert_eq!(report.changes.len(), 2);
        assert!(report
            .changes
            .iter()
            .all(|change| change.track().who.starts_with("Artist - Track")));
        assert!(lib.writes().is_empty());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "no base saved"
        );
        assert_eq!(lib.energy('a'), None);
        assert_eq!(lib.energy('b'), Some(level(3)));
    }

    // ── the state file ───────────────────────────────────────────────────────

    #[test]
    fn the_base_is_saved_after_an_import_and_an_export_and_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let lib = FakeLibrary::with(&[('a', None), ('b', Some(7))]);
        let dir = tempfile::tempdir().unwrap();
        let path = state_in(&dir);
        import(&lib, &path, &[('a', 204), ('b', 204)], false);
        let saved = Exchange::load(&path, "node.local").unwrap();
        assert_eq!(saved.base(&hash('a')), stars(4));
        assert_eq!(saved.base(&hash('b')), stars(4));
        assert!(saved.state.last_import.is_some() && saved.state.last_export.is_none());
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        record_export(&path, "node.local", &[(hash('a'), stars(5))]).unwrap();
        let saved = Exchange::load(&path, "node.local").unwrap();
        assert_eq!(saved.base(&hash('a')), stars(5));
        assert_eq!(saved.base(&hash('b')), stars(4), "other tracks keep theirs");
        assert!(saved.state.last_import.is_some() && saved.state.last_export.is_some());
    }

    #[test]
    fn the_file_has_the_node_tracks_and_times() {
        let dir = tempfile::tempdir().unwrap();
        let path = state_in(&dir);
        record_export(&path, "node.local", &[(hash('a'), stars(3))]).unwrap();
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let node = &json["nodes"]["node.local"];
        assert_eq!(node["tracks"][hash('a').as_str()], 3);
        assert!(node["last_export"].is_string());
        assert!(node["last_import"].is_null());
    }

    #[test]
    fn the_base_of_another_node_is_not_ours_and_survives_our_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = state_in(&dir);
        record_export(&path, "one.local", &[(hash('a'), stars(3))]).unwrap();
        let other = Exchange::load(&path, "two.local").unwrap();
        assert_eq!(other.base(&hash('a')), Stars::NONE);

        record_export(&path, "two.local", &[(hash('a'), stars(5))]).unwrap();
        assert_eq!(
            Exchange::load(&path, "one.local").unwrap().base(&hash('a')),
            stars(3),
            "saving for two.local leaves one.local's base"
        );
        assert_eq!(
            Exchange::load(&path, "two.local").unwrap().base(&hash('a')),
            stars(5)
        );
    }

    #[test]
    fn a_stored_value_above_five_stars_is_an_error_not_no_stars() {
        let dir = tempfile::tempdir().unwrap();
        let path = state_in(&dir);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let json = format!(
            r#"{{"nodes":{{"n":{{"tracks":{{"{}":6}}}}}}}}"#,
            hash('a').as_str()
        );
        std::fs::write(&path, json).unwrap();
        let err = format!("{:#}", Exchange::load(&path, "n").unwrap_err());
        assert!(
            err.contains("remove it to start the exchange over"),
            "{err}"
        );
    }

    #[test]
    fn a_track_the_library_cannot_give_is_counted_as_failed_and_keeps_no_base() {
        let lib = FakeLibrary::with(&[('a', None)]);
        let dir = tempfile::tempdir().unwrap();
        let path = state_in(&dir);
        let report = import(&lib, &path, &[('a', 204), ('z', 204)], false);
        assert_eq!((report.tally.applied, report.tally.failed), (1, 1));
        assert!(report.summary(false).ends_with(", failed 1"));
        let saved = Exchange::load(&path, "node.local").unwrap();
        assert_eq!(saved.base(&hash('a')), stars(4));
        assert_eq!(saved.base(&hash('z')), Stars::NONE);
    }

    #[test]
    fn a_missing_file_is_a_fresh_start_and_a_damaged_one_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = state_in(&dir);
        assert_eq!(
            Exchange::load(&path, "n").unwrap().base(&hash('a')),
            Stars::NONE
        );
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{ not json").unwrap();
        let err = format!("{:#}", Exchange::load(&path, "n").unwrap_err());
        assert!(err.contains("remove it"), "{err}");
    }

    #[test]
    fn the_state_file_is_in_the_state_directory_and_needs_one() {
        let mut locations = mdma_client::ClientEnv::nowhere().locations;
        let err = state_file(&locations).unwrap_err().to_string();
        assert!(err.contains("no home directory"), "{err}");
        locations.state = Some(PathBuf::from("/s"));
        assert_eq!(
            state_file(&locations).unwrap(),
            PathBuf::from("/s").join("mdma").join(FILE_NAME)
        );
    }
}
