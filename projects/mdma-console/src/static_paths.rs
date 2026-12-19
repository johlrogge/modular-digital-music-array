//! Which files under `static/` are sources, and the path each is published under.
//!
//! One definition, included by `build.rs` (which builds the asset table from it) and by the tests in
//! `assets.rs` (which check the table against the disk): `#[path = "..."] mod static_paths;`.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// The path a source is published under: a `.ts` source is served as `.js`.
pub fn published(rel: &str) -> String {
    match rel.strip_suffix(".ts") {
        Some(stem) => format!("{stem}.js"),
        None => rel.to_string(),
    }
}

/// Every source under `root`, as `/`-separated paths relative to it. Names starting with `.` are not
/// sources, whether file or directory: `.DS_Store`, editor swap files and lock links (`.#x.ts`).
pub fn source_files(root: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    collect(root, root, &mut out);
    out
}

fn collect(root: &Path, dir: &Path, out: &mut BTreeSet<String>) {
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("reading {}: {e}", dir.display())) {
        let entry = entry.unwrap();
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, out);
        } else {
            let rel = path.strip_prefix(root).unwrap();
            out.insert(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}
