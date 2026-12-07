//! Load an extension directory into an in-memory snapshot, or say why it is broken.
//!
//! This is the one validator (ADR-049 section 5). An extension that fails is never partly loaded,
//! and the console never serves from the file system: it serves the snapshot.

use crate::manifest::{is_module_name, Manifest, ManifestError};
use crate::names::{PkgName, Tag};
use crate::scan::{check_imports, has_external_url};
use std::collections::BTreeMap;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// The manifest's file name.
pub const MANIFEST_FILE: &str = "extension.json";

/// Raw bytes allowed per extension, all files together.
pub const MAX_BYTES: usize = 256 * 1024;

/// What is wrong with an extension.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Problem {
    #[error("the package name {0:?} does not match mdma-[a-z0-9-]+")]
    BadPackageName(String),
    #[error("cannot read the extension: {0}")]
    Unreadable(String),
    #[error("the extension directory is a symlink")]
    SymlinkedDirectory,
    #[error("{0:?} is not a regular file")]
    NotRegularFile(String),
    #[error("{0:?} is not an allowed file name")]
    BadFileName(String),
    #[error("the extension is larger than {MAX_BYTES} bytes")]
    TooLarge,
    #[error("{0:?} is not valid UTF-8")]
    NotUtf8(String),
    #[error("{MANIFEST_FILE} is missing")]
    MissingManifest,
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("the module {0:?} named by the manifest is missing")]
    ModuleMissing(String),
    #[error("{file}: {reason}")]
    BadImport { file: String, reason: String },
    #[error("{0} references an external URL")]
    ExternalUrl(String),
}

/// An extension that cannot be used, and why. `pkg` is the name as given: when the problem is
/// [`Problem::BadPackageName`] it is not a valid [`PkgName`], which is why it stays a string.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{pkg}: {problem}")]
pub struct Broken {
    pub pkg: String,
    pub problem: Problem,
}

/// A valid extension, held in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extension {
    pub pkg: PkgName,
    pub manifest: Manifest,
    /// Every file of the extension, the manifest included, by name.
    pub files: BTreeMap<String, Vec<u8>>,
    /// Content tag of the snapshot (names, lengths and bytes).
    pub tag: Tag,
}

/// Load the extension in `dir`; the package is the directory's name.
pub fn load(dir: &Path) -> Result<Extension, Broken> {
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    match PkgName::try_from(name.as_str()) {
        Ok(pkg) => load_as(&pkg, dir),
        Err(_) => Err(Broken {
            problem: Problem::BadPackageName(name.clone()),
            pkg: name,
        }),
    }
}

/// Validate the extension in `dir` as package `pkg` (a plugin's own `console/` directory is not
/// named after its package).
pub fn validate(pkg: &PkgName, dir: &Path) -> Result<(), Broken> {
    load_as(pkg, dir).map(|_| ())
}

/// [`validate`] for a plugin's own `#[test]`: `pkg` is the package's name as a string, e.g.
/// `validate_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("console"), "mdma-usb")`, and
/// `.unwrap()` prints the reason when the directory is broken.
pub fn validate_dir(dir: &Path, pkg: &str) -> Result<(), Broken> {
    match PkgName::try_from(pkg) {
        Ok(pkg) => validate(&pkg, dir),
        Err(_) => Err(Broken {
            pkg: pkg.to_string(),
            problem: Problem::BadPackageName(pkg.to_string()),
        }),
    }
}

/// [`validate_dir`] for a plugin's own source directory (`projects/<pkg>/console/`), which holds
/// more than the package ships (`tests/`, notes). It reads exactly what the package selects
/// (`scripts/package/lib-srcpkg.sh`, `console_extension_files`): the regular files of the
/// directory itself named `extension.json` or `*.js`, ignoring every subdirectory and every other
/// file. What is selected must pass as strictly as an installed extension: a name the loader
/// refuses (`a.b.js`) or a symlink named `*.js` fails, and the same checks run on the snapshot.
pub fn validate_source_dir(dir: &Path, pkg: &str) -> Result<(), Broken> {
    let Ok(name) = PkgName::try_from(pkg) else {
        return Err(Broken {
            pkg: pkg.to_string(),
            problem: Problem::BadPackageName(pkg.to_string()),
        });
    };
    let broken = |problem| Broken {
        pkg: name.to_string(),
        problem,
    };
    let files = read_files(dir, Selection::Shipped).map_err(broken)?;
    check(&files).map(|_| ()).map_err(broken)
}

/// Load the extension in `dir` as package `pkg`.
pub fn load_as(pkg: &PkgName, dir: &Path) -> Result<Extension, Broken> {
    let broken = |problem| Broken {
        pkg: pkg.to_string(),
        problem,
    };
    let files = read_files(dir, Selection::Everything).map_err(broken)?;
    let manifest = check(&files).map_err(broken)?;
    let tag = Tag::of_snapshot(&files);
    Ok(Extension {
        pkg: pkg.clone(),
        manifest,
        files,
        tag,
    })
}

/// Which files of a directory are read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Selection {
    /// Every entry is part of the extension, so anything else in the directory breaks it (an
    /// installed extension).
    Everything,
    /// What the package would install from a source directory: regular files named
    /// `extension.json` or `*.js`; the rest of the directory is not the extension's.
    Shipped,
}

fn read_files(dir: &Path, selection: Selection) -> Result<BTreeMap<String, Vec<u8>>, Problem> {
    let unreadable = |e: std::io::Error| Problem::Unreadable(e.to_string());
    // The directory itself is not followed either.
    if std::fs::symlink_metadata(dir)
        .map_err(unreadable)?
        .file_type()
        .is_symlink()
    {
        return Err(Problem::SymlinkedDirectory);
    }
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(unreadable)? {
        let entry = entry.map_err(unreadable)?;
        let name = entry.file_name();
        match name.to_str() {
            Some(name) => names.push(name.to_string()),
            // (a name that is no text is not one the package selects either)
            None if selection == Selection::Shipped => {}
            None => return Err(Problem::BadFileName(name.to_string_lossy().into_owned())),
        }
    }
    names.sort();

    let mut files = BTreeMap::new();
    let mut total = 0usize;
    for name in names {
        if selection == Selection::Shipped && name != MANIFEST_FILE && !name.ends_with(".js") {
            continue;
        }
        let path = dir.join(&name);
        // symlink_metadata: a symlink is never followed, whatever it points at.
        let meta = std::fs::symlink_metadata(&path).map_err(unreadable)?;
        // (`find -type f` skips a directory, or a device, that is named like a module)
        if selection == Selection::Shipped && !meta.is_file() && !meta.file_type().is_symlink() {
            continue;
        }
        if !meta.is_file() {
            return Err(Problem::NotRegularFile(name));
        }
        if name != MANIFEST_FILE && !is_module_name(&name) {
            return Err(Problem::BadFileName(name));
        }
        let declared = usize::try_from(meta.len()).unwrap_or(usize::MAX);
        if total.saturating_add(declared) > MAX_BYTES {
            return Err(Problem::TooLarge);
        }
        // O_NOFOLLOW again at open: the file may have been swapped since the check above.
        // O_NONBLOCK: a swapped-in FIFO must fail the is_file check below, not hang the open.
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .map_err(unreadable)?;
        if !file.metadata().map_err(unreadable)?.is_file() {
            return Err(Problem::NotRegularFile(name));
        }
        let mut bytes = Vec::new();
        // At most one byte past what the cap leaves: enough to know the file grew since the check.
        file.take((MAX_BYTES - total) as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(unreadable)?;
        total += bytes.len();
        if total > MAX_BYTES {
            return Err(Problem::TooLarge);
        }
        files.insert(name, bytes);
    }
    Ok(files)
}

fn text<'a>(files: &'a BTreeMap<String, Vec<u8>>, name: &str) -> Result<&'a str, Problem> {
    std::str::from_utf8(&files[name]).map_err(|_| Problem::NotUtf8(name.to_string()))
}

/// The manifest, once the manifest and every module pass.
fn check(files: &BTreeMap<String, Vec<u8>>) -> Result<Manifest, Problem> {
    if !files.contains_key(MANIFEST_FILE) {
        return Err(Problem::MissingManifest);
    }
    let manifest = Manifest::parse(text(files, MANIFEST_FILE)?)?;
    if !files.contains_key(manifest.module.as_str()) {
        return Err(Problem::ModuleMissing(manifest.module.as_str().to_string()));
    }
    for name in files.keys().filter(|n| is_module_name(n)) {
        check_module(files, name)?;
    }
    Ok(manifest)
}

fn check_module(files: &BTreeMap<String, Vec<u8>>, name: &str) -> Result<(), Problem> {
    let js = text(files, name)?;
    check_imports(name, js, |target| {
        is_module_name(target) && files.contains_key(target)
    })
    .map_err(|e| Problem::BadImport {
        file: name.to_string(),
        reason: e.to_string(),
    })?;
    if has_external_url(js, &[]) {
        return Err(Problem::ExternalUrl(name.to_string()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::fs;

    const MANIFEST: &str = r#"{"host_api":1,"requires":["import"],"module":"main.js","contributes":[{"slot":"page","id":"p","title":"P"}]}"#;

    /// An extension directory named `mdma-test` holding `files`.
    fn ext_dir(files: &[(&str, &str)]) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("mdma-test");
        fs::create_dir(&dir).unwrap();
        for (name, body) in files {
            fs::write(dir.join(name), body).unwrap();
        }
        root
    }

    fn load_test(root: &tempfile::TempDir) -> Result<Extension, Broken> {
        load(&root.path().join("mdma-test"))
    }

    fn problem(root: &tempfile::TempDir) -> Problem {
        load_test(root).unwrap_err().problem
    }

    #[test]
    fn a_valid_extension_loads_into_a_snapshot() {
        let root = ext_dir(&[
            ("extension.json", MANIFEST),
            (
                "main.js",
                "import { a } from \"./a.js\";\nexport function init() {}",
            ),
            ("a.js", "export const a = 1;"),
        ]);
        let ext = load_test(&root).unwrap();
        assert_eq!(ext.pkg.as_str(), "mdma-test");
        assert_eq!(ext.manifest.module.as_str(), "main.js");
        assert_eq!(
            ext.files.keys().map(String::as_str).collect::<Vec<_>>(),
            ["a.js", "extension.json", "main.js"]
        );
        assert_eq!(ext.files["a.js"], b"export const a = 1;");
        assert_eq!(ext.tag.as_str().len(), 8);
    }

    #[test]
    fn tags_are_stable_and_follow_content() {
        let files = [
            ("extension.json", MANIFEST),
            ("main.js", "export const x = 1;"),
        ];
        let a = load_test(&ext_dir(&files)).unwrap().tag;
        let b = load_test(&ext_dir(&files)).unwrap().tag;
        assert_eq!(a, b);
        let changed = [
            ("extension.json", MANIFEST),
            ("main.js", "export const x = 2;"),
        ];
        assert_ne!(a, load_test(&ext_dir(&changed)).unwrap().tag);
    }

    #[test]
    fn the_package_name_must_match_mdma_star() {
        for pkg in ["usb", "mdma-", "mdma-Usb", "mdma_usb", "other-usb"] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path().join(pkg);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("extension.json"), MANIFEST).unwrap();
            fs::write(dir.join("main.js"), "").unwrap();
            assert_eq!(
                load(&dir).unwrap_err().problem,
                Problem::BadPackageName(pkg.to_string()),
                "{pkg}"
            );
        }
    }

    #[test]
    fn validate_checks_a_directory_not_named_after_its_package() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("console");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("extension.json"), MANIFEST).unwrap();
        fs::write(dir.join("main.js"), "").unwrap();
        assert!(validate(&PkgName::try_from("mdma-usb").unwrap(), &dir).is_ok());
        fs::write(dir.join("main.js"), "import(\"./x.js\");").unwrap();
        assert!(validate(&PkgName::try_from("mdma-usb").unwrap(), &dir).is_err());
    }

    #[test]
    fn validate_dir_takes_the_package_as_a_str_for_a_plugins_own_test() {
        let root = ext_dir(&[("extension.json", MANIFEST), ("main.js", "")]);
        let dir = root.path().join("mdma-test");
        assert_eq!(validate_dir(&dir, "mdma-usb"), Ok(()));
        fs::write(dir.join("main.js"), "fetch(\"https://x.org/\");").unwrap();
        assert_eq!(
            validate_dir(&dir, "mdma-usb").unwrap_err().problem,
            Problem::ExternalUrl("main.js".into())
        );
        let err = validate_dir(&dir, "usb").unwrap_err();
        assert_eq!(err.problem, Problem::BadPackageName("usb".into()));
    }

    #[test]
    fn a_source_directory_is_read_as_the_package_selects_and_no_more() {
        let root = ext_dir(&[
            ("extension.json", MANIFEST),
            ("main.js", "import \"./helper.js\";"),
            ("helper.js", "export const a = 1;"),
            // what the package leaves out: notes, other files, any directory and what is in it
            ("README.md", "# notes"),
            ("data.json", "{}"),
            ("notes \u{e9}.txt", ""),
        ]);
        let dir = root.path().join("mdma-test");
        fs::create_dir(dir.join("tests")).unwrap();
        fs::write(
            dir.join("tests").join("x.test.js"),
            "import \"../../x.js\";",
        )
        .unwrap();
        fs::create_dir(dir.join("looks-like-a.js")).unwrap();
        // where the strict loader refuses the same directory
        assert!(matches!(
            load(&dir).unwrap_err().problem,
            Problem::NotRegularFile(_) | Problem::BadFileName(_)
        ));
        assert_eq!(validate_source_dir(&dir, "mdma-usb"), Ok(()));
    }

    #[test]
    fn a_source_directory_is_checked_as_strictly_as_an_installed_one() {
        let source = |extra: &[(&str, &str)]| {
            let mut files = vec![("extension.json", MANIFEST), ("main.js", "")];
            files.extend_from_slice(extra);
            let root = ext_dir(&files);
            let dir = root.path().join("mdma-test");
            fs::create_dir(dir.join("tests")).unwrap();
            (root, dir)
        };
        // a name the loader refuses
        let (_root, dir) = source(&[("a.b.js", "")]);
        assert_eq!(
            validate_source_dir(&dir, "mdma-usb").unwrap_err().problem,
            Problem::BadFileName("a.b.js".into())
        );
        // a symlink named like a module
        let (_root, dir) = source(&[]);
        std::os::unix::fs::symlink(dir.join("main.js"), dir.join("alias.js")).unwrap();
        assert_eq!(
            validate_source_dir(&dir, "mdma-usb").unwrap_err().problem,
            Problem::NotRegularFile("alias.js".into())
        );
        // a symlinked manifest
        let (_root, dir) = source(&[]);
        fs::rename(dir.join("extension.json"), dir.join("real.txt")).unwrap();
        std::os::unix::fs::symlink(dir.join("real.txt"), dir.join("extension.json")).unwrap();
        assert_eq!(
            validate_source_dir(&dir, "mdma-usb").unwrap_err().problem,
            Problem::NotRegularFile("extension.json".into())
        );
        // the same checks on what is selected
        let (_root, dir) = source(&[("other.js", "x = \"http://example.com\";")]);
        assert_eq!(
            validate_source_dir(&dir, "mdma-usb").unwrap_err().problem,
            Problem::ExternalUrl("other.js".into())
        );
        let (_root, dir) = source(&[("other.js", "import \"./tests/x.js\";")]);
        assert!(matches!(
            validate_source_dir(&dir, "mdma-usb").unwrap_err().problem,
            Problem::BadImport { .. }
        ));
        // a source directory with no manifest, or a package name that is none
        let (_root, dir) = source(&[]);
        fs::remove_file(dir.join("extension.json")).unwrap();
        assert_eq!(
            validate_source_dir(&dir, "mdma-usb").unwrap_err().problem,
            Problem::MissingManifest
        );
        assert_eq!(
            validate_source_dir(&dir, "usb").unwrap_err().problem,
            Problem::BadPackageName("usb".into())
        );
    }

    #[test]
    fn a_missing_manifest_or_module_is_broken() {
        assert_eq!(
            problem(&ext_dir(&[("main.js", "")])),
            Problem::MissingManifest
        );
        assert_eq!(
            problem(&ext_dir(&[("extension.json", MANIFEST)])),
            Problem::ModuleMissing("main.js".into())
        );
    }

    #[test]
    fn a_bad_manifest_is_broken_with_its_reason() {
        let root = ext_dir(&[
            ("extension.json", r#"{"host_api":9,"module":"main.js"}"#),
            ("main.js", ""),
        ]);
        assert_eq!(
            problem(&root),
            Problem::Manifest(ManifestError::UnsupportedHostApi(9))
        );
    }

    #[test]
    fn an_import_outside_the_directory_is_broken() {
        for spec in [
            "../other.js",
            "./sub/x.js",
            "./missing.js",
            "./extension.json",
        ] {
            let root = ext_dir(&[
                ("extension.json", MANIFEST),
                ("main.js", &format!("import \"{spec}\";")),
            ]);
            assert!(
                matches!(problem(&root), Problem::BadImport { .. }),
                "{spec}"
            );
        }
    }

    #[test]
    fn a_non_relative_import_is_broken() {
        let root = ext_dir(&[
            ("extension.json", MANIFEST),
            ("main.js", "import \"/static/js/core.js\";"),
        ]);
        assert!(matches!(problem(&root), Problem::BadImport { .. }));
    }

    #[test]
    fn a_dynamic_import_is_broken() {
        let root = ext_dir(&[
            ("extension.json", MANIFEST),
            ("main.js", "const m = await import(\"./main.js\");"),
        ]);
        assert!(matches!(problem(&root), Problem::BadImport { .. }));
    }

    #[test]
    fn an_import_form_the_scan_cannot_follow_is_broken_not_skipped() {
        let root = ext_dir(&[
            ("extension.json", MANIFEST),
            ("main.js", "import{ a } from \"https-less\";"),
        ]);
        assert!(matches!(problem(&root), Problem::BadImport { .. }));
    }

    #[test]
    fn an_external_url_is_broken_but_the_svg_namespace_is_not() {
        let root = ext_dir(&[
            ("extension.json", MANIFEST),
            ("main.js", "fetch(\"https://example.com/x\");"),
        ]);
        assert_eq!(problem(&root), Problem::ExternalUrl("main.js".into()));
        let root = ext_dir(&[
            ("extension.json", MANIFEST),
            ("main.js", "const ns = \"http://www.w3.org/2000/svg\";"),
        ]);
        assert!(load_test(&root).is_ok());
    }

    #[test]
    fn every_module_is_checked_not_only_the_named_one() {
        let root = ext_dir(&[
            ("extension.json", MANIFEST),
            ("main.js", ""),
            ("other.js", "x = \"http://example.com\";"),
        ]);
        assert_eq!(problem(&root), Problem::ExternalUrl("other.js".into()));
    }

    #[test]
    fn a_symlink_is_broken_even_when_it_points_inside() {
        let root = ext_dir(&[("extension.json", MANIFEST), ("main.js", "")]);
        let dir = root.path().join("mdma-test");
        std::os::unix::fs::symlink(dir.join("main.js"), dir.join("alias.js")).unwrap();
        assert_eq!(problem(&root), Problem::NotRegularFile("alias.js".into()));
    }

    #[test]
    fn a_symlinked_extension_directory_is_refused() {
        let root = ext_dir(&[("extension.json", MANIFEST), ("main.js", "")]);
        let link = root.path().join("mdma-link");
        std::os::unix::fs::symlink(root.path().join("mdma-test"), &link).unwrap();
        assert_eq!(
            load(&link).unwrap_err().problem,
            Problem::SymlinkedDirectory
        );
    }

    #[test]
    fn a_subdirectory_is_broken() {
        let root = ext_dir(&[("extension.json", MANIFEST), ("main.js", "")]);
        fs::create_dir(root.path().join("mdma-test").join("sub")).unwrap();
        assert_eq!(problem(&root), Problem::NotRegularFile("sub".into()));
    }

    #[test]
    fn a_bad_file_name_is_broken() {
        for name in [
            "notes.txt",
            "my file.js",
            "a.b.js",
            "main.mjs",
            ".hidden.js",
        ] {
            let root = ext_dir(&[("extension.json", MANIFEST), ("main.js", ""), (name, "")]);
            assert_eq!(problem(&root), Problem::BadFileName(name.into()), "{name}");
        }
    }

    #[test]
    fn a_non_utf8_file_name_is_broken() {
        use std::os::unix::ffi::OsStrExt;
        let root = ext_dir(&[("extension.json", MANIFEST), ("main.js", "")]);
        let name = std::ffi::OsStr::from_bytes(b"bad\xff.js");
        fs::write(root.path().join("mdma-test").join(name), "").unwrap();
        assert!(matches!(problem(&root), Problem::BadFileName(_)));
    }

    #[test]
    fn a_non_utf8_module_or_manifest_is_broken() {
        let root = ext_dir(&[("extension.json", MANIFEST), ("main.js", "")]);
        let dir = root.path().join("mdma-test");
        fs::write(dir.join("main.js"), b"// \xff\xfe").unwrap();
        assert_eq!(problem(&root), Problem::NotUtf8("main.js".into()));
        fs::write(dir.join("main.js"), "").unwrap();
        fs::write(dir.join("extension.json"), b"\xff").unwrap();
        assert_eq!(problem(&root), Problem::NotUtf8("extension.json".into()));
    }

    #[test]
    fn an_oversize_extension_is_broken() {
        let big = "a".repeat(MAX_BYTES);
        let root = ext_dir(&[("extension.json", MANIFEST), ("main.js", &big)]);
        assert_eq!(problem(&root), Problem::TooLarge);
        // Several files that only together pass the cap.
        let half = format!("//{}", "a".repeat(MAX_BYTES / 2));
        let root = ext_dir(&[
            ("extension.json", MANIFEST),
            ("main.js", &half),
            ("b.js", &half),
        ]);
        assert_eq!(problem(&root), Problem::TooLarge);
    }

    #[test]
    fn an_extension_at_the_cap_is_fine() {
        let pad = MAX_BYTES - MANIFEST.len();
        let js = format!("//{}", "a".repeat(pad - 2));
        let root = ext_dir(&[("extension.json", MANIFEST), ("main.js", &js)]);
        assert!(load_test(&root).is_ok());
    }

    #[test]
    fn a_missing_directory_is_unreadable() {
        let root = tempfile::tempdir().unwrap();
        let err = load(&root.path().join("mdma-gone")).unwrap_err();
        assert!(matches!(err.problem, Problem::Unreadable(_)));
        assert_eq!(err.pkg, "mdma-gone");
    }
}
