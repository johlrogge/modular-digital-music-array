//! Recorder profiles, reading a recorder's card, and joining its split takes into recordings
//! (ADR-039 §2.3, §6.4, §8.1).
//!
//! No USB code: a card is a directory the caller has mounted, read-only. This slice only lists:
//! [`list_card`] reads the chunk headers of every take and [`group_chains`] says which files are
//! one recording. Nothing here writes to the card or copies from it.

pub mod card;
pub mod chains;
pub mod plan;
pub mod profile;
pub mod riff;
/// The recorder's clock now lives in `recordings_facts`, which the recorded facts need too;
/// re-exported so the paths of this crate's callers are unchanged.
pub use recordings_facts::time;

pub use card::{list_card, scan_card, CardFile, CardListing, CardScan, Unreadable};
pub use chains::{group_chains, Chain};
pub use plan::{
    decide_parts, plan_import, select_recording, select_restore, space_needed, Assignment, Hidden,
    ImportPlan, KnownTake, PartAction, PartsDecision, PlanMode, PlannedChain, PlannedPart,
    SkippedChain, TakeKey, TakeNotOnCard,
};
pub use profile::{
    ChainRules, InvalidTakeName, RecorderProfile, Sequence, TakeName, UnknownProfile,
};
pub use riff::{parse_wav, ChunkId, RiffError, StreamFormat, WavInfo};
pub use time::RecorderTime;
