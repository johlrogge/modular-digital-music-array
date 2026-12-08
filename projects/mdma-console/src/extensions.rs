//! Console extensions (ADR-049 §5): what plugins install under `--extensions-dir`, held in memory
//! and served from there, never from the file system.
//!
//! - Discovery: every subdirectory is loaded by `console_extension::load` into a snapshot of
//!   [`Entry`]s, valid or broken. The directory is looked at again, on each `/api/extensions` and
//!   `/ext` request, when its modification time (or that of an extension's directory: a package
//!   upgrade replaces files, which touches that directory, not its parent) has changed. A missing
//!   directory is no extensions.
//! - `GET /ext/<pkg>/<tag>/<file>`: a file of the snapshot, cached `immutable` because the tag is
//!   the hash of the snapshot. An unknown package, tag or file is a 404 that is never cached.
//! - `GET /api/extensions`: `[{pkg, tag, module, contributes, state, missing, problem?}]`. `state`
//!   is `live` (every required capability has exactly one source, the `source_with` rule; an
//!   extension that requires nothing is always live), `not_running` (`missing` lists the
//!   capabilities without one) or `broken` (`problem` says why; it has no `tag`, `module` or
//!   contributions).

use crate::api::sources::source_with;
use crate::assets::{immutable, not_found, JS};
use crate::AppState;
use axum::{
    extract::{Path, State},
    response::{IntoResponse, Json, Response},
    routing::get,
    Router,
};
use console_extension::{load, Broken, Contribution, Extension, MANIFEST_FILE};
use serde::Serialize;
use source_protocol::Capability;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

/// Where packages install their console parts.
pub const DEFAULT_DIR: &str = "/usr/share/mdma/console/extensions";

/// What one subdirectory of the extensions directory came to.
#[derive(Debug)]
pub enum Entry {
    Extension(Extension),
    Broken(Broken),
}

/// The modification times a snapshot was made at: the directory's, and each entry's.
type Stamp = Vec<(OsString, Option<SystemTime>)>;

struct Scanned {
    /// `None` when the directory was not there.
    stamp: Option<Stamp>,
    entries: Arc<Vec<Entry>>,
}

/// The extensions found under one directory, rescanned when the directory changed.
pub struct Registry {
    dir: PathBuf,
    scanned: Mutex<Option<Scanned>>,
}

impl Registry {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            scanned: Mutex::new(None),
        }
    }

    /// The extensions as they are now: the last scan, or a new one when the directory changed.
    pub fn snapshot(&self) -> Arc<Vec<Entry>> {
        let stamp = stamp_of(&self.dir);
        let mut slot = self.scanned.lock().unwrap_or_else(PoisonError::into_inner);
        match slot.as_ref() {
            Some(scanned) if scanned.stamp == stamp => Arc::clone(&scanned.entries),
            _ => {
                let entries = Arc::new(if stamp.is_some() {
                    scan(&self.dir)
                } else {
                    Vec::new()
                });
                *slot = Some(Scanned {
                    stamp,
                    entries: Arc::clone(&entries),
                });
                entries
            }
        }
    }
}

/// The modification times of `dir` and of what is in it, by name; `None` for a directory that is
/// not there.
fn stamp_of(dir: &FsPath) -> Option<Stamp> {
    let mut stamp = vec![(
        OsString::new(),
        std::fs::metadata(dir).ok()?.modified().ok(),
    )];
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| {
            let modified = std::fs::symlink_metadata(entry.path())
                .and_then(|meta| meta.modified())
                .ok();
            (entry.file_name(), modified)
        })
        .collect();
    entries.sort();
    stamp.extend(entries);
    Some(stamp)
}

/// Load every subdirectory of `dir` (a symlink to one too: the loader says it is broken). A plain
/// file among them is nobody's extension.
fn scan(dir: &FsPath) -> Vec<Entry> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = read.filter_map(Result::ok).map(|e| e.path()).collect();
    paths.sort();
    paths
        .iter()
        .filter(|path| !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()))
        .map(|path| match load(path) {
            Ok(extension) => Entry::Extension(extension),
            Err(broken) => Entry::Broken(broken),
        })
        .collect()
}

/// The capabilities the forwarder may reach: those that non-broken extensions require, which is
/// never `Config` (config keeps its own route, ADR-049 §7.1).
pub fn allowed_capabilities(entries: &[Entry]) -> BTreeSet<Capability> {
    entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Extension(extension) => Some(&extension.manifest.requires),
            Entry::Broken(_) => None,
        })
        .flatten()
        .copied()
        .filter(|capability| *capability != Capability::Config)
        .collect()
}

/// Routes for the extensions: their files and their list.
pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/ext/:pkg/:tag/*file", get(serve))
        .route("/api/extensions", get(list))
}

const JSON: &str = "application/json; charset=utf-8";

/// `GET /ext/<pkg>/<tag>/<file>`.
async fn serve(
    State(state): State<Arc<AppState>>,
    Path((pkg, tag, file)): Path<(String, String, String)>,
) -> Response {
    let entries = state.extensions.snapshot();
    let bytes = entries.iter().find_map(|entry| match entry {
        Entry::Extension(x) if x.pkg.as_str() == pkg && x.tag.as_str() == tag => x.files.get(&file),
        _ => None,
    });
    let Some(bytes) = bytes else {
        return not_found();
    };
    immutable(if file == MANIFEST_FILE { JSON } else { JS }, bytes.clone())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ExtensionState {
    Live,
    NotRunning,
    Broken,
}

#[derive(Debug, Serialize)]
struct ExtensionView {
    pkg: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    module: Option<String>,
    contributes: Vec<Contribution>,
    state: ExtensionState,
    missing: Vec<Capability>,
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
}

impl ExtensionView {
    /// `available` is the capabilities that have exactly one source.
    fn of(entry: &Entry, available: &BTreeSet<Capability>) -> Self {
        match entry {
            Entry::Extension(x) => {
                let missing: Vec<Capability> = x
                    .manifest
                    .requires
                    .iter()
                    .copied()
                    .filter(|capability| !available.contains(capability))
                    .collect();
                ExtensionView {
                    pkg: x.pkg.to_string(),
                    tag: Some(x.tag.to_string()),
                    module: Some(x.manifest.module.as_str().to_string()),
                    contributes: x.manifest.contributes.clone(),
                    state: if missing.is_empty() {
                        ExtensionState::Live
                    } else {
                        ExtensionState::NotRunning
                    },
                    missing,
                    problem: None,
                }
            }
            Entry::Broken(broken) => ExtensionView {
                pkg: broken.pkg.clone(),
                tag: None,
                module: None,
                contributes: Vec::new(),
                state: ExtensionState::Broken,
                missing: Vec::new(),
                problem: Some(broken.problem.to_string()),
            },
        }
    }
}

/// `GET /api/extensions`.
async fn list(State(state): State<Arc<AppState>>) -> Response {
    let entries = state.extensions.snapshot();
    let mut available = BTreeSet::new();
    for capability in allowed_capabilities(&entries) {
        if source_with(&state, capability).await.is_some() {
            available.insert(capability);
        }
    }
    let views: Vec<ExtensionView> = entries
        .iter()
        .map(|entry| ExtensionView::of(entry, &available))
        .collect();
    Json(views).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::IMMUTABLE;
    use crate::test_support::{
        body_json, described_with, send_get, sources_gateway, test_app_extensions, FakeGateway,
        TEST_MISS_REFRESH_AFTER,
    };
    use axum::http::{header, StatusCode};
    use gateway_client::{GatewayRequest, GatewayResponse, SourceResponse};
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use std::time::Duration;

    const MODULE: &str = "export function init(host) { return {}; }\n";

    fn manifest(requires: &[&str]) -> String {
        json!({
            "host_api": 1,
            "requires": requires,
            "module": "main.js",
            "contributes": [
                {"slot": "nav", "id": "drives", "after": "recordings", "icon": "usb",
                 "title": "Drives", "poll_s": 10},
                {"slot": "page", "id": "drives", "title": "Drives"}
            ]
        })
        .to_string()
    }

    fn write_extension(root: &FsPath, pkg: &str, requires: &[&str]) -> PathBuf {
        let dir = root.join(pkg);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("extension.json"), manifest(requires)).unwrap();
        std::fs::write(dir.join("main.js"), MODULE).unwrap();
        dir
    }

    fn set_mtime(path: &FsPath, time: SystemTime) {
        std::fs::File::open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    }

    fn mtime(path: &FsPath) -> SystemTime {
        std::fs::metadata(path).unwrap().modified().unwrap()
    }

    fn pkgs(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                Entry::Extension(x) => x.pkg.to_string(),
                Entry::Broken(b) => format!("broken:{}", b.pkg),
            })
            .collect()
    }

    // ---- discovery ----

    #[test]
    fn every_subdirectory_is_loaded_valid_or_broken_and_files_are_skipped() {
        let root = tempfile::tempdir().unwrap();
        write_extension(root.path(), "mdma-usb", &["devices"]);
        let bad = root.path().join("mdma-bad");
        std::fs::create_dir(&bad).unwrap();
        std::fs::write(bad.join("extension.json"), "{").unwrap();
        std::fs::create_dir(root.path().join("not-a-package")).unwrap();
        std::fs::write(root.path().join("README"), "not an extension").unwrap();

        let entries = Registry::new(root.path().to_path_buf()).snapshot();

        assert_eq!(
            pkgs(&entries),
            vec!["broken:mdma-bad", "mdma-usb", "broken:not-a-package"]
        );
    }

    #[test]
    fn a_missing_directory_is_no_extensions_until_it_appears() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("extensions");
        let registry = Registry::new(dir.clone());
        assert!(registry.snapshot().is_empty());

        write_extension(&dir, "mdma-usb", &[]);

        assert_eq!(pkgs(&registry.snapshot()), vec!["mdma-usb"]);
    }

    #[test]
    fn the_directory_is_scanned_again_only_when_its_mtime_changed() {
        let root = tempfile::tempdir().unwrap();
        let ext = write_extension(root.path(), "mdma-usb", &[]);
        let registry = Registry::new(root.path().to_path_buf());
        let first = registry.snapshot();
        let (root_time, ext_time) = (mtime(root.path()), mtime(&ext));

        // The module changes in place, and no modification time says so: the snapshot stays.
        std::fs::write(ext.join("main.js"), "export const changed = 1;\n").unwrap();
        set_mtime(&ext, ext_time);
        set_mtime(root.path(), root_time);
        assert!(Arc::ptr_eq(&first, &registry.snapshot()));

        // The extension's directory is touched, as a package upgrade does: scanned again.
        set_mtime(&ext, ext_time + Duration::from_secs(5));
        let second = registry.snapshot();
        assert!(!Arc::ptr_eq(&first, &second));
        let tag_of = |entries: &[Entry]| match &entries[0] {
            Entry::Extension(x) => x.tag.to_string(),
            Entry::Broken(b) => panic!("{b}"),
        };
        assert_ne!(tag_of(&first), tag_of(&second));

        // So does the extensions directory itself.
        set_mtime(root.path(), root_time + Duration::from_secs(5));
        assert!(!Arc::ptr_eq(&second, &registry.snapshot()));
    }

    #[test]
    fn a_new_and_a_removed_extension_show_up() {
        let root = tempfile::tempdir().unwrap();
        write_extension(root.path(), "mdma-usb", &[]);
        let registry = Registry::new(root.path().to_path_buf());
        assert_eq!(pkgs(&registry.snapshot()), vec!["mdma-usb"]);

        write_extension(root.path(), "mdma-capture", &[]);
        assert_eq!(pkgs(&registry.snapshot()), vec!["mdma-capture", "mdma-usb"]);

        std::fs::remove_dir_all(root.path().join("mdma-usb")).unwrap();
        assert_eq!(pkgs(&registry.snapshot()), vec!["mdma-capture"]);
    }

    #[test]
    fn config_is_never_allowed_and_broken_extensions_allow_nothing() {
        let root = tempfile::tempdir().unwrap();
        write_extension(root.path(), "mdma-usb", &["devices", "import"]);
        let bad = root.path().join("mdma-bad");
        std::fs::create_dir(&bad).unwrap();
        std::fs::write(bad.join("extension.json"), "{").unwrap();

        let entries = Registry::new(root.path().to_path_buf()).snapshot();

        assert_eq!(
            allowed_capabilities(&entries),
            BTreeSet::from([Capability::Devices, Capability::Import])
        );
    }

    // ---- serving ----

    fn tag_in(root: &FsPath, pkg: &str) -> String {
        load(&root.join(pkg)).unwrap().tag.to_string()
    }

    async fn get(root: &FsPath, path: &str) -> Response {
        send_get(
            test_app_extensions("ipc:///nonexistent/gw.sock", root),
            path,
            None,
        )
        .await
    }

    fn header_of(res: &Response, name: header::HeaderName) -> &str {
        res.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    }

    #[tokio::test]
    async fn a_file_is_served_under_its_tag_as_javascript_and_immutable() {
        let root = tempfile::tempdir().unwrap();
        write_extension(root.path(), "mdma-usb", &[]);
        let tag = tag_in(root.path(), "mdma-usb");

        let res = get(root.path(), &format!("/ext/mdma-usb/{tag}/main.js")).await;

        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(header_of(&res, header::CONTENT_TYPE), JS);
        assert_eq!(header_of(&res, header::CACHE_CONTROL), IMMUTABLE);
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(bytes.as_ref(), MODULE.as_bytes());
    }

    #[tokio::test]
    async fn the_manifest_is_served_as_json() {
        let root = tempfile::tempdir().unwrap();
        write_extension(root.path(), "mdma-usb", &[]);
        let tag = tag_in(root.path(), "mdma-usb");

        let res = get(root.path(), &format!("/ext/mdma-usb/{tag}/extension.json")).await;

        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(header_of(&res, header::CONTENT_TYPE), JSON);
        assert_eq!(header_of(&res, header::CACHE_CONTROL), IMMUTABLE);
    }

    #[tokio::test]
    async fn an_unknown_package_tag_or_file_is_404_and_never_cached() {
        let root = tempfile::tempdir().unwrap();
        write_extension(root.path(), "mdma-usb", &[]);
        let tag = tag_in(root.path(), "mdma-usb");
        for path in [
            format!("/ext/mdma-other/{tag}/main.js"),
            "/ext/mdma-usb/00000000/main.js".to_string(),
            format!("/ext/mdma-usb/{tag}/nope.js"),
            format!("/ext/mdma-usb/{tag}/..%2Fmain.js"),
            format!("/ext/mdma-usb/{tag}/sub/main.js"),
        ] {
            let res = get(root.path(), &path).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
            assert_eq!(header_of(&res, header::CACHE_CONTROL), "no-store", "{path}");
        }
    }

    #[tokio::test]
    async fn a_broken_extension_serves_nothing() {
        let root = tempfile::tempdir().unwrap();
        let bad = write_extension(root.path(), "mdma-bad", &[]);
        std::fs::write(bad.join("main.js"), "fetch('https://example.com/x');").unwrap();

        // Whatever tag one tries: there is no snapshot.
        let res = get(root.path(), "/ext/mdma-bad/00000000/main.js").await;

        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    // ---- /api/extensions ----

    #[tokio::test]
    async fn the_list_says_live_not_running_and_broken() {
        let root = tempfile::tempdir().unwrap();
        write_extension(root.path(), "mdma-usb", &["devices"]);
        write_extension(root.path(), "mdma-capture", &["capture", "import"]);
        write_extension(root.path(), "mdma-plain", &[]);
        let bad = root.path().join("mdma-bad");
        std::fs::create_dir(&bad).unwrap();
        std::fs::write(bad.join("extension.json"), "{").unwrap();
        let gw = sources_gateway(
            vec![
                described_with("usb", &[Capability::Devices]),
                described_with("rec", &[Capability::Capture]),
            ],
            |_| SourceResponse::Pong,
        );
        let contributes = serde_json::to_value(
            &load(&root.path().join("mdma-usb"))
                .unwrap()
                .manifest
                .contributes,
        )
        .unwrap();

        let res = send_get(
            test_app_extensions(gw.addr(), root.path()),
            "/api/extensions",
            None,
        )
        .await;

        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        let usb_tag = tag_in(root.path(), "mdma-usb");
        let capture_tag = tag_in(root.path(), "mdma-capture");
        let plain_tag = tag_in(root.path(), "mdma-plain");
        assert_eq!(
            body,
            json!([
                {"pkg": "mdma-bad", "contributes": [], "state": "broken", "missing": [],
                 "problem": body[0]["problem"]},
                {"pkg": "mdma-capture", "tag": capture_tag, "module": "main.js",
                 "contributes": contributes, "state": "not_running", "missing": ["import"]},
                {"pkg": "mdma-plain", "tag": plain_tag, "module": "main.js",
                 "contributes": contributes, "state": "live", "missing": []},
                {"pkg": "mdma-usb", "tag": usb_tag, "module": "main.js",
                 "contributes": contributes, "state": "live", "missing": []},
            ])
        );
        assert!(body[0]["problem"]
            .as_str()
            .unwrap()
            .contains("the manifest is not valid"));
    }

    /// A plugin that was just installed goes live within the miss-refresh window, not the cache's TTL.
    #[tokio::test]
    async fn a_source_that_appears_turns_not_running_into_live_after_the_miss_window() {
        let root = tempfile::tempdir().unwrap();
        write_extension(root.path(), "mdma-usb", &["devices"]);
        let mut describes = 0;
        let gw = FakeGateway::start(move |req| match req {
            GatewayRequest::DescribeSources => {
                describes += 1;
                GatewayResponse::source_entries(if describes == 1 {
                    vec![]
                } else {
                    vec![described_with("usb", &[Capability::Devices])]
                })
            }
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        let app = test_app_extensions(gw.addr(), root.path());

        let first = send_get(app.clone(), "/api/extensions", None).await;
        assert_eq!(body_json(first).await[0]["state"], "not_running");

        tokio::time::sleep(TEST_MISS_REFRESH_AFTER * 2).await;
        let second = send_get(app, "/api/extensions", None).await;
        assert_eq!(body_json(second).await[0]["state"], "live");
        assert_eq!(gw.describe_count(), 2);
    }

    #[tokio::test]
    async fn a_capability_with_two_sources_is_not_running() {
        let root = tempfile::tempdir().unwrap();
        write_extension(root.path(), "mdma-usb", &["devices"]);
        let gw = sources_gateway(
            vec![
                described_with("usb-a", &[Capability::Devices]),
                described_with("usb-b", &[Capability::Devices]),
            ],
            |_| SourceResponse::Pong,
        );

        let res = send_get(
            test_app_extensions(gw.addr(), root.path()),
            "/api/extensions",
            None,
        )
        .await;

        let body = body_json(res).await;
        assert_eq!(body[0]["state"], "not_running");
        assert_eq!(body[0]["missing"], json!(["devices"]));
    }

    #[tokio::test]
    async fn without_a_gateway_only_an_extension_that_requires_nothing_is_live() {
        let root = tempfile::tempdir().unwrap();
        write_extension(root.path(), "mdma-plain", &[]);
        write_extension(root.path(), "mdma-usb", &["devices"]);

        let res = send_get(
            test_app_extensions("ipc:///nonexistent/gw.sock", root.path()),
            "/api/extensions",
            None,
        )
        .await;

        let body = body_json(res).await;
        assert_eq!(body[0]["state"], "live");
        assert_eq!(body[1]["state"], "not_running");
    }

    #[tokio::test]
    async fn a_missing_directory_lists_nothing() {
        let root = tempfile::tempdir().unwrap();

        let res = send_get(
            test_app_extensions("ipc:///nonexistent/gw.sock", &root.path().join("none")),
            "/api/extensions",
            None,
        )
        .await;

        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await, json!([]));
    }
}
