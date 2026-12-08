//! Console extensions (ADR-049): the manifest a plugin ships, the one validator for an extension
//! directory, the in-memory snapshot the console serves from, and the static checks on JS that the
//! console's own assets share.

mod load;
mod manifest;
mod names;
mod scan;
mod tag;

pub use load::{
    load, load_as, validate, validate_dir, validate_source_dir, Broken, Extension, Problem,
    MANIFEST_FILE, MAX_BYTES,
};
pub use manifest::{
    is_module_name, BadId, BadModuleName, Contribution, HostApi, Id, Manifest, ManifestError,
    ModuleName, Mount, PollSeconds, SettingsSection, MAX_TITLE_CHARS,
};
pub use names::{is_pkg_name, BadPkgName, PkgName, Tag};
pub use scan::{
    check_imports, has_external_url, resolve, scan_imports, ImportProblem, ScanError, SVG_NS,
};
pub use tag::{fnv1a, tag_of, FNV_OFFSET};
