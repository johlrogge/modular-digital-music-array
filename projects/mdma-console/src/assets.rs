//! Embedded web assets and the app shell page.
//!
//! Assets are compiled into the binary and served under `/static/<tag>/<path>`, where `<tag>` is a
//! hash of every asset byte. A new build with changed assets therefore has new URLs, so the
//! `immutable` cache header is safe and relative ES-module imports inherit the tag for free.

use crate::AppState;
use askama::Template;
use axum::{
    extract::Path,
    http::{header, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::get,
    Router,
};
use std::sync::{Arc, LazyLock};

const CSS: &str = "text/css; charset=utf-8";
pub const JS: &str = "text/javascript; charset=utf-8";

struct Asset {
    path: &'static str,
    content_type: &'static str,
    body: &'static str,
}

/// Every embedded asset. Adding a file under `static/` means adding it here; a test fails otherwise.
const ASSETS: &[Asset] = &[
    Asset {
        path: "app.css",
        content_type: CSS,
        body: include_str!("../static/app.css"),
    },
    Asset {
        path: "js/core.js",
        content_type: JS,
        body: include_str!("../static/js/core.js"),
    },
    Asset {
        path: "js/art.js",
        content_type: JS,
        body: include_str!("../static/js/art.js"),
    },
    Asset {
        path: "js/logic.js",
        content_type: JS,
        body: include_str!("../static/js/logic.js"),
    },
    Asset {
        path: "js/format.js",
        content_type: JS,
        body: include_str!("../static/js/format.js"),
    },
    Asset {
        path: "js/routeMatch.js",
        content_type: JS,
        body: include_str!("../static/js/routeMatch.js"),
    },
    Asset {
        path: "js/errors.js",
        content_type: JS,
        body: include_str!("../static/js/errors.js"),
    },
    Asset {
        path: "js/poll.js",
        content_type: JS,
        body: include_str!("../static/js/poll.js"),
    },
    Asset {
        path: "js/flow.js",
        content_type: JS,
        body: include_str!("../static/js/flow.js"),
    },
    Asset {
        path: "js/calls.js",
        content_type: JS,
        body: include_str!("../static/js/calls.js"),
    },
    Asset {
        path: "js/keys.js",
        content_type: JS,
        body: include_str!("../static/js/keys.js"),
    },
    Asset {
        path: "js/storage.js",
        content_type: JS,
        body: include_str!("../static/js/storage.js"),
    },
    Asset {
        path: "js/pointer.js",
        content_type: JS,
        body: include_str!("../static/js/pointer.js"),
    },
    Asset {
        path: "js/destructive.js",
        content_type: JS,
        body: include_str!("../static/js/destructive.js"),
    },
    // Feature modules. Each phase owns whole files; each registers its own routes in its init(), which app.js calls.
    Asset {
        path: "js/player.js",
        content_type: JS,
        body: include_str!("../static/js/player.js"),
    },
    Asset {
        path: "js/localSound.js",
        content_type: JS,
        body: include_str!("../static/js/localSound.js"),
    },
    Asset {
        path: "js/listenLogic.js",
        content_type: JS,
        body: include_str!("../static/js/listenLogic.js"),
    },
    Asset {
        path: "js/listen.js",
        content_type: JS,
        body: include_str!("../static/js/listen.js"),
    },
    Asset {
        path: "js/queue.js",
        content_type: JS,
        body: include_str!("../static/js/queue.js"),
    },
    Asset {
        path: "js/historyLogic.js",
        content_type: JS,
        body: include_str!("../static/js/historyLogic.js"),
    },
    Asset {
        path: "js/lists.js",
        content_type: JS,
        body: include_str!("../static/js/lists.js"),
    },
    Asset {
        path: "js/trackList.js",
        content_type: JS,
        body: include_str!("../static/js/trackList.js"),
    },
    Asset {
        path: "js/trackListLogic.js",
        content_type: JS,
        body: include_str!("../static/js/trackListLogic.js"),
    },
    Asset {
        path: "js/waveformLogic.js",
        content_type: JS,
        body: include_str!("../static/js/waveformLogic.js"),
    },
    Asset {
        path: "js/waveformDraw.js",
        content_type: JS,
        body: include_str!("../static/js/waveformDraw.js"),
    },
    Asset {
        path: "js/waveform.js",
        content_type: JS,
        body: include_str!("../static/js/waveform.js"),
    },
    Asset {
        path: "js/narrow.js",
        content_type: JS,
        body: include_str!("../static/js/narrow.js"),
    },
    Asset {
        path: "js/views.js",
        content_type: JS,
        body: include_str!("../static/js/views.js"),
    },
    Asset {
        path: "js/rail.js",
        content_type: JS,
        body: include_str!("../static/js/rail.js"),
    },
    Asset {
        path: "js/collections.js",
        content_type: JS,
        body: include_str!("../static/js/collections.js"),
    },
    Asset {
        path: "js/playlist.js",
        content_type: JS,
        body: include_str!("../static/js/playlist.js"),
    },
    Asset {
        path: "js/recordingsLogic.js",
        content_type: JS,
        body: include_str!("../static/js/recordingsLogic.js"),
    },
    Asset {
        path: "js/recordings.js",
        content_type: JS,
        body: include_str!("../static/js/recordings.js"),
    },
    Asset {
        path: "js/binLogic.js",
        content_type: JS,
        body: include_str!("../static/js/binLogic.js"),
    },
    Asset {
        path: "js/bin.js",
        content_type: JS,
        body: include_str!("../static/js/bin.js"),
    },
    Asset {
        path: "js/binView.js",
        content_type: JS,
        body: include_str!("../static/js/binView.js"),
    },
    Asset {
        path: "js/duplicatesLogic.js",
        content_type: JS,
        body: include_str!("../static/js/duplicatesLogic.js"),
    },
    Asset {
        path: "js/manage.js",
        content_type: JS,
        body: include_str!("../static/js/manage.js"),
    },
    Asset {
        path: "js/workbench.js",
        content_type: JS,
        body: include_str!("../static/js/workbench.js"),
    },
    Asset {
        path: "js/overview.js",
        content_type: JS,
        body: include_str!("../static/js/overview.js"),
    },
    Asset {
        path: "js/editorLogic.js",
        content_type: JS,
        body: include_str!("../static/js/editorLogic.js"),
    },
    Asset {
        path: "js/editorView.js",
        content_type: JS,
        body: include_str!("../static/js/editorView.js"),
    },
    Asset {
        path: "js/editorKeys.js",
        content_type: JS,
        body: include_str!("../static/js/editorKeys.js"),
    },
    Asset {
        path: "js/editor.js",
        content_type: JS,
        body: include_str!("../static/js/editor.js"),
    },
    Asset {
        path: "js/timeline.js",
        content_type: JS,
        body: include_str!("../static/js/timeline.js"),
    },
    Asset {
        path: "js/addmusic.js",
        content_type: JS,
        body: include_str!("../static/js/addmusic.js"),
    },
    Asset {
        path: "js/bandcamp.js",
        content_type: JS,
        body: include_str!("../static/js/bandcamp.js"),
    },
    Asset {
        path: "js/clipboard.js",
        content_type: JS,
        body: include_str!("../static/js/clipboard.js"),
    },
    Asset {
        path: "js/rekordboxLogic.js",
        content_type: JS,
        body: include_str!("../static/js/rekordboxLogic.js"),
    },
    Asset {
        path: "js/rekordbox.js",
        content_type: JS,
        body: include_str!("../static/js/rekordbox.js"),
    },
    Asset {
        path: "js/updates.js",
        content_type: JS,
        body: include_str!("../static/js/updates.js"),
    },
    Asset {
        path: "js/cliLogic.js",
        content_type: JS,
        body: include_str!("../static/js/cliLogic.js"),
    },
    Asset {
        path: "js/cli.js",
        content_type: JS,
        body: include_str!("../static/js/cli.js"),
    },
    Asset {
        path: "js/about.js",
        content_type: JS,
        body: include_str!("../static/js/about.js"),
    },
    Asset {
        path: "js/settings.js",
        content_type: JS,
        body: include_str!("../static/js/settings.js"),
    },
    Asset {
        path: "js/links.js",
        content_type: JS,
        body: include_str!("../static/js/links.js"),
    },
    Asset {
        path: "js/host.js",
        content_type: JS,
        body: include_str!("../static/js/host.js"),
    },
    Asset {
        path: "js/extensions.js",
        content_type: JS,
        body: include_str!("../static/js/extensions.js"),
    },
    Asset {
        path: "js/extensionsLogic.js",
        content_type: JS,
        body: include_str!("../static/js/extensionsLogic.js"),
    },
    Asset {
        path: "js/extensionsUi.js",
        content_type: JS,
        body: include_str!("../static/js/extensionsUi.js"),
    },
    Asset {
        path: "js/cursorLogic.js",
        content_type: JS,
        body: include_str!("../static/js/cursorLogic.js"),
    },
    Asset {
        path: "js/swipeLogic.js",
        content_type: JS,
        body: include_str!("../static/js/swipeLogic.js"),
    },
    Asset {
        path: "js/relativeLogic.js",
        content_type: JS,
        body: include_str!("../static/js/relativeLogic.js"),
    },
    Asset {
        path: "js/navLogic.js",
        content_type: JS,
        body: include_str!("../static/js/navLogic.js"),
    },
    Asset {
        path: "js/navUi.js",
        content_type: JS,
        body: include_str!("../static/js/navUi.js"),
    },
    Asset {
        path: "js/adminConfirm.js",
        content_type: JS,
        body: include_str!("../static/js/adminConfirm.js"),
    },
    Asset {
        path: "js/app.js",
        content_type: JS,
        body: include_str!("../static/js/app.js"),
    },
];

pub const IMMUTABLE: &str = "public, max-age=31536000, immutable";

/// Hash of every asset's path, length and body, so renames and moved bytes change the tag too.
fn tag_of(assets: &[Asset]) -> String {
    console_extension::tag_of(assets.iter().map(|a| (a.path, a.body.as_bytes())))
}

/// 8-hex content hash of all assets; the URL prefix that busts caches.
pub static ASSET_TAG: LazyLock<String> = LazyLock::new(|| tag_of(ASSETS));

fn find(path: &str) -> Option<&'static Asset> {
    ASSETS.iter().find(|a| a.path == path)
}

/// A file under a content tag: cacheable for good, because a changed file has another tag.
pub fn immutable(content_type: &'static str, body: impl Into<axum::body::Body>) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, IMMUTABLE),
        ],
        body.into(),
    )
        .into_response()
}

/// The 404 for a file under a content tag. Never cached: the file may be there under the next tag.
pub fn not_found() -> Response {
    (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")]).into_response()
}

async fn serve_asset(Path((tag, path)): Path<(String, String)>) -> Response {
    if tag != *ASSET_TAG {
        return not_found();
    }
    match find(&path) {
        Some(asset) => immutable(asset.content_type, asset.body),
        None => not_found(),
    }
}

#[derive(Template)]
#[template(path = "app.html")]
struct AppTemplate {
    version: String,
    node: String,
    asset_tag: String,
}

/// The shell as rendered, for tests that look at what the browser gets.
#[cfg(test)]
pub(crate) fn shell_html() -> String {
    AppTemplate {
        version: "0.0.0".into(),
        node: "test-node".into(),
        asset_tag: ASSET_TAG.clone(),
    }
    .render()
    .unwrap()
}

/// Best-effort name of this node for display, read once.
static NODE_NAME: LazyLock<String> = LazyLock::new(|| {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "mdma".to_string())
});

fn render_shell(node: String) -> Response {
    let template = AppTemplate {
        version: env!("CARGO_PKG_VERSION").to_string(),
        node,
        asset_tag: ASSET_TAG.clone(),
    };
    match template.render() {
        Ok(html) => ([(header::CACHE_CONTROL, "no-cache")], Html(html)).into_response(),
        Err(e) => {
            tracing::error!(error = %e, "Template render failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "Template error").into_response()
        }
    }
}

/// The app shell. Never cached: it carries the tag that points at the current assets.
async fn shell() -> Response {
    render_shell(NODE_NAME.clone())
}

/// Routes for the UI: the shell at `/` and the assets.
pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(shell))
        .route("/static/:tag/*path", get(serve_asset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{get as get_path, get_with_encoding};
    use console_extension::{check_imports, has_external_url, scan_imports};
    use std::collections::BTreeSet;

    /// Budgets are for what goes over the wire: gzipped bytes.
    const CSS_BUDGET_GZ: usize = 15 * 1024;
    // Raised deliberately (89 to 92 KiB) for Step 1b of the console test-debt plan (ADR-040): errors.js and
    // poll.js each pay their own gzip and import cost. Raised again, 92 to 184 KiB, on Joakim's decision
    // (2026-12-01, "double the JS budget") to make room for the recordings and devices views. Raised
    // 184 to 185 KiB (measured 188642 B) for mute on the node (ADR-064 S1) on top of listen-along.
    // Raised 185 to 189 KiB (measured 192597 B) for Library > Manage > Find duplicates (ADR-013:
    // duplicatesLogic.js + manage.js). Raised 189 to 192 KiB (measured 196014 B) for merging
    // duplicates from that page (ADR-013 amendment 2026-12-15: choosing the copy to keep, the
    // confirm, the result and refusal wording, "Merge all" waiting on another chosen copy).
    // Raised 192 to 195 KiB (measured 198928 B) for the keep toggles, preselection and "Merge this
    // page" on that page (ADR-013 amendment 2026-12-15: paging, per-group results, the run summary,
    // no overlapping actions during a run, accessible toggles).
    // 200 KiB: overview waveform logic (beat grid editor 1d-2, ADR-067 §10); measured 202143 B.
    // Raised 200 to 205 KiB (measured 209229 B) for drawing the overview waveform in the preview (beat grid
    // editor 1d-3, ADR-067 section 10): waveformDraw.js, waveform.js and the timeline wiring (picker, Compute action).
    // 206 KiB: queue hazards (swipe logic, queue guards); measured 210856 B
    // Raised 206 to 207 KiB for play session Restore (ADR-017 §2.9); measured 211115 B
    // Raised 207 to 208 KiB for Preview in every track menu (ADR-031 A6) and the queue settle guard; measured 212164 B
    // Raised 208 to 210 KiB for Recently played in the queue view (ADR-017 §2.10); measured 214945 B
    // Raised 210 to 211 KiB with the listen-along estimator (#233) merged in; measured 215693 B
    // Raised 211 to 217 KiB with the grid editor mode shell (1e-1); measured 221241 B
    // Raised 217 to 222 KiB with the shared console helpers merged in; measured 227083 B
    // Raised 222 to 226 KiB with one listen-along switch per browser merged in; measured 230473 B
    // Raised 226 to 227 KiB with the settings pages on the shared helpers merged in; about 231.4 KB, too close to 226 KiB to keep it
    // Raised 227 to 234 KiB with the editor's scrolling zoomed view (1e-2) merged in; about 239.2 KB
    // Raised 234 to 237 KiB with the editor's navigation keys (1e-3) merged in; measured 242313 B
    // Raised 237 to 241 KiB with the editor's Space preview (1e-4: start position, one sequenced player lane) merged in; measured 245826 B
    // Raised 241 to 242 KiB with the editor's grid readout (V1a: bar.beat, BPM, source, the beat 1 marker); measured 247527 B
    // Raised 242 to 243 KiB with the editor's metronome (V1b: c toggles a click on the preview) merged in; about 248.4 KB
    // Raised 243 to 245 KiB with the editor's grid shift and revert (V2 grid shift); measured 249908 B
    // Raised 245 to 246 KiB with the editor's half-beat shift and cues that follow the grid (V4); measured 251265 B
    // Raised 245 to 247 KiB with the editor's follow-the-playhead (smooth predicted playhead, centred scroll); measured 252273 B
    // Both on their own branches; merged together: measured 252806 B, so 247 KiB holds
    // Raised 247 to 248 KiB with the editor's undo and redo (V5 u/U); measured 252971 B
    // Raised 248 to 249 KiB with hot cues by hand in the editor (C1 ma–mh); measured 254028 B
    // Raised 248 to 249 KiB with streamed browser uploads (#240) merged onto the export level choice; measured 254126 B
    // Raised 249 to 252 KiB with the editor's keymap, waveform colour legend and profile picker, and one snapped scroll for pages, lines and cues; measured 257325 B
    const JS_BUDGET_GZ: usize = 252 * 1024; // a tripwire against unintended growth of what goes over the wire for every view; when a feature needs the room, raise it on purpose to the measured size rounded up to a whole KiB

    fn header_of(res: &Response, name: header::HeaderName) -> &str {
        res.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    }

    async fn body_string(res: Response) -> String {
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    /// Values of every `attr="..."` in an HTML string.
    fn attr_values(html: &str, attr: &str) -> Vec<String> {
        let needle = format!(" {attr}=\"");
        html.match_indices(&needle)
            .map(|(i, _)| {
                let rest = &html[i + needle.len()..];
                rest[..rest.find('"').unwrap()].to_string()
            })
            .collect()
    }

    #[test]
    fn asset_tag_is_eight_hex_digits() {
        let tag = &*ASSET_TAG;
        assert_eq!(tag.len(), 8);
        assert!(tag.chars().all(|c| c.is_ascii_hexdigit()), "tag: {tag}");
    }

    #[test]
    fn asset_tag_changes_with_content() {
        let a = [Asset {
            path: "x",
            content_type: JS,
            body: "one",
        }];
        let b = [Asset {
            path: "x",
            content_type: JS,
            body: "two",
        }];
        assert_ne!(tag_of(&a), tag_of(&b));
        assert_eq!(tag_of(&a), tag_of(&a));
    }

    #[test]
    fn every_static_file_is_embedded() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("static");
        let mut on_disk = BTreeSet::new();
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let p = entry.unwrap().path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    let rel = p.strip_prefix(&root).unwrap();
                    on_disk.insert(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        let embedded: BTreeSet<String> = ASSETS.iter().map(|a| a.path.to_string()).collect();
        assert_eq!(
            on_disk, embedded,
            "static/ and the ASSETS table must list the same files"
        );
    }

    #[test]
    fn shell_refs_resolve_in_asset_table() {
        let html = shell_html();
        let prefix = format!("/static/{}/", *ASSET_TAG);
        let mut refs = attr_values(&html, "src");
        refs.extend(attr_values(&html, "href"));
        let mut checked = 0;
        for r in refs {
            if r.starts_with('#') {
                continue; // in-page: router links and sprite <use>
            }
            let path = r
                .strip_prefix(&prefix)
                .unwrap_or_else(|| panic!("{r} is not under {prefix}"));
            assert!(find(path).is_some(), "{r} is not in the asset table");
            checked += 1;
        }
        assert!(checked >= 2, "expected the stylesheet and the entry module");
    }

    /// The one module that may import dynamically: the extension loader (ADR-049 section 6).
    const LOADER: &str = "js/extensions.js";

    /// The loader's source without its one dynamic import, after checking that import is exactly
    /// the allowed one: it occurs once in the whole file (comments too), as `return import(url);`
    /// right after `const url = extUrl(...)`, and `extUrl` builds the address from the `/ext/`
    /// prefix. What is left goes through the strict scan like every other module.
    fn without_loader_import(body: &str) -> String {
        assert_eq!(
            body.matches("import(").count(),
            1,
            "{LOADER} must contain `import(` exactly once"
        );
        assert_eq!(
            body.matches("import (").count(),
            0,
            "{LOADER}: no spaced dynamic import"
        );
        // Every occurrence of the word, in code or comment, is a static import line or the one
        // dynamic import: this catches `import` and `(` split by a newline or a comment.
        let words = body
            .match_indices("import")
            .filter(|(i, _)| {
                let word_char = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
                let before = body[..*i].chars().next_back();
                let after = body[*i + "import".len()..].chars().next();
                !before.is_some_and(word_char) && !after.is_some_and(word_char)
            })
            .count();
        let static_lines = body
            .lines()
            .filter(|l| l.trim_start().starts_with("import "))
            .count();
        assert_eq!(
            words,
            static_lines + 1,
            "{LOADER}: the word import may only start static import lines, plus the one dynamic import"
        );
        // The checks that make extUrl's address safe are pinned as text; the Deno test
        // (tests-js/extensions.test.js, "extUrl") runs them.
        assert_eq!(
            body.matches("if (!/^mdma-[a-z0-9-]+$/.test(pkg) || !/^[A-Za-z0-9]+$/.test(tag) || !/^[A-Za-z0-9_-]+\\.js$/.test(module)) {")
                .count(),
            1,
            "{LOADER}: extUrl must check its parts"
        );
        let lines: Vec<&str> = body.lines().collect();
        let at = lines
            .iter()
            .position(|l| l.contains("import("))
            .expect("the import line");
        assert_eq!(lines[at].trim(), "return import(url);");
        assert_eq!(
            lines[at - 1].trim(),
            "const url = extUrl(pkg, tag, module);",
            "the argument must be the address extUrl builds"
        );
        assert_eq!(
            body.matches("const EXT_PREFIX = \"/ext/\";").count(),
            1,
            "{LOADER}: the prefix is /ext/"
        );
        assert_eq!(
            body.matches("return EXT_PREFIX + pkg + \"/\" + tag + \"/\" + module;")
                .count(),
            1,
            "{LOADER}: extUrl builds the address from the /ext/ prefix"
        );
        lines
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != at)
            .map(|(_, l)| *l)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn js_imports_resolve_in_asset_table() {
        let mut checked = 0;
        for asset in ASSETS.iter().filter(|a| a.path.ends_with(".js")) {
            let body = if asset.path == LOADER {
                without_loader_import(asset.body)
            } else {
                asset.body.to_string()
            };
            checked += check_imports(asset.path, &body, |target| find(target).is_some())
                .unwrap_or_else(|e| panic!("{}: {e}", asset.path));
        }
        assert!(checked >= 3, "import scan found only {checked} imports");
    }

    #[test]
    fn the_loader_is_the_only_module_with_a_dynamic_import() {
        // `scan_imports` rejects a dynamic import on any code line, so a module that passes has none.
        for asset in ASSETS
            .iter()
            .filter(|a| a.path.ends_with(".js") && a.path != LOADER)
        {
            assert!(
                scan_imports(asset.body).is_ok(),
                "{} may not import dynamically",
                asset.path
            );
        }
        let loader = find(LOADER).expect("the loader is an asset");
        assert!(
            scan_imports(loader.body).is_err(),
            "the strict scan must still refuse the loader as it is: the exception is the test's"
        );
        assert_eq!(loader.body.matches("import(").count(), 1);
    }

    #[test]
    fn the_loader_exception_is_tight() {
        let ok = "import { a } from \"./a.js\";\nconst EXT_PREFIX = \"/ext/\";\nif (!/^mdma-[a-z0-9-]+$/.test(pkg) || !/^[A-Za-z0-9]+$/.test(tag) || !/^[A-Za-z0-9_-]+\\.js$/.test(module)) {\nreturn EXT_PREFIX + pkg + \"/\" + tag + \"/\" + module;\nconst url = extUrl(pkg, tag, module);\nreturn import(url);";
        assert!(std::panic::catch_unwind(|| without_loader_import(ok)).is_ok());
        for bad in [
            ok.replace("return import(url);", "return import(\"/ext/x.js\");"),
            ok.replace("return import(url);", "return import(other);"),
            format!("{ok}\nconst m = import(url);"),
            format!("{ok}\nconst m = import\n(url);"),
            format!("{ok}\nconst m = import/**/(url);"),
            format!("{ok}\n// import this later"),
            ok.replace("\"/ext/\"", "\"/elsewhere/\""),
            ok.replace("!/^[A-Za-z0-9]+$/.test(tag) || ", ""),
        ] {
            assert!(
                std::panic::catch_unwind(|| without_loader_import(&bad)).is_err(),
                "should be refused: {bad}"
            );
        }
    }

    #[test]
    fn no_asset_makes_external_requests() {
        let shell = shell_html();
        let everything = ASSETS
            .iter()
            .map(|a| (a.path, a.body))
            .chain(std::iter::once(("app.html", shell.as_str())));
        // The two GitHub address prefixes js/cliLogic.js prints as text to copy and as links to
        // click; nothing is fetched from them. Spelled as the JS template has them.
        const CLI_LINK_PREFIXES: &[&str] = &[
            "https://raw.githubusercontent.com/${REPO}/",
            "https://github.com/${REPO}/releases",
        ];
        for (path, body) in everything {
            let allowed = if path == "js/cliLogic.js" {
                CLI_LINK_PREFIXES
            } else {
                &[]
            };
            assert!(
                !has_external_url(body, allowed),
                "{path} references an external URL"
            );
        }
    }

    #[test]
    fn size_budgets_hold() {
        use flate2::{write::GzEncoder, Compression};
        use std::io::Write;

        // (raw, gzipped) bytes of the assets with this extension; each file is gzipped on its
        // own, as the server does.
        let sizes = |ext: &str| {
            ASSETS
                .iter()
                .filter(|a| a.path.ends_with(ext))
                .fold((0, 0), |(raw, gz), a| {
                    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
                    enc.write_all(a.body.as_bytes()).unwrap();
                    (raw + a.body.len(), gz + enc.finish().unwrap().len())
                })
        };
        let (css_raw, css_gz) = sizes(".css");
        let (js_raw, js_gz) = sizes(".js");
        println!("asset sizes: css {css_raw} B raw / {css_gz} B gzipped, js {js_raw} B raw / {js_gz} B gzipped");
        assert!(
            css_gz <= CSS_BUDGET_GZ,
            "css is {css_gz} B gzipped, budget {CSS_BUDGET_GZ} B"
        );
        assert!(
            js_gz <= JS_BUDGET_GZ,
            "js is {js_gz} B gzipped, budget {JS_BUDGET_GZ} B"
        );
    }

    #[test]
    fn content_types_match_extensions() {
        for a in ASSETS {
            let want = if a.path.ends_with(".css") {
                CSS
            } else if a.path.ends_with(".js") {
                JS
            } else {
                panic!("{}: no content type known for this extension", a.path)
            };
            assert_eq!(a.content_type, want, "{}", a.path);
        }
    }

    #[test]
    fn theme_script_precedes_stylesheet_and_defaults_to_dark() {
        let html = shell_html();
        let script = html.find("mdma-theme").expect("theme script");
        let css = html.find("app.css").expect("stylesheet link");
        assert!(script < css, "theme must be applied before first paint");
        assert!(html.contains("=== \"light\"") || html.contains("===\"light\""));
        assert!(!html.contains("prefers-color-scheme"));
    }

    #[tokio::test]
    async fn serves_every_asset_with_immutable_cache_and_content_type() {
        for a in ASSETS {
            let res = get_path(&format!("/static/{}/{}", *ASSET_TAG, a.path)).await;
            assert_eq!(res.status(), StatusCode::OK, "{}", a.path);
            assert_eq!(
                header_of(&res, header::CACHE_CONTROL),
                "public, max-age=31536000, immutable",
                "{}",
                a.path
            );
            assert_eq!(header_of(&res, header::CONTENT_TYPE), a.content_type);
            assert_eq!(body_string(res).await, a.body, "{}", a.path);
        }
    }

    #[tokio::test]
    async fn wrong_tag_is_404() {
        let res = get_path("/static/00000000/app.css").await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert_ne!(
            header_of(&res, header::CACHE_CONTROL),
            IMMUTABLE,
            "a 404 must never be cached as immutable"
        );
    }

    #[tokio::test]
    async fn unknown_asset_under_current_tag_is_404() {
        let res = get_path(&format!("/static/{}/js/nope.js", *ASSET_TAG)).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        let res = get_path(&format!("/static/{}/../Cargo.toml", *ASSET_TAG)).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn shell_is_html_and_never_cached() {
        let res = get_path("/").await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(header_of(&res, header::CACHE_CONTROL), "no-cache");
        assert!(header_of(&res, header::CONTENT_TYPE).starts_with("text/html"));
        let body = body_string(res).await;
        assert!(body.contains(&format!("/static/{}/js/app.js", *ASSET_TAG)));
    }

    #[tokio::test]
    async fn assets_are_gzipped_when_asked() {
        let res = get_with_encoding(&format!("/static/{}/app.css", *ASSET_TAG), Some("gzip")).await;
        assert_eq!(header_of(&res, header::CONTENT_ENCODING), "gzip");
    }
}
