//! Finding the audio under a folder, hashing it, asking a node what it already has, and
//! planning what an import would do (ADR-046). No terminal code: callers (`mdma upload
//! --dry-run`, the node's USB import) say what they like of the progress and the plan.
//!
//! The steps are: [`scan_folder`] (the walk), [`hash_all`] (parallel, with a [`HashCache`],
//! a progress callback and a cancel flag), [`ask_known`] (batched `KnownFiles` through a
//! closure that performs one batch), and [`plan`] with its [`Summary`].

mod cache;
mod hash;
mod known;
mod plan;
mod scan;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
mod words;

pub use cache::{CacheError, CacheProblem, FsUuid, FsUuidError, HashCache, KeyScheme};
pub use hash::{
    hash_all, hash_file, hash_file_cancellable, hash_file_strict, hash_handle_cancellable,
    open_strict, FileHash, HashFailure, HashProgress, Hashed, Hashes,
};
pub use known::{ask_known, PlanError, RequestError};
pub use plan::{plan, Outcome, Planned, Summary, Tally};
pub use scan::{
    scan_folder, scan_single_file, Label, LabelError, Links, Scan, ScanFile, MAX_LABEL_LEN,
};
pub use words::{screen_summary_lines, summary_lines, tracks_text, Audience};
