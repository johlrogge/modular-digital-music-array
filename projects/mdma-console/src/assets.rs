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

// Every embedded asset: all of `static/`, listed by build.rs. Scripts are the esbuild output (a `.ts`
// source is published as `.js`); a test checks that nothing on disk is missing (ADR-068 section 1).
include!(concat!(env!("OUT_DIR"), "/assets_gen.rs"));

// The same walk and publishing rule build.rs used to make the table; the tests check the table against it.
#[cfg(test)]
#[path = "static_paths.rs"]
mod static_paths;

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
    // Raised 15 to 16 KiB with the player bar's one control set laid out by width (#298, #299, #300) and the editor's loop and selection spans (#250); measured 15365 B
    const CSS_BUDGET_GZ: usize = 16 * 1024;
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
    // Raised 248 to 254 KiB with the export level, streamed uploads, hot cues by hand, the Saving rows, the row focus fix and the editor's keymap, colour legend and profile picker, merged together; measured 259547 B
    // Lowered 254 to 147 KiB: JS is now emitted by esbuild per file (most comments dropped, ADR-068 S0); measured 149759 B
    // Raised 147 to 148 KiB with the editor's drag-to-scrub, wheel scrolling and cue markers in the overview; measured 150737 B
    // Raised 148 to 149 KiB with the per-band height curves, the silence floor and the stacked overview; measured 151730 B
    // Raised 148 to 149 KiB with the editor's d prefix (dd, dm, dA to dH); measured 151701 B
    // Raised 149 to 152 KiB with utsikt (the view layer, ADR-068 S1) and Settings > Speakers on it; measured 154850 B
    // Raised 152 to 153 KiB with utsikt v0.7.0 (the overlay stack, ADR-068); measured 156558 B
    // Raised 153 to 155 KiB with Settings > Updates on utsikt (#261: updates.js out, updates.ts and listViews.ts in); measured 157969 B
    // Raised 155 to 156 KiB with Settings > About on utsikt (#263) merged with Command line (#266); measured 159140 B
    // Raised 156 to 157 KiB with Settings > Key notation on utsikt (#264: keyNotation.ts, segmentedView in listViews.ts) merged in; measured 159858 B, 159765 B with About and Command line on reportFault
    // Raised 157 to 158 KiB with Settings > Advanced on utsikt (#270: advanced.ts, glyph in listViews.ts) merged with Rekordbox (#267); measured 161004 B
    // Settings > Bandcamp on utsikt (#268: bandcamp.js out, bandcamp.ts in) with utsikt v0.9.0 merged in: measured 161721 B, so 158 KiB holds
    // Raised 158 to 159 KiB with utsikt v0.10.0 (on/off attributes as words; disabled on text and file inputs) and disabledWhen in listViews.ts; measured 161924 B
    // Raised 159 to 160 KiB with Settings > Add music on utsikt (#269: addmusic.js out, addmusic.ts in); measured 162972 B
    // Raised 160 to 161 KiB with utsikt v0.11.0 and the confirm on the overlay stack (#271: overlays.ts); measured 164394 B
    // Menus on the overlay stack (#272: openMenu's DOM, placement and outside click out of core.js, into overlays.ts and CSS anchor positioning): measured 164470 B, so 161 KiB holds
    // Raised 161 to 162 KiB with the menu following a redrawn opener and a confirm taking an open menu's place (#272: anchorIn in lists.js, the moved action and the page watch in overlays.ts; nothing removed from core.js); measured 164942 B
    // Raised 162 to 164 KiB with utsikt v0.12.0 and the Bin on utsikt (#273: bin.js, binView.js and recordings.js's bin rows out, bin.ts and sleeve in listViews.ts in); measured 167402 B
    // Raised 164 to 165 KiB with utsikt v0.15.0 (focusable rows, pointer events and capture, watch from one ResizeObserver and one IntersectionObserver); measured 168241 B
    // Raised 165 to 168 KiB with the shared track row on utsikt (#274 S1: trackRow.ts, rowKeyAction in lists.js); measured 171396 B.
    // trackRow.js is in the table but no page imports it yet, so no page loads it until Up next moves onto it
    // Raised 168 to 173 KiB with Up next's panel on utsikt (#274 S1: upNext.ts, trackRow.ts's swipe; no drag yet); measured 176805 B
    // Raised 173 to 174 KiB with utsikt v0.17.0 (drag to reorder: the gesture overlay, autoscroll); measured 177506 B
    // Raised 174 to 175 KiB with drag to reorder in Up next's panel (#274 S1: the handle, dropAt, autoscroll); measured 178454 B
    // Raised 175 to 176 KiB with utsikt v0.18.0's swipe recipe in Up next's panel (#274 S1: the list hears the press, a row takes the finger past the slop); measured 179405 B
    // Raised 176 to 177 KiB with utsikt v0.21.0 (memo, state-driven focus, and windowed.ts, which install copies and no page imports yet); measured 180337 B
    // Up next's rows on utsikt's memo, their heights read as a drag begins, and its sync without a pass over the queue (#274): measured 181169 B, so 177 KiB holds
    // Raised 177 to 178 KiB with Up next's review fixes (#274: a per-row last flag for the moves, a drag reading its rows again after a sync, a resize or an unfinished read); measured 181298 B
    // Raised 178 to 179 KiB with the queue view on utsikt (#274 S2.1: columnHead.ts, queueView in upNext.ts; queue.js's DOM rows, filter bar and Now playing out) and utsikt v0.22.0; measured 182625 B
    // Raised 179 to 180 KiB with Up next's focus from the state (#274 S2.2: row-step, rowStepAction, the focus ask and the paging step); measured 183586 B
    // Raised 180 to 183 KiB with the one track list model (#274 S3.1, ADR-072: trackListView.ts out of upNext.ts, Recently played on utsikt in recentlyPlayed.ts, rowWorld.js, trackRow.ts's unavailable lines, end cell and place in the list); measured 186846 B
    // Raised 183 to 184 KiB with windowed track lists (#274 S3.2, ADR-072: windowOf, the keys worked out as far as drawn, page steps, the panel's list as its own scroller) and utsikt v0.25.0; measured 187577 B
    // Raised 184 to 185 KiB with the library's Tracks tab on utsikt (#274 S3.3: libraryTracks.ts, the sorted header in columnHead.ts, the narrowing's filters and reason in trackListView.ts, libraryNote, sorted again on a changed sort key); measured 189224 B
    // Raised 185 to 187 KiB with Marked, the album, artist and playlist pages on utsikt (#274 S3.4: rowPane.ts narrowedRows, pageKind, notes with a link; the library's Tracks tab on the same pane, one sort, retry advice in errors.js); measured 190970 B
    // Raised 187 to 188 KiB with utsikt v0.26.0 (#274: the page's one frame queue, ui/frame.ts and pageFrames.ts, the renderer's write-back of acted elements and its draw-change tracking); measured 191911 B
    // The workbench's preview deck (#274 S4.1: the timeline out of the rows, one deck per workbench): measured 192347 B, so 188 KiB holds
    // Raised 188 to 190 KiB with the workbench's library pane on utsikt (#274 S4.2: workbenchRows.ts, preview rows and the row tool in the list model, rowPane.ts's fetch, relative and filters note), while trackList.js stays for the playlist pane until S4.4; measured 193605 B
    // The S4.3 playlist pane on utsikt (#274: the insertion marker, Remove, focus after an edit): measured 194313 B, so 190 KiB held
    // Lowered 190 to 182 KiB with the old DOM lists deleted (#274 S4.4: trackList.js, pointer.js, lists.js's rows and rowNav out; the bare page's keys through rowWorld.js's list registry); measured 186162 B
    // Raised 182 to 184 KiB with Home on utsikt (#262 S5.1: home.ts, cards and tiles as listViews.ts views); the DOM cards stay in lists.js until S5.2; measured 188173 B
    // Raised 184 to 187 KiB with the library grids, the bulk bar, the artist's album grid and the rail on utsikt (#262 S5.2: library.ts, rowsAbove.ts, rail.ts, one card model; the DOM cards deleted); measured 191128 B
    // Raised 187 to 189 KiB with the narrowing bar as an utsikt root (#262 S5.3a: narrowBar.ts; the bar's DOM out of narrow.js); measured 192848 B
    // Raised 189 to 191 KiB with the filters sheet as an utsikt root (#262 S5.3b: filtersSheet.ts on the overlay layer; #fsheet's markup and painting out); measured 195503 B
    // Raised 191 to 192 KiB with utsikt v0.28.0-v0.30.0 (canvas paint, owns, aria-current, search and number fields; #262); measured 195956 B
    // Raised 192 to 194 KiB with the collection heads and Marked as utsikt roots (#262 S5.4: collectionHead.ts, marked.ts; collectionHeader and playlist.js's header DOM out); measured 197866 B
    // Raised 194 to 195 KiB with Find duplicates as an utsikt root (#262 S5.5: manage.ts; confirmIrreversible out) on top of the plugin nav (S5.7); measured 198968 B
    // Raised 195 to 198 KiB with the router, toast, askText and page heads as roots (#262 S5.8: core.js 1054 to 754 lines); measured 202457 B
    // Raised 198 to 200 KiB with the workbench frame, the deck's head and the overview strip on utsikt's canvas paint (#262 S5.9: workbenchFrame.ts, overviewStrip.ts); measured 204586 B
    // Raised 200 to 202 KiB with how lossless files are stored on Add music (#290, ADR-074: losslessStorage.ts as a root of its own); measured 205848 B
    // Raised 202 to 203 KiB with the Recordings page as utsikt roots (#262 S5.6: recordings.ts; recordings.js, domPage.js and art() deleted) and #237's console Play and listen-along chain; measured 207602 B
    // Raised 203 to 204 KiB with listen-along preloading the next track (#295: gaplessChain.js follow/join, listenLogic nextOf) and the console naming recordings from the row; measured 208536 B
    // Raised 204 to 207 KiB with the editor's selection and loops (#250 L1-J: v selects, mm and ma-mh save a loop, spans in both views, the pinch zoom, wheel.js); measured 210984 B
    // Raised 207 to 208 KiB with the editor's zoomed view as an utsikt root (#262 S2a: zoomedView.ts; editorView.js and holdStrip deleted; waveformRoot.ts shared with the strip); measured 212732 B
    // Raised 208 to 211 KiB with the deck's timeline as an utsikt root (#262 S2b: timeline.ts, waveformParts.ts; the deck's head watches its height); measured 215139 B
    // Raised 211 to 213 KiB with the beat grid editor as an utsikt App (#262 S2c: editorApp.ts, editorShell.ts; editor.js and overview.js's picker, legend and row deleted; the strip's marks action); measured 217396 B
    // Raised 213 to 215 KiB with one transport keymap for the deck and the editor (#250 F4: transportKeys.js; hot cue slots are capitals, pins lettered A-H); measured 219239 B
    // Raised 215 to 216 KiB with making rekordbox's cues yours in the editor (#250 C4 S3: y adopts, Y reverts, the cue owner readout); measured 220500 B
    // Raised 216 to 218 KiB with your own phrase starts in the editor (#305 S1: p+letter, dp, > and <, tints by type); measured 222659 B
    const JS_BUDGET_GZ: usize = 218 * 1024; // a tripwire against unintended growth of what goes over the wire for every view; when a feature needs the room, raise it on purpose to the measured size rounded up to a whole KiB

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

    use super::static_paths::{published, source_files};

    /// Every source under `static/`, as `/`-separated paths relative to it.
    fn static_files() -> BTreeSet<String> {
        source_files(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("static"))
    }

    #[test]
    fn every_static_file_has_an_emitted_entry() {
        let on_disk: BTreeSet<String> = static_files().iter().map(|s| published(s)).collect();
        let embedded: BTreeSet<String> = ASSETS.iter().map(|a| a.path.to_string()).collect();
        assert_eq!(
            on_disk, embedded,
            "static/ (.ts published as .js) and the generated ASSETS table must list the same files"
        );
        assert!(
            embedded.iter().any(|p| p.starts_with("js/")),
            "the scripts are in the table"
        );
    }

    #[tokio::test]
    async fn a_typescript_source_is_served_as_javascript() {
        let sources: Vec<String> = static_files()
            .into_iter()
            .filter(|s| s.ends_with(".ts"))
            .collect();
        assert!(!sources.is_empty(), "expected at least one .ts source");
        for source in sources {
            let path = published(&source);
            assert!(
                find(&source).is_none(),
                "{source} must not be published under its source name"
            );
            let res = get_path(&format!("/static/{}/{path}", *ASSET_TAG)).await;
            assert_eq!(res.status(), StatusCode::OK, "{path}");
            assert_eq!(header_of(&res, header::CONTENT_TYPE), JS, "{path}");
            let body = body_string(res).await;
            let on_disk = std::fs::read_to_string(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("static")
                    .join(&source),
            )
            .unwrap();
            assert_ne!(body, on_disk, "{path} is the emitted JS, not the source");
            let ts_only = ["\ninterface ", "\nexport type ", "\nexport interface "];
            assert!(
                !ts_only.iter().any(|t| body.contains(t)),
                "{path} still has TypeScript syntax"
            );
        }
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
        // (tests-js/extensions.test.js, "extUrl") runs them. The text is esbuild's printing of
        // extensions.js, so these pins depend on the esbuild version, which the flake lock pins.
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

    /// The scan must see every import esbuild printed, including the clauses it splits over lines: the
    /// number it finds equals the number of import statements, counted by their line shapes.
    #[test]
    fn the_scan_sees_every_import_in_the_emitted_modules() {
        let mut split = 0;
        for asset in ASSETS.iter().filter(|a| a.path.ends_with(".js")) {
            let body = if asset.path == LOADER {
                without_loader_import(asset.body)
            } else {
                asset.body.to_string()
            };
            let statements = body
                .lines()
                .filter(|l| {
                    (l.starts_with("import ") && l.ends_with(';')) || l.starts_with("} from \"")
                })
                .count();
            split += body.lines().filter(|l| l.starts_with("} from \"")).count();
            let found = scan_imports(&body)
                .unwrap_or_else(|e| panic!("{}: {e}", asset.path))
                .len();
            assert_eq!(found, statements, "{}", asset.path);
        }
        assert!(split > 0, "expected some imports split over lines");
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
