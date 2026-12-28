// bases/beacon/src/provisioning/stage2_partition.rs
//! Stage 2: Partition NVMe drives
//!
//! The layout is the beacon's OS partitions (boot, root, var), then the data
//! partitions that the node profiles declare (ADR-071). This stage names no
//! data partition itself.
//!
//! Hard rule: provisioning must never destroy a data partition by accident.
//! Unless the user explicitly chose `ExistingDataPolicy::WipeAll`,
//! the partition table is written ONLY to a drive that has no partitions at
//! all. A drive that already has partitions is reconciled against the plan:
//! either it matches (nothing to do) or provisioning aborts. The on-disk table
//! is the truth; it is never rewritten or "corrected".
//!
//! `WipeAll` is the deliberate exception: the planned target drives are
//! repartitioned from scratch and every old signature is erased. Data found on
//! a drive that is NOT being repartitioned still aborts.

use crate::actions::{Action, ActionId, PlannedAction};
use crate::block_devices::{
    read_table, scan_nvme_drives, OnDiskPartition, OnDiskTable, ReadError, ScannedDrive,
};
use crate::error::Result;
use crate::provisioning::types::{
    ByteSize, CompletedPartitionedDrives, DataPartition, DataSize, DevicePath, DriveInfo,
    MountPoint, OsMount, Partition, PartitionPlan, PartitionSize, PartitionState,
    PartitionedDrives, ValidatedDrives, ValidatedHardware,
};
use crate::types::{
    DriveIdentity, DrivesFingerprint, ExistingDataPolicy, OtherDriveWipe, ValidationError,
};

/// Data partitions found on a drive where the plan does not expect them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ForeignData {
    pub device: String,
    pub labels: Vec<String>,
}

/// Why stage 2 refuses to continue. Every variant means: nothing was changed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LayoutError {
    #[error(
        "Cannot read the partition table of {device}: {reason}. Refusing to continue: \
         no data was changed, the data partitions were left untouched."
    )]
    Unreadable { device: String, reason: String },

    #[error(
        "Existing partition table on {device} is '{label}', not GPT, which is incompatible \
         with the planned layout. Refusing to continue: no data was changed, the data partitions \
         were left untouched."
    )]
    NotGpt { device: String, label: String },

    #[error(
        "Existing partition layout on {device} is incompatible with the current layout: \
         expected [{expected}], found [{found}]{hint}. Refusing to continue: no data was \
         changed, the data partitions were left untouched. To migrate an old unit, provision a \
         fresh disk with this version, then copy the data partitions over with rsync."
    )]
    Mismatch {
        device: String,
        expected: String,
        found: String,
        hint: String,
    },

    #[error(
        "Found data partition(s) [{labels}] on {other}, which is incompatible with the plan \
         for {device} (the NVMe drive order may have changed). Refusing to continue: no data \
         was changed, the data partitions were left untouched."
    )]
    DataOnOtherDrive {
        device: String,
        other: String,
        labels: String,
    },

    #[error(
        "Found partition(s) [{labels}] on {device} where the plan does not expect them. \
         Refusing to continue: no data was changed, the data partitions were left untouched. \
         Wiping the drive, which lists what it destroys, replaces them."
    )]
    UnexpectedData { device: String, labels: String },

    #[error(
        "{device} changed since its wipe was confirmed. Refusing to continue: no data was \
         changed, the data partitions were left untouched."
    )]
    WipeConfirmationStale { device: String },

    #[error(
        "{device} was confirmed to be wiped as a drive the plan does not use, but the plan uses \
         it. Refusing to continue: no data was changed, the data partitions were left untouched."
    )]
    WipeOfPlannedDrive { device: String },

    #[error(
        "{device} has no identity (sysfs names neither its WWID nor its serial), so a wipe \
         confirmation could not tell it from another drive. Refusing to continue: no data was \
         changed, the data partitions were left untouched."
    )]
    NoIdentity { device: String },

    #[error(
        "Wipe all was not bound to the drives the user saw. Refusing to continue: no data was \
         changed, the data partitions were left untouched."
    )]
    WipeAllUnconfirmed,

    #[error(
        "The drives changed since Wipe all was confirmed. Refusing to continue: no data was \
         changed, the data partitions were left untouched."
    )]
    WipeAllConfirmationStale,

    #[error(
        "Refusing to write the partition table of {device}: it now has partitions. \
         No data was changed; the data partitions were left untouched."
    )]
    ChangedSincePlanning { device: String },

    #[error(
        "{device} has no partition table but carries a signature ({signature}), so it is \
         not blank. Refusing to continue: no data was changed, the data partitions were left \
         untouched."
    )]
    Unrecognised { device: String, signature: String },

    #[error(
        "Refusing to write the partition table of {device}: some partitions already exist. \
         No data was changed."
    )]
    PartiallyExisting { device: String },
}

impl From<ReadError> for LayoutError {
    /// A failed read always aborts: it is never mistaken for an empty disk.
    fn from(e: ReadError) -> Self {
        LayoutError::Unreadable {
            device: e.device,
            reason: e.reason,
        }
    }
}

// ── Reconciling plan and disk (pure) ──────────────────────────────────────────

/// What stage 2 does to a drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReconcileAction {
    /// The drive has no partitions: write the planned table.
    CreateAll,
    /// The drive already has the expected layout: change nothing.
    UseExisting,
    /// The user explicitly chose `WipeAll`: destroy these existing partitions
    /// and write the planned table.
    WipeAndCreate { destroyed: Vec<OnDiskPartition> },
}

/// Data partitions found on drives where the plan does not expect them.
///
/// `expected` maps each planned drive to the partition labels planned for it. Every partition
/// whose name is not an OS label is data, whoever declared it (ADR-007 §8, Joakim, 1115).
pub(crate) fn unexpected_data(
    scanned: &[ScannedDrive],
    expected: &[(String, Vec<String>)],
) -> Vec<ForeignData> {
    scanned
        .iter()
        .filter_map(|drive| {
            let planned_here: &[String] = expected
                .iter()
                .find(|(device, _)| *device == drive.device)
                .map(|(_, labels)| labels.as_slice())
                .unwrap_or(&[]);
            // On a drive the plan does not use every partition is data, OS-named ones too
            // (Joakim, 1149); on a planned drive every one but an OS-named one (1115, 1135).
            let found = if planned_here.is_empty() {
                drive.table.all_data()
            } else {
                drive.table.protected()
            };
            let labels: Vec<String> = found
                .into_iter()
                .filter(|l| !planned_here.contains(l))
                .collect();
            (!labels.is_empty()).then(|| ForeignData {
                device: drive.device.clone(),
                labels,
            })
        })
        .collect()
}

/// Decide what to do with one drive. Never describes a write to a drive that
/// has partitions.
///
/// - data partitions where the plan does not expect them: error (also under
///   `WipeAll`; `foreign` must already exclude drives that are being wiped)
/// - no partitions on disk: `CreateAll`
/// - `WipeAll` and partitions on disk: `WipeAndCreate`, listing what is destroyed
/// - same labels, nodes and order as planned: `UseExisting`
/// - anything else: error (nothing is changed)
pub(crate) fn reconcile(
    device: &str,
    expected: &[PartitionState],
    on_disk: &OnDiskTable,
    foreign: &[ForeignData],
    policy: ExistingDataPolicy,
) -> std::result::Result<ReconcileAction, LayoutError> {
    if let Some(other) = foreign.first() {
        return Err(LayoutError::DataOnOtherDrive {
            device: device.to_string(),
            other: other.device.clone(),
            labels: other.labels.join(", "),
        });
    }

    if on_disk.is_blank() {
        return Ok(ReconcileAction::CreateAll);
    }

    if policy == ExistingDataPolicy::WipeAll {
        return Ok(ReconcileAction::WipeAndCreate {
            destroyed: on_disk.destroyed_by_wipe(device),
        });
    }

    let (label, partitions) = match on_disk {
        OnDiskTable::Table { label, partitions } => (label, partitions),
        OnDiskTable::Unrecognised { signature } => {
            return Err(LayoutError::Unrecognised {
                device: device.to_string(),
                signature: signature.clone(),
            })
        }
        // A table with no partitions is blank and returned `CreateAll` above.
        OnDiskTable::NoTable => unreachable!("blank table handled by the is_blank check"),
    };

    if label != "gpt" {
        return Err(LayoutError::NotGpt {
            device: device.to_string(),
            label: label.clone(),
        });
    }

    let expected_labels: Vec<String> = expected
        .iter()
        .map(|s| s.partition().label().as_str().to_string())
        .collect();
    let found_labels: Vec<String> = partitions
        .iter()
        .map(|p| p.name.clone().unwrap_or_else(|| "<unnamed>".to_string()))
        .collect();

    let labels_match = expected_labels == found_labels;
    let nodes_match = expected.len() == partitions.len()
        && expected
            .iter()
            .zip(partitions)
            .all(|(s, p)| s.partition().device.as_str() == p.node);

    if labels_match && nodes_match {
        return Ok(ReconcileAction::UseExisting);
    }

    let hint = if expected_labels.iter().any(|l| l == "boot")
        && !found_labels.iter().any(|l| l == "boot")
    {
        " (old layout without boot partition)"
    } else if labels_match {
        " (partition numbering differs)"
    } else {
        ""
    };

    Err(LayoutError::Mismatch {
        device: device.to_string(),
        expected: expected_labels.join(", "),
        found: found_labels.join(", "),
        hint: hint.to_string(),
    })
}

/// Reconcile one drive's planned partitions against what the scan found,
/// marking them `Exists` when the drive already has the layout.
fn reconcile_drive(
    device: &str,
    partitions: &mut [PartitionState],
    scanned: &[ScannedDrive],
    foreign: &[ForeignData],
    policy: ExistingDataPolicy,
) -> std::result::Result<(), LayoutError> {
    if partitions.is_empty() {
        // Nothing is planned for this drive, so it is never written.
        return Ok(());
    }

    let table = scanned
        .iter()
        .find(|d| d.device == device)
        .map(|d| &d.table)
        .ok_or_else(|| LayoutError::Unreadable {
            device: device.to_string(),
            reason: "drive was not found when scanning".to_string(),
        })?;

    match reconcile(device, partitions, table, foreign, policy)? {
        ReconcileAction::CreateAll => {
            tracing::info!("{} has no partitions, will create the full layout", device);
        }
        ReconcileAction::WipeAndCreate { destroyed } => {
            log_destroyed(device, &destroyed);
        }
        ReconcileAction::UseExisting => {
            tracing::info!(
                "{} already has the expected layout, leaving it as is",
                device
            );
            for state in partitions.iter_mut() {
                *state = PartitionState::Exists(state.partition().clone());
            }
        }
    }
    Ok(())
}

/// Log, loudly, everything a `WipeAll` is about to destroy on `device`.
fn log_destroyed(device: &str, destroyed: &[OnDiskPartition]) {
    tracing::warn!(
        "WIPE ALL requested by the user: {} will be repartitioned and ALL {} existing \
         partition(s) on it destroyed, data partitions included:",
        device,
        destroyed.len()
    );
    for partition in destroyed {
        tracing::warn!("  WILL DESTROY {}", partition.describe());
    }
}

/// The partitions that will be destroyed by writing a new table to a drive
/// whose table was just re-read. Empty for a blank drive. A drive that has
/// partitions is only writable under `WipeAll`; otherwise this refuses.
pub(crate) fn partitions_to_destroy(
    device: &str,
    current: &OnDiskTable,
    policy: ExistingDataPolicy,
) -> std::result::Result<Vec<OnDiskPartition>, LayoutError> {
    if current.is_blank() {
        return Ok(Vec::new());
    }
    if policy == ExistingDataPolicy::WipeAll {
        Ok(current.destroyed_by_wipe(device))
    } else {
        Err(LayoutError::ChangedSincePlanning {
            device: device.to_string(),
        })
    }
}

/// A table is written all-or-nothing: either every planned partition is new,
/// or the plan is inconsistent and we refuse. Returns the number of partitions
/// to create (0 when everything already exists).
pub(crate) fn count_to_create(
    device: &str,
    partitions: &[PartitionState],
) -> std::result::Result<usize, LayoutError> {
    let planned = partitions
        .iter()
        .filter(|p| matches!(p, PartitionState::Planned(_)))
        .count();
    if planned != 0 && planned != partitions.len() {
        return Err(LayoutError::PartiallyExisting {
            device: device.to_string(),
        });
    }
    Ok(planned)
}

/// Erase the filesystem and partition-table signatures of the old partitions
/// and the disk itself (`wipefs -a`). Only called after the user's explicit
/// `WipeAll`. Any failure aborts before a new table is written.
async fn wipe_signatures(device: &str, destroyed: &[OnDiskPartition]) -> Result<()> {
    let targets = destroyed
        .iter()
        .map(|p| p.node.as_str())
        .chain(std::iter::once(device));
    for target in targets {
        tracing::warn!("wipefs -a {}", target);
        let output = tokio::process::Command::new("wipefs")
            .args(["-a", target])
            .output()
            .await
            .map_err(|e| {
                crate::error::BeaconError::Provisioning(format!("Failed to run wipefs: {}", e))
            })?;
        if !output.status.success() {
            return Err(crate::error::BeaconError::Provisioning(format!(
                "wipefs -a {} failed: {}",
                target,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
    }
    Ok(())
}

/// What an NVMe drive currently holds, for the confirmation page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingDrive {
    pub device: String,
    /// Who the drive is, whatever its path (sysfs WWID and serial).
    pub identity: DriveIdentity,
    /// One description per partition (node, label, size).
    pub partitions: Vec<String>,
    /// What a wipe of it loses if the plan repartitions it: every partition but an OS-named
    /// one (ADR-007 §8, Joakim, 1115 and 1135).
    pub data: Vec<String>,
    /// What a wipe of it loses if the plan does not use it: every partition, OS-named ones
    /// included (Joakim, 1149).
    pub all_data: Vec<String>,
}

/// What one scanned drive holds, as the confirmation page shows it and as its fingerprint is
/// computed: by the page, and again by stage 2 right before a wipe. A drive without an
/// identity is refused: its fingerprint could not tell it from another drive.
pub(crate) fn describe_drive(
    drive: &ScannedDrive,
) -> std::result::Result<ExistingDrive, LayoutError> {
    let identity = drive
        .identity
        .clone()
        .ok_or_else(|| LayoutError::NoIdentity {
            device: drive.device.clone(),
        })?;
    Ok(ExistingDrive {
        device: drive.device.clone(),
        identity,
        partitions: drive
            .table
            .destroyed_by_wipe(&drive.device)
            .iter()
            .map(OnDiskPartition::describe)
            .collect(),
        data: drive.table.protected(),
        all_data: drive.table.all_data(),
    })
}

/// Read every NVMe drive and list those that have partitions. These are what
/// a `WipeAll` would destroy. Errors (unreadable table, a drive without identity) are
/// returned as text.
pub fn describe_existing_drives() -> std::result::Result<Vec<ExistingDrive>, String> {
    let scanned = scan_nvme_drives(&[]).map_err(|e| LayoutError::from(e).to_string())?;
    scanned
        .iter()
        .filter(|drive| !drive.table.is_blank())
        .map(|drive| describe_drive(drive).map_err(|e| e.to_string()))
        .collect()
}

/// The fingerprint of one drive's contents, as the page computed it for its own confirmation.
pub(crate) fn drive_fingerprint(
    drive: &ScannedDrive,
) -> std::result::Result<DrivesFingerprint, LayoutError> {
    Ok(drives_fingerprint(std::slice::from_ref(&describe_drive(
        drive,
    )?)))
}

/// A deterministic fingerprint of what the drives hold: each drive's path, its identity and
/// its partition descriptions (whole-disk signatures included), independent of the order they
/// were listed in. Stable within a beacon run; it is posted back with a wipe confirmation, so
/// a changed drive, or two drives that swapped paths, are noticed.
pub fn drives_fingerprint(drives: &[ExistingDrive]) -> DrivesFingerprint {
    use std::hash::{Hash, Hasher};

    let mut normalised: Vec<(&str, &DriveIdentity, Vec<&str>)> = drives
        .iter()
        .map(|d| {
            let mut partitions: Vec<&str> = d.partitions.iter().map(String::as_str).collect();
            partitions.sort_unstable();
            (d.device.as_str(), &d.identity, partitions)
        })
        .collect();
    normalised.sort_unstable_by(|a, b| (a.0, &a.2).cmp(&(b.0, &b.2)));

    // `DefaultHasher::new()` uses fixed keys, so this is deterministic.
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    normalised.hash(&mut hasher);
    DrivesFingerprint::of_hash(hasher.finish())
}

/// Devices and planned labels per drive of the plan.
fn expected_labels(plan: &PartitionPlan) -> Vec<(String, Vec<String>)> {
    let labels = |partitions: &[PartitionState]| -> Vec<String> {
        partitions
            .iter()
            .map(|s| s.partition().label().as_str().to_string())
            .collect()
    };
    match plan {
        PartitionPlan::SingleDrive { device, partitions } => {
            vec![(device.device.as_str().to_string(), labels(partitions))]
        }
        PartitionPlan::DualDrive {
            primary_device,
            primary_partitions,
            secondary_device,
            secondary_partitions,
        } => vec![
            (
                primary_device.device.as_str().to_string(),
                labels(primary_partitions),
            ),
            (
                secondary_device.device.as_str().to_string(),
                labels(secondary_partitions),
            ),
        ],
    }
}

/// The fingerprint a Wipe all is confirmed against: of the unit's drives (those stage 1
/// validated, the same ones the page lists) that hold anything, their identity included. A
/// drive with no identity among them refuses it.
pub(crate) fn wipe_all_fingerprint(
    drives: &ValidatedDrives,
    scanned: &[ScannedDrive],
) -> std::result::Result<DrivesFingerprint, LayoutError> {
    let unit: Vec<&str> = std::iter::once(drives.primary())
        .chain(drives.secondary())
        .map(|d| d.device.as_str())
        .collect();
    let described = scanned
        .iter()
        .filter(|d| unit.contains(&d.device.as_str()) && !d.table.is_blank())
        .map(describe_drive)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(drives_fingerprint(&described))
}

/// A Wipe all runs only as confirmed: with the fingerprint of what the user saw, and only
/// while the drives still match it. Other policies need nothing.
pub(crate) fn check_wipe_all(
    policy: ExistingDataPolicy,
    confirmed: Option<&DrivesFingerprint>,
    drives: &ValidatedDrives,
    scanned: &[ScannedDrive],
) -> std::result::Result<(), LayoutError> {
    if policy != ExistingDataPolicy::WipeAll {
        return Ok(());
    }
    let confirmed = confirmed.ok_or(LayoutError::WipeAllUnconfirmed)?;
    if wipe_all_fingerprint(drives, scanned)? == *confirmed {
        Ok(())
    } else {
        Err(LayoutError::WipeAllConfirmationStale)
    }
}

/// A confirmed wipe of a drive the plan does not use is valid only for such a drive, found
/// with exactly the contents the user confirmed.
pub(crate) fn check_other_wipe(
    wipe: &OtherDriveWipe,
    scanned: &[ScannedDrive],
    planned: bool,
) -> std::result::Result<(), LayoutError> {
    if planned {
        return Err(LayoutError::WipeOfPlannedDrive {
            device: wipe.device.to_string(),
        });
    }
    let drive = scanned
        .iter()
        .find(|d| d.device == wipe.device.as_str())
        .ok_or_else(|| LayoutError::Unreadable {
            device: wipe.device.to_string(),
            reason: "drive was not found when scanning".to_string(),
        })?;
    if drive_fingerprint(drive)? != wipe.fingerprint {
        return Err(LayoutError::WipeConfirmationStale {
            device: wipe.device.to_string(),
        });
    }
    Ok(())
}

/// Reconcile every drive of the plan against the scan. On success, drives that
/// already have the layout are marked `Exists`; the rest stay `Planned`.
///
/// Under `WipeAll`, data on a drive that the plan repartitions is the very data
/// the user chose to destroy, so it is not "foreign". Data on any drive the plan
/// does NOT repartition still aborts (enumeration-swap protection), unless the user confirmed
/// wiping that very drive on its own (`wipe_other`, Joakim, 1135): it must not be a planned
/// drive, and it must still hold what the user saw (its fingerprint).
///
/// Data on a planned drive where the plan does not expect it is `UnexpectedData` (a wipe of
/// that drive resolves it); data on another drive is `DataOnOtherDrive`.
pub(crate) fn reconcile_plan(
    plan: &mut PartitionPlan,
    scanned: &[ScannedDrive],
    policy: ExistingDataPolicy,
    wipe_other: Option<&OtherDriveWipe>,
) -> std::result::Result<(), LayoutError> {
    let expected = expected_labels(plan);
    let planned = |device: &str| {
        expected
            .iter()
            .any(|(d, labels)| d == device && !labels.is_empty())
    };
    if let Some(wipe) = wipe_other {
        check_other_wipe(wipe, scanned, planned(wipe.device.as_str()))?;
    }
    let mut foreign = unexpected_data(scanned, &expected);
    if policy == ExistingDataPolicy::WipeAll {
        foreign.retain(|f| !planned(&f.device));
    }
    if let Some(wipe) = wipe_other {
        foreign.retain(|f| f.device != wipe.device.as_str());
    }
    let (on_planned, elsewhere): (Vec<ForeignData>, Vec<ForeignData>) =
        foreign.into_iter().partition(|f| planned(&f.device));
    if let (true, Some(here)) = (elsewhere.is_empty(), on_planned.first()) {
        return Err(LayoutError::UnexpectedData {
            device: here.device.clone(),
            labels: here.labels.join(", "),
        });
    }
    let foreign = elsewhere;
    match plan {
        PartitionPlan::SingleDrive { device, partitions } => reconcile_drive(
            device.device.as_str(),
            partitions,
            scanned,
            &foreign,
            policy,
        ),
        PartitionPlan::DualDrive {
            primary_device,
            primary_partitions,
            secondary_device,
            secondary_partitions,
        } => {
            reconcile_drive(
                primary_device.device.as_str(),
                primary_partitions,
                scanned,
                &foreign,
                policy,
            )?;
            reconcile_drive(
                secondary_device.device.as_str(),
                secondary_partitions,
                scanned,
                &foreign,
                policy,
            )
        }
    }
}

// ── Planning the layout (pure) ────────────────────────────────────────────────

/// The OS partitions, the beacon's own: boot, root and var, in this order.
const BOOT_SIZE_MB: u64 = 512;
const ROOT_SIZE_GB: u64 = 16;
const VAR_SIZE_GB: u64 = 8;

/// With two drives, the rest partition shares the primary drive only when the primary is at
/// least this many times the size of the secondary; otherwise it gets the whole secondary.
const REST_ON_PRIMARY_RATIO: f64 = 1.5;

/// With two drives, whether the rest partition gets the whole secondary. Compares the raw
/// drive sizes, not what is left after the other partitions.
fn rest_on_secondary(primary: ByteSize, secondary: ByteSize) -> bool {
    (primary.gigabytes() as f64) < (secondary.gigabytes() as f64 * REST_ON_PRIMARY_RATIO)
}

/// The drives that stage 2 would repartition: those the plan for these drives gives
/// partitions. A wipe destroys only these; data on any other drive aborts it. When no plan can
/// be made (a drive too small), none: provisioning refuses such drives anyway.
pub fn repartitioned_drives(drives: &ValidatedDrives, data: &[DataPartition]) -> Vec<String> {
    match plan_layout(drives, data) {
        Ok(plan) => planned_drives_of(&plan)
            .into_iter()
            .filter(|(_, partitions, _)| !partitions.is_empty())
            .map(|(device, _, _)| device.to_string())
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Where the rest partition goes.
enum RestOn<'a> {
    /// No profile declares one.
    Nowhere,
    /// After the fixed partitions on the primary drive, with what is left of it.
    Primary(&'a DataPartition),
    /// Alone on the secondary drive, all of it.
    Secondary(&'a DataPartition, &'a DriveInfo),
}

/// Compute the partition layout wanted for these drives: the OS partitions, then the node
/// profiles' data partitions (`data`: the fixed ones, then the rest partition, as merged).
/// Pure sizing; does not look at the disks.
pub(crate) fn build_partition_plan(
    input: &ValidatedHardware,
    data: &[DataPartition],
) -> Result<PartitionPlan> {
    plan_layout(&input.drives, data)
}

/// The layout for these drives, whatever the unit and the rest of the configuration.
pub(crate) fn plan_layout(
    drives: &ValidatedDrives,
    data: &[DataPartition],
) -> Result<PartitionPlan> {
    let primary = drives.primary();
    let fixed: Vec<&DataPartition> = data.iter().filter(|p| !p.is_rest()).collect();
    let fixed_gb: u64 = fixed
        .iter()
        .map(|p| match p.size {
            DataSize::Fixed { gb } => gb,
            DataSize::Rest { .. } => 0,
        })
        .sum();

    // As before node profiles, the boot partition is not counted here.
    let overhead = PartitionSize::from_gb(ROOT_SIZE_GB + VAR_SIZE_GB + fixed_gb);
    let remaining = primary.size_bytes.saturating_sub(overhead);

    let rest_on = match (data.iter().find(|p| p.is_rest()), drives.secondary()) {
        (None, _) => RestOn::Nowhere,
        (Some(rest), None) => {
            // Checked on a single drive only, as before node profiles (#276).
            if let DataSize::Rest { min_gb } = rest.size {
                if remaining.gigabytes() < min_gb {
                    return Err(crate::error::BeaconError::Validation(
                        ValidationError::DriveToSmall(format!(
                            "{} has only {}GB after the other partitions, need at least {}GB \
                             for {}",
                            primary.device,
                            remaining.gigabytes(),
                            min_gb,
                            rest.mount
                        )),
                    ));
                }
            }
            tracing::info!(
                "Single-drive partition sizing: {} total, {} for the other partitions, {} for {} \
                 (remaining)",
                primary.size_bytes,
                overhead,
                remaining,
                rest.mount
            );
            RestOn::Primary(rest)
        }
        (Some(rest), Some(secondary)) => {
            if !rest_on_secondary(primary.size_bytes, secondary.size_bytes) {
                // The secondary is left unpartitioned for future expansion.
                tracing::info!(
                    "Two-drive (primary larger): {} on primary ({}GB left after the other \
                     partitions)",
                    rest.mount,
                    remaining.gigabytes()
                );
                RestOn::Primary(rest)
            } else {
                tracing::info!(
                    "Two-drive (secondary larger/equal): {} on secondary ({}GB full drive)",
                    rest.mount,
                    secondary.size_bytes.gigabytes()
                );
                RestOn::Secondary(rest, secondary)
            }
        }
    };

    let mut on_primary: Vec<(MountPoint, PartitionSize)> = vec![
        (
            MountPoint::Os(OsMount::Boot),
            PartitionSize::from_mb(BOOT_SIZE_MB),
        ),
        (
            MountPoint::Os(OsMount::Root),
            PartitionSize::from_gb(ROOT_SIZE_GB),
        ),
        (
            MountPoint::Os(OsMount::Var),
            PartitionSize::from_gb(VAR_SIZE_GB),
        ),
    ];
    for partition in &fixed {
        if let DataSize::Fixed { gb } = partition.size {
            on_primary.push((
                MountPoint::Data((*partition).clone()),
                PartitionSize::from_gb(gb),
            ));
        }
    }
    let mut on_secondary = Vec::new();
    match rest_on {
        RestOn::Nowhere => {}
        RestOn::Primary(rest) => on_primary.push((MountPoint::Data(rest.clone()), remaining)),
        RestOn::Secondary(rest, secondary) => {
            on_secondary.push((MountPoint::Data(rest.clone()), secondary.size_bytes))
        }
    }

    let partitions = numbered(&primary.device, on_primary)?;
    Ok(match drives.secondary() {
        Some(secondary) => PartitionPlan::DualDrive {
            primary_device: primary.clone(),
            primary_partitions: partitions,
            secondary_device: secondary.clone(),
            secondary_partitions: numbered(&secondary.device, on_secondary)?,
        },
        None => PartitionPlan::SingleDrive {
            device: primary.clone(),
            partitions,
        },
    })
}

/// The planned partitions of one drive, numbered `<drive>p1`, `<drive>p2`, ... in order.
fn numbered(
    drive: &DevicePath,
    layout: Vec<(MountPoint, PartitionSize)>,
) -> Result<Vec<PartitionState>> {
    (1..)
        .zip(layout)
        .map(|(n, (mount_point, size))| {
            Ok(PartitionState::Planned(Partition {
                device: DevicePath::new(format!("{}p{}", drive, n))?,
                mount_point,
                size,
            }))
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct PartitionDrivesAction {
    /// The node profiles' data partitions, as merged (ADR-071).
    pub data: Vec<DataPartition>,
}

impl Action<ValidatedHardware, PartitionedDrives, CompletedPartitionedDrives>
    for PartitionDrivesAction
{
    fn id(&self) -> ActionId {
        ActionId::new("partition-drives")
    }

    fn description(&self) -> String {
        "Partition NVMe drives".to_string()
    }

    async fn plan(
        &self,
        input: &ValidatedHardware,
    ) -> Result<PlannedAction<ValidatedHardware, PartitionedDrives, CompletedPartitionedDrives, Self>>
    {
        let mut plan = build_partition_plan(input, &self.data)?;

        // Read every NVMe drive's partition table. If any read fails we abort:
        // a failed read is never treated as an empty disk.
        let targets: Vec<String> = expected_labels(&plan).into_iter().map(|(d, _)| d).collect();
        let scanned = scan_nvme_drives(&targets).map_err(LayoutError::from)?;
        for drive in &scanned {
            tracing::info!(
                "Found {} on {}",
                if drive.table.is_blank() {
                    "no partitions"
                } else {
                    "existing partitions or signatures"
                },
                drive.device
            );
        }

        // A Wipe all is bound to what the user saw, as the other-drive wipe is.
        check_wipe_all(
            input.config.existing_data,
            input.config.wipe_all_fingerprint.as_ref(),
            &input.drives,
            &scanned,
        )?;

        // Existing drives are never rewritten: they either match the plan
        // (marked Exists, no-op) or provisioning aborts here, before anything
        // is changed.
        // Under an explicit `WipeAll` the target drives are instead marked for
        // a fresh layout and what they hold is logged as about to be destroyed.
        reconcile_plan(
            &mut plan,
            &scanned,
            input.config.existing_data,
            input.config.wipe_other.as_ref(),
        )?;

        // Build the planned work WITH workflow state (PartitionState)
        let planned_work = PartitionedDrives {
            validated: input.clone(),
            plan,
        };

        // Build the assumed output WITHOUT workflow state (just Partition)
        let assumed_output = planned_work.clone().into_completed();

        Ok(PlannedAction {
            description: self.description(),
            action: self.clone(),
            input: input.clone(),
            planned_work,   // What apply() will use
            assumed_output, // What next stage receives
        })
    }

    async fn apply(
        &self,
        planned_output: &PartitionedDrives,
    ) -> Result<CompletedPartitionedDrives> {
        tracing::info!("Stage 2: Partition drives - executing plan");
        let config = &planned_output.validated.config;
        let plan = &planned_output.plan;

        // Every drive about to change is re-read and checked first (aborting if one cannot be
        // read): a refusal leaves all of them untouched. A Wipe all must still match what the
        // user saw; each step then rechecks its own drive (contents and identity).
        let unit: Vec<String> = std::iter::once(planned_output.validated.drives.primary())
            .chain(planned_output.validated.drives.secondary())
            .map(|d| d.device.as_str().to_string())
            .collect();
        check_wipe_all(
            config.existing_data,
            config.wipe_all_fingerprint.as_ref(),
            &planned_output.validated.drives,
            &scan_nvme_drives(&unit).map_err(LayoutError::from)?,
        )?;
        let steps = decide_writes(
            plan,
            config.existing_data,
            config.wipe_other.as_ref(),
            read_drive,
        )?;

        for step in &steps {
            // Right before each change its drive is read once more and must still be as decided.
            recheck(
                step,
                config.existing_data,
                config.wipe_other.as_ref(),
                read_drive,
            )?;
            match step {
                WriteStep::WipeOther { device, destroyed } => {
                    tracing::warn!(
                        "WIPE of {} confirmed by the user (a drive the plan does not use): ALL \
                         {} existing partition(s) or signatures on it will be destroyed:",
                        device,
                        destroyed.len()
                    );
                    for partition in destroyed {
                        tracing::warn!("  WILL DESTROY {}", partition.describe());
                    }
                    wipe_signatures(device, destroyed).await?;
                    tracing::warn!(
                        "{} wiped as confirmed by the user; it is left without a partition table",
                        device
                    );
                }
                WriteStep::WriteTable {
                    device,
                    context,
                    destroyed,
                    ..
                } => {
                    if !destroyed.is_empty() {
                        log_destroyed(device, destroyed);
                        wipe_signatures(device, destroyed).await?;
                    }
                    let partitions = planned_partitions_of(plan, device);
                    write_partition_table_sfdisk(device, partitions, context).await?;
                }
            }
        }

        tracing::info!("Partition stage complete");
        Ok(planned_output.clone().into_completed())
    }
}

/// One change stage 2 makes to a drive, decided before any of them is made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WriteStep {
    /// Wipe a drive the plan does not use, as the user confirmed on its own (Joakim, 1135).
    WipeOther {
        device: String,
        destroyed: Vec<OnDiskPartition>,
    },
    /// Write the planned table to a drive, after wiping what it holds (`WipeAll` only).
    WriteTable {
        device: String,
        context: &'static str,
        destroyed: Vec<OnDiskPartition>,
        /// Who the drive was when the step was decided: the same drive must be there when
        /// it runs.
        identity: Option<DriveIdentity>,
    },
}

/// The planned drives with their partitions and the context used in the log.
fn planned_drives_of(plan: &PartitionPlan) -> Vec<(&str, &[PartitionState], &'static str)> {
    match plan {
        PartitionPlan::SingleDrive { device, partitions } => {
            vec![(device.device.as_str(), partitions.as_slice(), "")]
        }
        PartitionPlan::DualDrive {
            primary_device,
            primary_partitions,
            secondary_device,
            secondary_partitions,
        } => vec![
            (
                primary_device.device.as_str(),
                primary_partitions.as_slice(),
                "primary",
            ),
            (
                secondary_device.device.as_str(),
                secondary_partitions.as_slice(),
                "secondary",
            ),
        ],
    }
}

fn planned_partitions_of<'a>(plan: &'a PartitionPlan, device: &str) -> &'a [PartitionState] {
    planned_drives_of(plan)
        .into_iter()
        .find(|(d, _, _)| *d == device)
        .map(|(_, partitions, _)| partitions)
        .unwrap_or(&[])
}

/// Read a drive right now: its table and its identity. A failed read aborts.
fn read_drive(device: &str) -> std::result::Result<ScannedDrive, LayoutError> {
    Ok(ScannedDrive {
        device: device.to_string(),
        table: read_table(device)?,
        identity: crate::block_devices::read_identity(device),
    })
}

/// Decide every change before making any: each planned drive that gets a new table is read
/// and must be writable (blank, or destroyed under `WipeAll`), and the drive confirmed to be
/// wiped on its own must still be what the user confirmed. Any refusal comes before the first
/// change, so it leaves every drive untouched. The confirmed other drive is wiped first.
pub(crate) fn decide_writes(
    plan: &PartitionPlan,
    policy: ExistingDataPolicy,
    wipe_other: Option<&OtherDriveWipe>,
    read: impl Fn(&str) -> std::result::Result<ScannedDrive, LayoutError>,
) -> std::result::Result<Vec<WriteStep>, LayoutError> {
    let mut steps = Vec::new();
    for (device, partitions, context) in planned_drives_of(plan) {
        for (n, state) in (1..).zip(partitions) {
            if let PartitionState::Exists(p) = state {
                tracing::info!(
                    "{context} partition {n} already exists: {} (label: {})",
                    p.mount_point,
                    p.label()
                );
            }
        }
        // The table is written all-or-nothing. A mix of new and existing partitions means the
        // plan is inconsistent: refuse.
        if count_to_create(device, partitions)? == 0 {
            if !partitions.is_empty() {
                tracing::info!("All partitions already exist on {}", device);
            }
            continue;
        }
        let current = read(device)?;
        steps.push(WriteStep::WriteTable {
            device: device.to_string(),
            context,
            destroyed: partitions_to_destroy(device, &current.table, policy)?,
            identity: current.identity.clone(),
        });
    }
    if let Some(wipe) = wipe_other {
        let drive = read(wipe.device.as_str())?;
        check_other_wipe(wipe, std::slice::from_ref(&drive), false)?;
        steps.insert(
            0,
            WriteStep::WipeOther {
                device: wipe.device.to_string(),
                destroyed: drive.table.destroyed_by_wipe(&drive.device),
            },
        );
    }
    Ok(steps)
}

/// Right before a step runs: its drive, read again, must still give exactly that step.
pub(crate) fn recheck(
    step: &WriteStep,
    policy: ExistingDataPolicy,
    wipe_other: Option<&OtherDriveWipe>,
    read: impl Fn(&str) -> std::result::Result<ScannedDrive, LayoutError>,
) -> std::result::Result<(), LayoutError> {
    let (device, destroyed, now) = match step {
        WriteStep::WipeOther { device, destroyed } => {
            let wipe = wipe_other.ok_or_else(|| LayoutError::ChangedSincePlanning {
                device: device.clone(),
            })?;
            let drive = read(device)?;
            check_other_wipe(wipe, std::slice::from_ref(&drive), false)?;
            (device, destroyed, drive.table.destroyed_by_wipe(device))
        }
        WriteStep::WriteTable {
            device,
            destroyed,
            identity,
            ..
        } => {
            let drive = read(device)?;
            if drive.identity != *identity {
                return Err(LayoutError::ChangedSincePlanning {
                    device: device.clone(),
                });
            }
            (
                device,
                destroyed,
                partitions_to_destroy(device, &drive.table, policy)?,
            )
        }
    };
    if now == *destroyed {
        Ok(())
    } else {
        Err(LayoutError::ChangedSincePlanning {
            device: device.clone(),
        })
    }
}

/// Write the planned table of a drive that is blank now (`decide_writes` and `recheck` made
/// sure of that, or it was just wiped under `WipeAll`).
async fn write_partition_table_sfdisk(
    device_path: &str,
    partitions: &[PartitionState],
    context: &str,
) -> Result<()> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    let sfdisk_input = build_sfdisk_input(partitions);
    let planned: Vec<(usize, &Partition)> = (1..)
        .zip(partitions)
        .filter_map(|(n, s)| match s {
            PartitionState::Planned(p) => Some((n, p)),
            PartitionState::Exists(_) => None,
        })
        .collect();
    for (num, partition) in &planned {
        tracing::info!(
            "Will create {context} partition {}: {} ({} MB, label: {})",
            num,
            partition.mount_point,
            partition.size.megabytes(),
            partition.label()
        );
    }

    tracing::info!("Writing partition table to {} with sfdisk", device_path);
    tracing::debug!("sfdisk input:\n{}", sfdisk_input);

    // `--wipe*` always: erase stale filesystem signatures in the areas the new partitions
    // occupy, so nothing old survives a WipeAll.
    let mut child = tokio::process::Command::new("sfdisk")
        .args(["--wipe", "always", "--wipe-partitions", "always"])
        .arg(device_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            crate::error::BeaconError::Provisioning(format!("Failed to spawn sfdisk: {}", e))
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(sfdisk_input.as_bytes())
            .await
            .map_err(|e| {
                crate::error::BeaconError::Provisioning(format!(
                    "Failed to write to sfdisk stdin: {}",
                    e
                ))
            })?;
        drop(stdin); // Close stdin to signal EOF
    }

    let output = child.wait_with_output().await.map_err(|e| {
        crate::error::BeaconError::Provisioning(format!("Failed to wait for sfdisk: {}", e))
    })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(crate::error::BeaconError::Provisioning(format!(
            "sfdisk failed to create partitions on {}:\nstdout: {}\nstderr: {}",
            device_path, stdout, stderr
        )));
    }

    tracing::info!(
        "Successfully created {} partition(s) on {}",
        planned.len(),
        device_path
    );

    // Wait for kernel to re-read partition table
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    Ok(())
}

/// GPT type GUID for the boot partition (Microsoft Basic Data).
///
/// Pi 5 firmware refuses to consider a partition with the generic Linux
/// filesystem GUID (`0FC63DAF-...`) as a NVMe boot candidate, even if its
/// content is FAT32.  The Microsoft Basic Data GUID is required.
const BOOT_PARTITION_GPT_TYPE: &str = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7";

/// Build the sfdisk input string for the given ordered list of partition states.
///
/// The boot partition receives the Microsoft Basic Data GPT type GUID so that
/// Pi 5 firmware will consider it as a NVMe boot candidate.  All other
/// partitions use the generic `linux` type alias.
pub(crate) fn build_sfdisk_input(partitions: &[PartitionState]) -> String {
    let mut sfdisk_input = String::from("label: gpt\n");
    let mut start_mb = 1u64; // Start at 1MB for alignment

    for partition_state in partitions {
        let partition = partition_state.partition();
        let size_mb = partition.size.megabytes();

        let part_type = if partition.mount_point == MountPoint::Os(OsMount::Boot) {
            BOOT_PARTITION_GPT_TYPE
        } else {
            "linux"
        };

        sfdisk_input.push_str(&format!(
            "start={}M, size={}M, type={}, name={}\n",
            start_mb,
            size_mb,
            part_type,
            partition.label()
        ));

        start_mb += size_mb;
    }

    sfdisk_input
}

#[cfg(test)]
mod tests {

    use crate::{
        provisioning::{DriveInfo, UnitType, ValidatedDrives},
        types::{DevicePath, ExistingDataPolicy, Hostname, SshPublicKeys},
    };
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::block_devices::{combine_with_signature, interpret_signature_probe, parse_sfdisk};
    use crate::node_profiles::{mdma_data, mdma_partitions};
    use crate::types::NvmeDisk;
    use rstest::rstest;
    use storage_primitives::ByteSize;

    // Helper to create a ValidatedDrives structure for testing
    fn create_validated_drives(primary_gb: u64, secondary_gb: Option<u64>) -> ValidatedHardware {
        let primary = DriveInfo {
            device: DevicePath::new("/dev/nvme0n1").expect("works"),
            size_bytes: ByteSize::from_gb(primary_gb),
            model: "Test Primary".to_string(),
        };

        let secondary = secondary_gb.map(|gb| DriveInfo {
            device: DevicePath::new("/dev/nvme1n1").expect("works"),
            size_bytes: ByteSize::from_gb(gb),
            model: "Test Secondary".to_string(),
        });

        ValidatedHardware {
            config: crate::provisioning::ProvisionConfig {
                hostname: Hostname::new("mdma-909".to_owned()).expect("works"),
                unit_type: UnitType::Mdma909,
                ssh_keys: SshPublicKeys::parse("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA96k1y1Y1326DtI4csBGXSqu57wjNuBYEkyjUQ3uS7x mdma-pi-access").expect("works"),
                console_password: None,
                existing_data: ExistingDataPolicy::Preserve,
                wifi: crate::types::WifiSetup::None,
                wipe_other: None,
                wipe_all_fingerprint: None,
            },
            drives: secondary
                .map(|s| ValidatedDrives::TwoDrives(primary.clone(), s))
                .unwrap_or_else(|| ValidatedDrives::OneDrive(primary.clone())),
        }
    }

    type PartitionSizes = Vec<(String, u64)>;

    // Helper to extract partition info for assertions
    fn get_partition_info(layout: &PartitionPlan) -> (PartitionSizes, Option<Vec<(String, u64)>>) {
        match layout {
            PartitionPlan::SingleDrive { partitions, .. } => {
                let primary_info: Vec<_> = partitions
                    .iter()
                    .map(|ps| {
                        let p = ps.partition();
                        (p.mount_point.to_string(), p.size.gigabytes())
                    })
                    .collect();
                (primary_info, None)
            }
            PartitionPlan::DualDrive {
                primary_partitions,
                secondary_partitions,
                ..
            } => {
                let primary_info: Vec<_> = primary_partitions
                    .iter()
                    .map(|ps| {
                        let p = ps.partition();
                        (p.mount_point.to_string(), p.size.gigabytes())
                    })
                    .collect();
                let secondary_info: Vec<_> = secondary_partitions
                    .iter()
                    .map(|ps| {
                        let p = ps.partition();
                        (p.mount_point.to_string(), p.size.gigabytes())
                    })
                    .collect();
                (primary_info, Some(secondary_info))
            }
        }
    }

    #[rstest]
    #[case::equal_drives_512gb(
        512, 512,
        "Equal drives → dedicated music on secondary (full drive)",
        vec![("/boot", 0), ("/", 16), ("/var", 8), ("/metadata", 12)],
        Some(vec![("/music", 512)])
    )]
    #[case::slightly_larger_primary_640gb(
        640, 512,
        "Primary 1.25× (640/512) → dedicated music on secondary (below 1.5× threshold)",
        vec![("/boot", 0), ("/", 16), ("/var", 8), ("/metadata", 12)],
        Some(vec![("/music", 512)])
    )]
    #[case::threshold_case_768gb(
        768, 512,
        "Primary 1.5× (768/512) → music on primary (exactly at threshold), secondary unpartitioned",
        vec![("/boot", 0), ("/", 16), ("/var", 8), ("/metadata", 12), ("/music", 732)],
        Some(Vec::new())  // Secondary left unpartitioned
    )]
    #[case::large_primary_1tb(
        1024, 512,
        "Primary 2.0× (1024/512) → music on primary (well above threshold), secondary unpartitioned",
        vec![("/boot", 0), ("/", 16), ("/var", 8), ("/metadata", 12), ("/music", 988)],
        Some(Vec::new())  // Secondary left unpartitioned
    )]
    #[case::huge_primary_2tb(
        2048, 512,
        "Primary 4.0× (2048/512) → music on primary (massive difference), secondary unpartitioned",
        vec![("/boot", 0), ("/", 16), ("/var", 8), ("/metadata", 12), ("/music", 2012)],
        Some(Vec::new())  // Secondary left unpartitioned
    )]
    #[case::just_below_threshold(
        730, 512,
        "Primary 1.43× (730/512) → dedicated music on secondary (just below 1.5×)",
        vec![("/boot", 0), ("/", 16), ("/var", 8), ("/metadata", 12)],
        Some(vec![("/music", 512)])
    )]
    #[case::just_above_threshold(
        800, 512,
        "Primary 1.56× (800/512) → music on primary (just above 1.5×), secondary unpartitioned",
        vec![("/boot", 0), ("/", 16), ("/var", 8), ("/metadata", 12), ("/music", 764)],
        Some(Vec::new())  // Secondary left unpartitioned
    )]
    fn two_drive_size_based_assignment(
        #[case] primary_gb: u64,
        #[case] secondary_gb: u64,
        #[case] description: &str,
        #[case] expected_primary: Vec<(&str, u64)>,
        #[case] expected_secondary: Option<Vec<(&str, u64)>>,
    ) {
        let input = create_validated_drives(primary_gb, Some(secondary_gb));

        let plan =
            build_partition_plan(&input, &mdma_partitions()).expect("Planning should succeed");
        let (primary_info, secondary_info) = get_partition_info(&plan);

        // Verify primary partitions
        assert_eq!(
            primary_info.len(),
            expected_primary.len(),
            "{}: Primary partition count mismatch",
            description
        );

        for (i, (mount, expected_gb)) in expected_primary.iter().enumerate() {
            let (actual_mount, actual_gb) = &primary_info[i];
            assert_eq!(
                actual_mount, mount,
                "{}: Primary partition {} mount point mismatch",
                description, i
            );
            assert_eq!(
                *actual_gb, *expected_gb,
                "{}: Primary partition {} size mismatch (expected {}GB, got {}GB)",
                description, i, expected_gb, actual_gb
            );
        }

        // Verify secondary partitions
        match (secondary_info, expected_secondary) {
            (Some(actual), Some(expected)) => {
                assert_eq!(
                    actual.len(),
                    expected.len(),
                    "{}: Secondary partition count mismatch",
                    description
                );

                for (i, (mount, expected_gb)) in expected.iter().enumerate() {
                    let (actual_mount, actual_gb) = &actual[i];
                    assert_eq!(
                        actual_mount, mount,
                        "{}: Secondary partition {} mount point mismatch",
                        description, i
                    );
                    assert_eq!(
                        *actual_gb, *expected_gb,
                        "{}: Secondary partition {} size mismatch (expected {}GB, got {}GB)",
                        description, i, expected_gb, actual_gb
                    );
                }
            }
            (None, None) => {}
            _ => panic!("{}: Secondary partition presence mismatch", description),
        }
    }

    #[rstest]
    #[case::standard_512gb(
        512,
        "Single 512GB drive - Music gets all remaining space",
        vec![("/boot", 0), ("/", 16), ("/var", 8), ("/metadata", 12), ("/music", 476)]
    )]
    #[case::large_1tb(
        1024,
        "Single 1TB drive - Music gets all remaining space",
        vec![("/boot", 0), ("/", 16), ("/var", 8), ("/metadata", 12), ("/music", 988)]
    )]
    fn single_drive_partitioning(
        #[case] drive_gb: u64,
        #[case] description: &str,
        #[case] expected: Vec<(&str, u64)>,
    ) {
        let input = create_validated_drives(drive_gb, None);

        let plan =
            build_partition_plan(&input, &mdma_partitions()).expect("Planning should succeed");
        let (primary_info, secondary_info) = get_partition_info(&plan);

        assert!(
            secondary_info.is_none(),
            "{}: Should be single drive",
            description
        );
        assert_eq!(
            primary_info.len(),
            expected.len(),
            "{}: Partition count mismatch",
            description
        );

        for (i, (mount, expected_gb)) in expected.iter().enumerate() {
            let (actual_mount, actual_gb) = &primary_info[i];
            assert_eq!(
                actual_mount, mount,
                "{}: PartitionState::Planned(Partition {} mount point mismatch",
                description, i
            );
            assert_eq!(
                *actual_gb, *expected_gb,
                "{}: PartitionState::Planned(Partition {} size mismatch (expected {}GB, got {}GB)",
                description, i, expected_gb, actual_gb
            );
        }
    }

    #[test]
    fn music_capacity_at_threshold() {
        // 768GB primary (exactly 1.5× after OS overhead threshold)
        let input = create_validated_drives(768, Some(512));

        let plan = build_partition_plan(&input, &mdma_partitions()).unwrap();
        let (primary_info, secondary_info) = get_partition_info(&plan);

        // Music should be on primary with all remaining space (656GB)
        let music_partition = primary_info.iter().find(|(mount, _)| mount == "/music");
        assert!(
            music_partition.is_some(),
            "Music partition should exist on primary"
        );
        assert_eq!(
            music_partition.unwrap().1,
            768 - 16 - 8 - 12,
            "Music partition should be 656GB (768 - 16 - 8 - 12)"
        );

        // Secondary should be unpartitioned (left for future expansion)
        let secondary = secondary_info.unwrap();
        assert_eq!(secondary.len(), 0, "Secondary should have no partitions");
    }

    #[test]
    fn just_below_threshold_keeps_dedicated() {
        // 730GB primary (1.43× after OS overhead) - just below 1.5×
        let input = create_validated_drives(730, Some(512));

        let plan = build_partition_plan(&input, &mdma_partitions()).unwrap();
        let (primary_info, secondary_info) = get_partition_info(&plan);

        // Music should be on secondary (dedicated)
        let music_on_primary = primary_info.iter().any(|(mount, _)| mount == "/music");
        assert!(
            !music_on_primary,
            "Music should NOT be on primary (below threshold)"
        );

        let secondary = secondary_info.unwrap();
        assert_eq!(secondary[0].0, "/music", "Secondary should have music");
        assert_eq!(secondary[0].1, 512, "Music should have full 512GB");
    }

    #[test]
    fn realistic_scenario_equal_drives() {
        // Most common case: 2× 512GB drives
        let input = create_validated_drives(512, Some(512));

        let plan = build_partition_plan(&input, &mdma_partitions()).unwrap();
        let (primary_info, secondary_info) = get_partition_info(&plan);

        // Should use clean separation pattern:
        // Primary: OS + metadata only (no music)
        // Secondary: Music (full drive)
        let music_on_primary = primary_info.iter().any(|(mount, _)| mount == "/music");
        assert!(
            !music_on_primary,
            "Music should NOT be on primary (equal drives → dedicated music on secondary)"
        );

        let music_on_secondary = secondary_info
            .as_ref()
            .unwrap()
            .iter()
            .any(|(mount, _)| mount == "/music");
        assert!(
            music_on_secondary,
            "Music should be on secondary (dedicated full drive)"
        );

        // Verify capacities
        let binding = secondary_info.unwrap();
        let music = binding.iter().find(|(m, _)| m == "/music").unwrap();
        assert_eq!(music.1, 512, "Music should get full 512GB dedicated");

        // Primary should have OS partitions only (boot, root, var, metadata)
        assert_eq!(
            primary_info.len(),
            4,
            "Primary should have 4 partitions (boot, root, var, metadata)"
        );
    }

    // ── Reconcile: helpers ────────────────────────────────────────────────────

    /// The OS partitions and the shipped MDMA profile's data partitions.
    fn full_layout() -> Vec<MountPoint> {
        vec![
            MountPoint::Os(OsMount::Boot),
            MountPoint::Os(OsMount::Root),
            MountPoint::Os(OsMount::Var),
            mdma_data("metadata"),
            mdma_data("music"),
        ]
    }

    fn planned_on(device: &str, mounts: &[MountPoint]) -> Vec<PartitionState> {
        mounts
            .iter()
            .enumerate()
            .map(|(i, mount_point)| {
                PartitionState::Planned(Partition {
                    device: DevicePath::new(format!("{}p{}", device, i + 1)).unwrap(),
                    mount_point: mount_point.clone(),
                    size: PartitionSize::from_gb(1),
                })
            })
            .collect()
    }

    fn planned(mounts: &[MountPoint]) -> Vec<PartitionState> {
        planned_on("/dev/nvme0n1", mounts)
    }

    /// `reconcile` under the default (`Preserve`) policy. The WipeAll tests call
    /// `super::reconcile` explicitly.
    fn reconcile(
        device: &str,
        expected: &[PartitionState],
        on_disk: &OnDiskTable,
        foreign: &[ForeignData],
    ) -> std::result::Result<ReconcileAction, LayoutError> {
        super::reconcile(
            device,
            expected,
            on_disk,
            foreign,
            ExistingDataPolicy::Preserve,
        )
    }

    /// `reconcile_plan` under the default (`Preserve`) policy.
    fn reconcile_plan(
        plan: &mut PartitionPlan,
        scanned: &[ScannedDrive],
    ) -> std::result::Result<(), LayoutError> {
        super::reconcile_plan(plan, scanned, ExistingDataPolicy::Preserve, None)
    }

    fn gpt_on(device: &str, names: &[&str]) -> OnDiskTable {
        OnDiskTable::Table {
            label: "gpt".to_string(),
            partitions: names
                .iter()
                .enumerate()
                .map(|(i, name)| OnDiskPartition {
                    node: format!("{}p{}", device, i + 1),
                    name: Some(name.to_string()),
                    size_bytes: None,
                })
                .collect(),
        }
    }

    fn gpt(names: &[&str]) -> OnDiskTable {
        gpt_on("/dev/nvme0n1", names)
    }

    // ── Reconcile: decisions ──────────────────────────────────────────────────

    #[test]
    fn reconcile_no_table_creates_all() {
        let action = reconcile(
            "/dev/nvme0n1",
            &planned(&full_layout()),
            &OnDiskTable::NoTable,
            &[],
        );
        assert_eq!(action, Ok(ReconcileAction::CreateAll));
    }

    #[test]
    fn reconcile_empty_gpt_creates_all() {
        let action = reconcile("/dev/nvme0n1", &planned(&full_layout()), &gpt(&[]), &[]);
        assert_eq!(action, Ok(ReconcileAction::CreateAll));
    }

    #[test]
    fn reconcile_identical_layout_uses_existing() {
        let on_disk = gpt(&["boot", "root", "var", "metadata", "music"]);
        let action = reconcile("/dev/nvme0n1", &planned(&full_layout()), &on_disk, &[]);
        assert_eq!(action, Ok(ReconcileAction::UseExisting));
    }

    #[test]
    fn reconcile_ignores_sizes_on_disk_is_the_truth() {
        // Sizes are not even part of the on-disk model: a drive whose music
        // partition is a different size than recomputed is still accepted.
        let on_disk = gpt(&["boot", "root", "var", "metadata", "music"]);
        let mut expected = planned(&full_layout());
        if let Some(PartitionState::Planned(p)) = expected.last_mut() {
            p.size = PartitionSize::from_gb(999);
        }
        assert_eq!(
            reconcile("/dev/nvme0n1", &expected, &on_disk, &[]),
            Ok(ReconcileAction::UseExisting)
        );
    }

    #[test]
    fn reconcile_old_four_partition_layout_is_refused_and_says_data_untouched() {
        let on_disk = gpt(&["root", "var", "metadata", "music"]);
        let err = reconcile("/dev/nvme0n1", &planned(&full_layout()), &on_disk, &[])
            .expect_err("old layout must be refused");
        let msg = err.to_string();
        assert!(msg.contains("incompatible"), "got: {msg}");
        assert!(msg.contains("without boot partition"), "got: {msg}");
        assert!(
            msg.contains("the data partitions were left untouched"),
            "got: {msg}"
        );
        assert!(msg.contains("no data was changed"), "got: {msg}");
    }

    #[test]
    fn reconcile_wrong_order_is_refused() {
        let on_disk = gpt(&["boot", "root", "var", "music", "metadata"]);
        assert!(matches!(
            reconcile("/dev/nvme0n1", &planned(&full_layout()), &on_disk, &[]),
            Err(LayoutError::Mismatch { .. })
        ));
    }

    #[test]
    fn reconcile_unnamed_partitions_are_refused() {
        let on_disk = OnDiskTable::Table {
            label: "gpt".to_string(),
            partitions: vec![OnDiskPartition {
                node: "/dev/nvme0n1p1".to_string(),
                name: None,
                size_bytes: None,
            }],
        };
        assert!(matches!(
            reconcile("/dev/nvme0n1", &planned(&full_layout()), &on_disk, &[]),
            Err(LayoutError::Mismatch { .. })
        ));
    }

    #[test]
    fn reconcile_dos_table_with_partitions_is_refused() {
        let on_disk = OnDiskTable::Table {
            label: "dos".to_string(),
            partitions: vec![OnDiskPartition {
                node: "/dev/nvme0n1p1".to_string(),
                name: None,
                size_bytes: None,
            }],
        };
        assert!(matches!(
            reconcile("/dev/nvme0n1", &planned(&full_layout()), &on_disk, &[]),
            Err(LayoutError::NotGpt { .. })
        ));
    }

    #[test]
    fn reconcile_node_mismatch_is_refused() {
        let on_disk = gpt_on(
            "/dev/nvme1n1",
            &["boot", "root", "var", "metadata", "music"],
        );
        assert!(matches!(
            reconcile("/dev/nvme0n1", &planned(&full_layout()), &on_disk, &[]),
            Err(LayoutError::Mismatch { .. })
        ));
    }

    #[test]
    fn reconcile_music_on_other_drive_is_refused_even_for_empty_target() {
        let foreign = vec![ForeignData {
            device: "/dev/nvme1n1".to_string(),
            labels: vec!["music".to_string()],
        }];
        let err = reconcile(
            "/dev/nvme0n1",
            &planned(&full_layout()),
            &OnDiskTable::NoTable,
            &foreign,
        )
        .expect_err("music on another drive must abort");
        let msg = err.to_string();
        assert!(msg.contains("/dev/nvme1n1"), "got: {msg}");
        assert!(msg.contains("music"), "got: {msg}");
        assert!(msg.contains("left untouched"), "got: {msg}");
    }

    /// Property: without `WipeAll`, whatever is on the disk, `CreateAll` (the
    /// only action that writes a partition table) is returned only for a drive
    /// with no partitions at all, and `UseExisting` only for exactly the planned
    /// layout. `WipeAndCreate` is never returned. So no input can make stage 2
    /// write over an existing music/metadata partition by accident.
    ///
    /// With `WipeAll`, a drive with partitions yields exactly `WipeAndCreate`
    /// listing all of them, but only when no data was found on another drive.
    #[test]
    fn reconcile_never_writes_over_existing_partitions() {
        const NAMES: [Option<&str>; 8] = [
            Some("boot"),
            Some("root"),
            Some("var"),
            Some("metadata"),
            Some("music"),
            Some("cache"),
            Some("other"),
            None,
        ];

        // Every table of up to 5 partitions over the name alphabet.
        let mut tables: Vec<Vec<Option<&str>>> = vec![Vec::new()];
        let mut frontier: Vec<Vec<Option<&str>>> = vec![Vec::new()];
        for _ in 0..5 {
            frontier = frontier
                .iter()
                .flat_map(|prefix| {
                    NAMES.iter().map(move |n| {
                        let mut t = prefix.clone();
                        t.push(*n);
                        t
                    })
                })
                .collect();
            tables.extend(frontier.iter().cloned());
        }

        let expected = planned(&full_layout());
        let foreign_cases = [
            Vec::new(),
            vec![ForeignData {
                device: "/dev/nvme1n1".to_string(),
                labels: vec!["music".to_string()],
            }],
        ];
        let expected_names = ["boot", "root", "var", "metadata", "music"];

        for names in &tables {
            for label in ["gpt", "dos"] {
                for foreign in &foreign_cases {
                    let on_disk = OnDiskTable::Table {
                        label: label.to_string(),
                        partitions: names
                            .iter()
                            .enumerate()
                            .map(|(i, n)| OnDiskPartition {
                                node: format!("/dev/nvme0n1p{}", i + 1),
                                name: n.map(str::to_string),
                                size_bytes: None,
                            })
                            .collect(),
                    };

                    // WipeAll: foreign data always aborts; otherwise a drive
                    // with partitions is wiped, listing all of them.
                    let wipe = super::reconcile(
                        "/dev/nvme0n1",
                        &expected,
                        &on_disk,
                        foreign,
                        ExistingDataPolicy::WipeAll,
                    );
                    if !foreign.is_empty() {
                        assert!(wipe.is_err(), "WipeAll ignored foreign data: {names:?}");
                    } else if names.is_empty() {
                        assert_eq!(wipe, Ok(ReconcileAction::CreateAll));
                    } else {
                        let OnDiskTable::Table { partitions, .. } = &on_disk else {
                            unreachable!()
                        };
                        assert_eq!(
                            wipe,
                            Ok(ReconcileAction::WipeAndCreate {
                                destroyed: partitions.clone()
                            })
                        );
                    }

                    match reconcile("/dev/nvme0n1", &expected, &on_disk, foreign) {
                        Ok(ReconcileAction::WipeAndCreate { .. }) => {
                            panic!("WipeAndCreate without WipeAll: {names:?}")
                        }
                        Ok(ReconcileAction::CreateAll) => {
                            assert!(
                                names.is_empty() && foreign.is_empty(),
                                "CreateAll on non-empty disk: {names:?}"
                            );
                        }
                        Ok(ReconcileAction::UseExisting) => {
                            let found: Vec<&str> = names.iter().flatten().copied().collect();
                            assert!(
                                label == "gpt"
                                    && foreign.is_empty()
                                    && found == expected_names
                                    && names.len() == 5,
                                "UseExisting for unexpected disk: {label} {names:?}"
                            );
                        }
                        Err(_) => {}
                    }
                }
            }
        }
    }

    // ── Reconcile: whole plan and cross-drive scan ────────────────────────────

    /// A scanned drive whose identity is derived from its path (`serial-of-<path>`).
    fn scanned(device: &str, table: OnDiskTable) -> ScannedDrive {
        scanned_as(device, &format!("serial-of-{device}"), table)
    }

    /// A scanned drive with this serial: the same drive keeps it whatever path it gets.
    fn scanned_as(device: &str, serial: &str, table: OnDiskTable) -> ScannedDrive {
        ScannedDrive {
            device: device.to_string(),
            table,
            identity: DriveIdentity::from_sysfs(None, Some(serial)),
        }
    }

    fn dual_plan(secondary_music: bool) -> PartitionPlan {
        let mut primary_mounts = full_layout();
        if secondary_music {
            primary_mounts.pop();
        }
        let drive = |dev: &str| DriveInfo {
            device: DevicePath::new(dev).unwrap(),
            size_bytes: ByteSize::from_gb(512),
            model: "t".to_string(),
        };
        PartitionPlan::DualDrive {
            primary_device: drive("/dev/nvme0n1"),
            primary_partitions: planned(&primary_mounts),
            secondary_device: drive("/dev/nvme1n1"),
            secondary_partitions: if secondary_music {
                planned_on("/dev/nvme1n1", &[mdma_data("music")])
            } else {
                Vec::new()
            },
        }
    }

    #[test]
    fn reconcile_plan_fresh_drives_stay_planned() {
        let mut plan = dual_plan(true);
        let scan = vec![
            scanned("/dev/nvme0n1", OnDiskTable::NoTable),
            scanned("/dev/nvme1n1", OnDiskTable::NoTable),
        ];
        reconcile_plan(&mut plan, &scan).unwrap();
        assert_eq!(plan.planned_devices().len(), 5);
    }

    #[test]
    fn reconcile_plan_existing_layout_marks_everything_exists() {
        let mut plan = dual_plan(true);
        let scan = vec![
            scanned("/dev/nvme0n1", gpt(&["boot", "root", "var", "metadata"])),
            scanned("/dev/nvme1n1", gpt_on("/dev/nvme1n1", &["music"])),
        ];
        reconcile_plan(&mut plan, &scan).unwrap();
        assert!(plan.planned_devices().is_empty());
    }

    #[test]
    fn reconcile_plan_music_on_unplanned_drive_is_refused() {
        // Primary is planned to hold music; the secondary also carries music.
        // An enumeration swap must not partition the music drive as the OS drive.
        let mut plan = dual_plan(false);
        let scan = vec![
            scanned("/dev/nvme0n1", OnDiskTable::NoTable),
            scanned("/dev/nvme1n1", gpt_on("/dev/nvme1n1", &["music"])),
        ];
        let err = reconcile_plan(&mut plan, &scan).expect_err("must abort");
        assert!(matches!(err, LayoutError::DataOnOtherDrive { .. }));
    }

    #[test]
    fn reconcile_plan_swapped_drives_are_refused() {
        // The planned OS drive (nvme0n1) is blank, the planned music drive
        // (nvme1n1) is blank, but music lives on a third drive.
        let mut plan = dual_plan(true);
        let scan = vec![
            scanned("/dev/nvme0n1", OnDiskTable::NoTable),
            scanned("/dev/nvme1n1", OnDiskTable::NoTable),
            scanned(
                "/dev/nvme2n1",
                gpt_on("/dev/nvme2n1", &["metadata", "music"]),
            ),
        ];
        assert!(reconcile_plan(&mut plan, &scan).is_err());
    }

    #[test]
    fn reconcile_plan_unreadable_target_is_refused() {
        let mut plan = dual_plan(true);
        let scan = vec![scanned("/dev/nvme1n1", OnDiskTable::NoTable)];
        assert!(matches!(
            reconcile_plan(&mut plan, &scan),
            Err(LayoutError::Unreadable { .. })
        ));
    }

    /// On the planned drive its planned labels and OS-named partitions are no unexpected data;
    /// on an unused drive an OS-named partition is (Joakim, 1149).
    #[test]
    fn unexpected_data_skips_the_planned_layout_but_counts_an_unused_drives_root() {
        let scan = vec![
            scanned(
                "/dev/nvme0n1",
                gpt(&["boot", "root", "var", "metadata", "music"]),
            ),
            scanned("/dev/nvme1n1", gpt_on("/dev/nvme1n1", &["root"])),
        ];
        let planned_only = vec![(
            "/dev/nvme0n1".to_string(),
            vec![
                "boot".to_string(),
                "root".to_string(),
                "var".to_string(),
                "metadata".to_string(),
                "music".to_string(),
            ],
        )];
        assert_eq!(
            unexpected_data(&scan, &planned_only),
            vec![ForeignData {
                device: "/dev/nvme1n1".into(),
                labels: vec!["root".into()],
            }]
        );
        let scan = &scan[..1];
        let expected = vec![(
            "/dev/nvme0n1".to_string(),
            vec![
                "boot".to_string(),
                "root".to_string(),
                "var".to_string(),
                "metadata".to_string(),
                "music".to_string(),
            ],
        )];
        assert_eq!(unexpected_data(scan, &expected), vec![]);
    }

    // ── Every non-OS label is data (ADR-007 §8, Joakim, 1115) ─────────────────

    #[test]
    fn every_name_but_an_os_label_is_protected() {
        let t = OnDiskTable::Table {
            label: "gpt".to_string(),
            partitions: ["boot", "music", "photos", "root", "var", "esp"]
                .iter()
                .map(|n| Some(n.to_string()))
                .chain([None])
                .enumerate()
                .map(|(i, name)| OnDiskPartition {
                    node: format!("/dev/nvme1n1p{}", i + 1),
                    name,
                    size_bytes: None,
                })
                .collect(),
        };
        // Unnamed partitions are data too (Joakim, 1135).
        assert_eq!(
            t.protected(),
            ["music", "photos", "esp", "unnamed partition /dev/nvme1n1p7"]
        );
    }

    /// An MBR (or any non-GPT) table has no names: every partition on it is data, and so is a
    /// whole-disk signature. Only a drive with nothing on it holds no data.
    #[test]
    fn mbr_partitions_and_whole_disk_signatures_are_protected() {
        let dos = OnDiskTable::Table {
            label: "dos".to_string(),
            partitions: vec![OnDiskPartition {
                node: "/dev/nvme1n1p1".to_string(),
                name: None,
                size_bytes: None,
            }],
        };
        assert_eq!(dos.protected(), ["unnamed partition /dev/nvme1n1p1"]);
        assert_eq!(unrecognised().protected(), ["whole-disk signature: ext4"]);
        assert!(OnDiskTable::NoTable.protected().is_empty());
        assert!(gpt(&[]).protected().is_empty());
    }

    /// Joakim, 1135: unnamed partitions, MBR tables and whole-disk signatures on the other drive
    /// stop the run, Wipe all included, like a named data partition.
    #[rstest]
    #[case(ExistingDataPolicy::Preserve)]
    #[case(ExistingDataPolicy::WipeAll)]
    fn unnamed_mbr_and_signatures_on_the_other_drive_abort(#[case] policy: ExistingDataPolicy) {
        let unnamed = OnDiskTable::Table {
            label: "gpt".to_string(),
            partitions: vec![OnDiskPartition {
                node: "/dev/nvme1n1p1".to_string(),
                name: None,
                size_bytes: None,
            }],
        };
        let dos = OnDiskTable::Table {
            label: "dos".to_string(),
            partitions: vec![OnDiskPartition {
                node: "/dev/nvme1n1p1".to_string(),
                name: None,
                size_bytes: None,
            }],
        };
        for table in [unnamed, dos, unrecognised()] {
            let mut plan = dual_plan(false);
            let scan = vec![
                scanned("/dev/nvme0n1", OnDiskTable::NoTable),
                scanned("/dev/nvme1n1", table.clone()),
            ];
            assert!(
                matches!(
                    super::reconcile_plan(&mut plan, &scan, policy, None),
                    Err(LayoutError::DataOnOtherDrive { .. })
                ),
                "{table:?}"
            );
        }
    }

    /// Data on a planned drive where the plan does not expect it is refused as such: wiping
    /// that drive resolves it, unlike data on another drive.
    #[test]
    fn unexpected_data_on_the_planned_drive_is_refused_as_wipeable() {
        let mut plan = dual_plan(false);
        let scan = vec![
            scanned(
                "/dev/nvme0n1",
                OnDiskTable::Table {
                    label: "gpt".to_string(),
                    partitions: vec![OnDiskPartition {
                        node: "/dev/nvme0n1p1".to_string(),
                        name: None,
                        size_bytes: None,
                    }],
                },
            ),
            scanned("/dev/nvme1n1", OnDiskTable::NoTable),
        ];
        assert_eq!(
            reconcile_plan(&mut plan, &scan),
            Err(LayoutError::UnexpectedData {
                device: "/dev/nvme0n1".into(),
                labels: "unnamed partition /dev/nvme0n1p1".into(),
            })
        );
        // Wipe all of the planned drive replaces it.
        super::reconcile_plan(&mut plan, &scan, WIPE, None).unwrap();
    }

    // ── Wiping a drive the plan does not use (Joakim, 1135) ───────────────────

    fn other_drive_with_photos() -> Vec<ScannedDrive> {
        vec![
            scanned("/dev/nvme0n1", OnDiskTable::NoTable),
            scanned("/dev/nvme1n1", gpt_on("/dev/nvme1n1", &["photos"])),
        ]
    }

    fn confirmed(scan: &[ScannedDrive], device: &str) -> OtherDriveWipe {
        let drive = scan.iter().find(|d| d.device == device).unwrap();
        OtherDriveWipe {
            device: NvmeDisk::parse(device).unwrap(),
            fingerprint: drive_fingerprint(drive).unwrap(),
        }
    }

    #[rstest]
    #[case(ExistingDataPolicy::Preserve)]
    #[case(ExistingDataPolicy::WipeAll)]
    fn a_confirmed_wipe_of_the_other_drive_lets_the_run_go_on(#[case] policy: ExistingDataPolicy) {
        let scan = other_drive_with_photos();
        let wipe = confirmed(&scan, "/dev/nvme1n1");
        let mut plan = dual_plan(false);
        super::reconcile_plan(&mut plan, &scan, policy, Some(&wipe)).unwrap();
        // The plan itself is unchanged: the blank primary gets its five partitions, the other
        // drive none.
        assert_eq!(plan.planned_devices().len(), 5);
        assert!(matches!(
            &plan,
            PartitionPlan::DualDrive { secondary_partitions, .. } if secondary_partitions.is_empty()
        ));
    }

    #[test]
    fn a_wipe_confirmed_for_other_contents_is_refused() {
        let scan = other_drive_with_photos();
        let mut wipe = confirmed(&scan, "/dev/nvme1n1");
        wipe.fingerprint = drives_fingerprint(&[]);
        assert_eq!(
            super::reconcile_plan(
                &mut dual_plan(false),
                &scan,
                ExistingDataPolicy::Preserve,
                Some(&wipe)
            ),
            Err(LayoutError::WipeConfirmationStale {
                device: "/dev/nvme1n1".into()
            })
        );
        // The drive changed after the confirmation: refused too.
        let wipe = confirmed(&scan, "/dev/nvme1n1");
        let changed = vec![
            scanned("/dev/nvme0n1", OnDiskTable::NoTable),
            scanned("/dev/nvme1n1", gpt_on("/dev/nvme1n1", &["photos", "films"])),
        ];
        assert_eq!(
            check_other_wipe(&wipe, &changed, false),
            Err(LayoutError::WipeConfirmationStale {
                device: "/dev/nvme1n1".into()
            })
        );
    }

    #[test]
    fn an_other_drive_wipe_never_covers_a_planned_drive() {
        let scan = vec![
            scanned("/dev/nvme0n1", gpt(&["photos"])),
            scanned("/dev/nvme1n1", OnDiskTable::NoTable),
        ];
        let wipe = confirmed(&scan, "/dev/nvme0n1");
        assert_eq!(
            super::reconcile_plan(
                &mut dual_plan(false),
                &scan,
                ExistingDataPolicy::Preserve,
                Some(&wipe)
            ),
            Err(LayoutError::WipeOfPlannedDrive {
                device: "/dev/nvme0n1".into()
            })
        );
    }

    /// The planned drive's Wipe all never covers the other drive: without its own
    /// confirmation its data still stops the run.
    #[test]
    fn wipe_all_alone_never_wipes_the_other_drive() {
        let mut plan = dual_plan(false);
        assert!(matches!(
            super::reconcile_plan(&mut plan, &other_drive_with_photos(), WIPE, None),
            Err(LayoutError::DataOnOtherDrive { .. })
        ));
    }

    #[rstest]
    #[case(ExistingDataPolicy::Preserve)]
    #[case(ExistingDataPolicy::ReinstallOs)]
    #[case(ExistingDataPolicy::WipeAll)]
    fn an_unrelated_label_on_the_other_drive_aborts(#[case] policy: ExistingDataPolicy) {
        // MDMA's plan on the primary; the other drive holds a partition no profile declares.
        let mut plan = dual_plan(false);
        let scan = vec![
            scanned("/dev/nvme0n1", OnDiskTable::NoTable),
            scanned("/dev/nvme1n1", gpt_on("/dev/nvme1n1", &["photos"])),
        ];
        let err = super::reconcile_plan(&mut plan, &scan, policy, None).expect_err("must abort");
        assert!(
            matches!(&err, LayoutError::DataOnOtherDrive { labels, .. } if labels == "photos"),
            "{err:?}"
        );
    }

    // ── A drive's identity in its fingerprint ─────────────────────────────────

    #[test]
    fn drives_that_differ_only_in_identity_have_other_fingerprints() {
        let table = || gpt_on("/dev/nvme1n1", &["photos"]);
        let a = describe_drive(&scanned_as("/dev/nvme1n1", "SERIAL-A", table())).unwrap();
        let b = describe_drive(&scanned_as("/dev/nvme1n1", "SERIAL-B", table())).unwrap();
        assert_eq!(a.partitions, b.partitions);
        assert_ne!(
            drives_fingerprint(std::slice::from_ref(&a)),
            drives_fingerprint(std::slice::from_ref(&b))
        );
        // Two identical drives that swapped paths: the pair's fingerprint changes too.
        let before = [
            describe_drive(&scanned_as("/dev/nvme0n1", "SERIAL-A", gpt(&["x"]))).unwrap(),
            describe_drive(&scanned_as(
                "/dev/nvme1n1",
                "SERIAL-B",
                gpt_on("/dev/nvme1n1", &["x"]),
            ))
            .unwrap(),
        ];
        let after = [
            describe_drive(&scanned_as("/dev/nvme0n1", "SERIAL-B", gpt(&["x"]))).unwrap(),
            describe_drive(&scanned_as(
                "/dev/nvme1n1",
                "SERIAL-A",
                gpt_on("/dev/nvme1n1", &["x"]),
            ))
            .unwrap(),
        ];
        assert_ne!(drives_fingerprint(&before), drives_fingerprint(&after));
    }

    #[test]
    fn a_wipe_confirmed_for_one_drive_is_refused_on_its_twin_at_the_same_path() {
        let table = || gpt_on("/dev/nvme1n1", &["photos"]);
        let seen = vec![
            scanned("/dev/nvme0n1", OnDiskTable::NoTable),
            scanned_as("/dev/nvme1n1", "SERIAL-A", table()),
        ];
        let wipe = confirmed(&seen, "/dev/nvme1n1");
        // After a reboot the twin drive has that path.
        let swapped = vec![
            scanned("/dev/nvme0n1", OnDiskTable::NoTable),
            scanned_as("/dev/nvme1n1", "SERIAL-B", table()),
        ];
        assert_eq!(
            check_other_wipe(&wipe, &swapped, false),
            Err(LayoutError::WipeConfirmationStale {
                device: "/dev/nvme1n1".into()
            })
        );
    }

    #[test]
    fn a_drive_without_identity_is_never_fingerprinted() {
        let anonymous = ScannedDrive {
            device: "/dev/nvme1n1".into(),
            table: gpt_on("/dev/nvme1n1", &["photos"]),
            identity: None,
        };
        let no_identity = LayoutError::NoIdentity {
            device: "/dev/nvme1n1".into(),
        };
        assert_eq!(describe_drive(&anonymous), Err(no_identity.clone()));
        assert_eq!(drive_fingerprint(&anonymous), Err(no_identity));
        let wipe = confirmed(&other_drive_with_photos(), "/dev/nvme1n1");
        assert_eq!(
            check_other_wipe(&wipe, &[anonymous], false),
            Err(LayoutError::NoIdentity {
                device: "/dev/nvme1n1".into()
            })
        );
    }

    #[test]
    fn an_identity_needs_a_wwid_or_a_serial() {
        assert_eq!(DriveIdentity::from_sysfs(None, None), None);
        assert_eq!(DriveIdentity::from_sysfs(Some(" \n"), Some("")), None);
        let id = DriveIdentity::from_sysfs(Some("eui.0025\n"), Some("  S4X  \n")).unwrap();
        assert_eq!(id.to_string(), "wwid eui.0025, serial S4X");
        assert_eq!(
            DriveIdentity::from_sysfs(None, Some("S4X"))
                .unwrap()
                .to_string(),
            "serial S4X"
        );
    }

    // ── Wipe all bound to what the user saw, in stage 2 too ───────────────────

    fn unit_drives() -> ValidatedDrives {
        create_validated_drives(512, Some(512)).drives
    }

    /// What the page fingerprints for a Wipe all: the unit's drives that hold anything.
    fn page_fingerprint_of(scan: &[ScannedDrive]) -> DrivesFingerprint {
        let shown: Vec<ExistingDrive> = scan
            .iter()
            .filter(|d| !d.table.is_blank())
            .map(|d| describe_drive(d).unwrap())
            .collect();
        drives_fingerprint(&shown)
    }

    #[test]
    fn a_wipe_all_runs_only_against_the_fingerprint_the_user_confirmed() {
        let scan = vec![
            scanned(
                "/dev/nvme0n1",
                gpt(&["boot", "root", "var", "metadata", "music"]),
            ),
            scanned("/dev/nvme1n1", OnDiskTable::NoTable),
        ];
        let seen = page_fingerprint_of(&scan);
        // The page and stage 2 fingerprint the same drives the same way.
        assert_eq!(
            wipe_all_fingerprint(&unit_drives(), &scan),
            Ok(seen.clone())
        );
        assert_eq!(
            check_wipe_all(WIPE, Some(&seen), &unit_drives(), &scan),
            Ok(())
        );
        // Other policies need no confirmation.
        assert_eq!(
            check_wipe_all(ExistingDataPolicy::Preserve, None, &unit_drives(), &scan),
            Ok(())
        );
        assert_eq!(
            check_wipe_all(WIPE, None, &unit_drives(), &scan),
            Err(LayoutError::WipeAllUnconfirmed)
        );
        // The drive changed, or a twin drive now has its path: refused.
        let changed = vec![
            scanned("/dev/nvme0n1", gpt(&["boot", "root"])),
            scanned("/dev/nvme1n1", OnDiskTable::NoTable),
        ];
        let twin = vec![
            scanned_as(
                "/dev/nvme0n1",
                "TWIN",
                gpt(&["boot", "root", "var", "metadata", "music"]),
            ),
            scanned("/dev/nvme1n1", OnDiskTable::NoTable),
        ];
        for now in [changed, twin] {
            assert_eq!(
                check_wipe_all(WIPE, Some(&seen), &unit_drives(), &now),
                Err(LayoutError::WipeAllConfirmationStale)
            );
        }
    }

    /// A non-blank drive with no identity stops a Wipe all: it cannot be fingerprinted.
    #[test]
    fn a_drive_without_identity_stops_a_wipe_all() {
        let scan = vec![
            ScannedDrive {
                device: "/dev/nvme0n1".into(),
                table: gpt(&["boot"]),
                identity: None,
            },
            scanned("/dev/nvme1n1", OnDiskTable::NoTable),
        ];
        let any = DrivesFingerprint::parse("0123456789abcdef").unwrap();
        assert_eq!(
            check_wipe_all(WIPE, Some(&any), &unit_drives(), &scan),
            Err(LayoutError::NoIdentity {
                device: "/dev/nvme0n1".into()
            })
        );
        // A blank drive needs none: there is nothing on it to lose.
        let blank = vec![ScannedDrive {
            device: "/dev/nvme0n1".into(),
            table: OnDiskTable::NoTable,
            identity: None,
        }];
        let seen = page_fingerprint_of(&blank);
        assert_eq!(
            check_wipe_all(WIPE, Some(&seen), &unit_drives(), &blank),
            Ok(())
        );
    }

    /// Right before its table is written a drive must still be the drive it was.
    #[test]
    fn a_planned_drive_swapped_for_its_twin_is_refused_right_before_writing() {
        let scan = vec![
            scanned("/dev/nvme0n1", gpt(&["boot"])),
            scanned("/dev/nvme1n1", OnDiskTable::NoTable),
        ];
        let steps = decide_writes(&dual_plan(false), WIPE, None, reader(scan)).unwrap();
        let twin = vec![
            scanned_as("/dev/nvme0n1", "TWIN", gpt(&["boot"])),
            scanned("/dev/nvme1n1", OnDiskTable::NoTable),
        ];
        assert_eq!(
            recheck(&steps[0], WIPE, None, reader(twin)),
            Err(LayoutError::ChangedSincePlanning {
                device: "/dev/nvme0n1".into()
            })
        );
    }

    // ── Every change decided before the first one ─────────────────────────────

    fn reader(
        drives: Vec<ScannedDrive>,
    ) -> impl Fn(&str) -> std::result::Result<ScannedDrive, LayoutError> {
        move |device| {
            drives
                .iter()
                .find(|d| d.device == device)
                .cloned()
                .ok_or_else(|| LayoutError::Unreadable {
                    device: device.into(),
                    reason: "not found".into(),
                })
        }
    }

    #[test]
    fn the_other_drive_is_wiped_first_once_every_drive_is_checked() {
        let scan = other_drive_with_photos();
        let wipe = confirmed(&scan, "/dev/nvme1n1");
        let steps = decide_writes(
            &dual_plan(false),
            ExistingDataPolicy::Preserve,
            Some(&wipe),
            reader(scan.clone()),
        )
        .unwrap();
        assert_eq!(
            steps,
            [
                WriteStep::WipeOther {
                    device: "/dev/nvme1n1".into(),
                    destroyed: scan[1].table.destroyed_by_wipe("/dev/nvme1n1"),
                },
                WriteStep::WriteTable {
                    device: "/dev/nvme0n1".into(),
                    context: "primary",
                    destroyed: Vec::new(),
                    identity: scan[0].identity.clone(),
                },
            ]
        );
        for step in &steps {
            recheck(
                step,
                ExistingDataPolicy::Preserve,
                Some(&wipe),
                reader(scan.clone()),
            )
            .unwrap();
        }
    }

    /// A planned drive that is no longer writable refuses the run before the other drive is
    /// wiped: both drives are left untouched.
    #[test]
    fn a_planned_drive_that_changed_refuses_before_the_other_drive_is_wiped() {
        let scan = other_drive_with_photos();
        let wipe = confirmed(&scan, "/dev/nvme1n1");
        let now = vec![scanned("/dev/nvme0n1", gpt(&["new"])), scan[1].clone()];
        assert_eq!(
            decide_writes(
                &dual_plan(false),
                ExistingDataPolicy::Preserve,
                Some(&wipe),
                reader(now)
            ),
            Err(LayoutError::ChangedSincePlanning {
                device: "/dev/nvme0n1".into()
            })
        );
    }

    #[test]
    fn a_step_whose_drive_changed_after_the_decision_is_refused() {
        let scan = other_drive_with_photos();
        let wipe = confirmed(&scan, "/dev/nvme1n1");
        let steps = decide_writes(
            &dual_plan(false),
            ExistingDataPolicy::Preserve,
            Some(&wipe),
            reader(scan.clone()),
        )
        .unwrap();
        let changed = vec![
            scanned("/dev/nvme0n1", gpt(&["new"])),
            scanned("/dev/nvme1n1", gpt_on("/dev/nvme1n1", &["photos", "films"])),
        ];
        for step in &steps {
            assert!(
                recheck(
                    step,
                    ExistingDataPolicy::Preserve,
                    Some(&wipe),
                    reader(changed.clone())
                )
                .is_err(),
                "{step:?}"
            );
        }
    }

    /// Joakim, 1149: on a drive the plan does not use every partition is data, OS-named ones
    /// too. An old MDMA system drive in the unused slot stops even a Wipe all, until it is
    /// wiped on its own confirmation.
    #[rstest]
    #[case(ExistingDataPolicy::Preserve)]
    #[case(ExistingDataPolicy::WipeAll)]
    fn an_old_system_drive_in_the_unused_slot_stops_the_run(#[case] policy: ExistingDataPolicy) {
        let scan = vec![
            scanned("/dev/nvme0n1", OnDiskTable::NoTable),
            scanned(
                "/dev/nvme1n1",
                gpt_on("/dev/nvme1n1", &["boot", "root", "var"]),
            ),
        ];
        let mut plan = dual_plan(false);
        assert_eq!(
            super::reconcile_plan(&mut plan, &scan, policy, None),
            Err(LayoutError::DataOnOtherDrive {
                device: "/dev/nvme0n1".into(),
                other: "/dev/nvme1n1".into(),
                labels: "boot, root, var".into(),
            })
        );
        // Its own confirmation lets the run go on.
        let wipe = confirmed(&scan, "/dev/nvme1n1");
        super::reconcile_plan(&mut dual_plan(false), &scan, policy, Some(&wipe)).unwrap();
        // The wipe page lists all of it as data.
        let described = describe_drive(&scan[1]).unwrap();
        assert_eq!(described.all_data, ["boot", "root", "var"]);
        assert!(
            described.data.is_empty(),
            "as a planned drive it would hold no data"
        );
    }

    #[rstest]
    #[case(ExistingDataPolicy::Preserve)]
    #[case(ExistingDataPolicy::WipeAll)]
    fn an_empty_drive_in_the_unused_slot_still_passes(#[case] policy: ExistingDataPolicy) {
        for empty in [OnDiskTable::NoTable, gpt_on("/dev/nvme1n1", &[])] {
            let scan = vec![
                scanned("/dev/nvme0n1", OnDiskTable::NoTable),
                scanned("/dev/nvme1n1", empty),
            ];
            super::reconcile_plan(&mut dual_plan(false), &scan, policy, None).unwrap();
        }
    }

    /// The drives the page says a wipe repartitions are the drives the plan gives partitions.
    #[test]
    fn repartitioned_drives_are_the_plans_drives() {
        let fixed: Vec<DataPartition> = mdma_partitions()
            .into_iter()
            .filter(|p| !p.is_rest())
            .collect();
        for data in [mdma_partitions(), fixed] {
            for (primary, secondary) in [
                (512, None),
                (512, Some(512)),
                (730, Some(512)),
                (768, Some(512)),
                (2048, Some(512)),
            ] {
                let input = create_validated_drives(primary, secondary);
                let plan = build_partition_plan(&input, &data).unwrap();
                let planned: Vec<String> = expected_labels(&plan)
                    .into_iter()
                    .filter(|(_, labels)| !labels.is_empty())
                    .map(|(device, _)| device)
                    .collect();
                assert_eq!(
                    repartitioned_drives(&input.drives, &data),
                    planned,
                    "{primary} {secondary:?}"
                );
            }
        }
        // No plan for a drive too small: nothing would be repartitioned.
        let small = create_validated_drives(100, None);
        assert!(repartitioned_drives(&small.drives, &mdma_partitions()).is_empty());
    }

    /// MDMA's profile on a provisioned node: its own layout is found, nothing is planned and
    /// nothing is refused.
    #[test]
    fn the_mdma_profile_on_a_provisioned_node_changes_nothing() {
        let mut plan =
            build_partition_plan(&create_validated_drives(512, None), &mdma_partitions()).unwrap();
        let scan = vec![scanned(
            "/dev/nvme0n1",
            gpt(&["boot", "root", "var", "metadata", "music"]),
        )];
        reconcile_plan(&mut plan, &scan).unwrap();
        assert!(plan.planned_devices().is_empty());
    }

    /// Without a rest partition the fixed ones follow the OS partitions and a second drive
    /// stays empty.
    #[test]
    fn a_profile_without_a_rest_partition_leaves_the_rest_unpartitioned() {
        let fixed: Vec<DataPartition> = mdma_partitions()
            .into_iter()
            .filter(|p| !p.is_rest())
            .collect();
        let plan = build_partition_plan(&create_validated_drives(512, Some(512)), &fixed).unwrap();
        let (primary, secondary) = get_partition_info(&plan);
        assert_eq!(
            primary,
            [("/boot", 0), ("/", 16), ("/var", 8), ("/metadata", 12)]
                .map(|(m, gb)| (m.to_string(), gb))
        );
        assert_eq!(secondary, Some(vec![]));
    }

    /// The profile's minimum of the rest partition refuses a drive too small for it.
    #[test]
    fn a_single_drive_too_small_for_the_rest_partition_is_refused() {
        // 236 - 16 - 8 - 12 = 200: just enough; one less is refused.
        assert!(
            build_partition_plan(&create_validated_drives(236, None), &mdma_partitions()).is_ok()
        );
        let err = build_partition_plan(&create_validated_drives(235, None), &mdma_partitions())
            .unwrap_err()
            .to_string();
        assert!(err.contains("need at least 200GB for /music"), "{err}");
    }

    // ── Reading sfdisk output ─────────────────────────────────────────────────

    const SFDISK_JSON: &str = r#"{
        "partitiontable": {
            "label": "gpt",
            "id": "1B2C3D4E-0000-0000-0000-000000000000",
            "device": "/dev/nvme0n1",
            "unit": "sectors",
            "firstlba": 34,
            "lastlba": 1000000,
            "sectorsize": 512,
            "partitions": [
                {"node": "/dev/nvme0n1p1", "start": 2048, "size": 1048576,
                 "type": "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7", "name": "boot"},
                {"node": "/dev/nvme0n1p2", "start": 1050624, "size": 33554432,
                 "type": "0FC63DAF-8483-4772-8E79-3D69D8477DE4", "name": "root"}
            ]
        }
    }"#;

    #[test]
    fn parse_sfdisk_reads_gpt_names() {
        let table = parse_sfdisk("/dev/nvme0n1", true, SFDISK_JSON.as_bytes(), "").unwrap();
        let OnDiskTable::Table { label, partitions } = table else {
            panic!("expected a table");
        };
        assert_eq!(label, "gpt");
        let found: Vec<(&str, Option<&str>)> = partitions
            .iter()
            .map(|p| (p.node.as_str(), p.name.as_deref()))
            .collect();
        assert_eq!(
            found,
            vec![
                ("/dev/nvme0n1p1", Some("boot")),
                ("/dev/nvme0n1p2", Some("root"))
            ]
        );
        // 1048576 sectors of 512 bytes = 512 MiB
        assert_eq!(partitions[0].size_bytes, Some(512 * 1024 * 1024));
        assert!(partitions[0].describe().contains("512 MB"));
    }

    #[test]
    fn parse_sfdisk_gpt_without_partitions_is_empty() {
        let json = r#"{"partitiontable": {"label": "gpt", "device": "/dev/nvme0n1"}}"#;
        let table = parse_sfdisk("/dev/nvme0n1", true, json.as_bytes(), "").unwrap();
        assert!(table.is_blank());
    }

    // ── Whole-disk signatures (no table is not necessarily blank) ─────────────

    #[test]
    fn signature_probe_empty_output_is_no_signature() {
        assert_eq!(
            interpret_signature_probe("/dev/nvme0n1", true, "\n", ""),
            Ok(None)
        );
    }

    #[test]
    fn signature_probe_lists_signatures() {
        assert_eq!(
            interpret_signature_probe("/dev/nvme0n1", true, "crypto_LUKS\n", ""),
            Ok(Some("crypto_LUKS".to_string()))
        );
    }

    #[test]
    fn no_table_with_signature_is_not_blank() {
        let t = combine_with_signature(OnDiskTable::NoTable, Some("ext4".to_string()));
        assert_eq!(
            t,
            OnDiskTable::Unrecognised {
                signature: "ext4".to_string()
            }
        );
        assert!(!t.is_blank());
        assert!(combine_with_signature(OnDiskTable::NoTable, None).is_blank());
        // A real table is never overridden by the probe.
        assert_eq!(
            combine_with_signature(gpt(&["boot"]), Some("gpt".into())),
            gpt(&["boot"])
        );
    }

    fn unrecognised() -> OnDiskTable {
        OnDiskTable::Unrecognised {
            signature: "ext4".to_string(),
        }
    }

    #[rstest]
    #[case(ExistingDataPolicy::Preserve)]
    #[case(ExistingDataPolicy::ReinstallOs)]
    fn reconcile_whole_disk_signature_is_refused(#[case] policy: ExistingDataPolicy) {
        let err = super::reconcile(
            "/dev/nvme0n1",
            &planned(&full_layout()),
            &unrecognised(),
            &[],
            policy,
        )
        .expect_err("a disk with a signature is not blank");
        assert!(matches!(err, LayoutError::Unrecognised { .. }));
        assert!(err.to_string().contains("no data was changed"));
    }

    #[test]
    fn reconcile_whole_disk_signature_is_destroyed_by_wipe_all() {
        let action = super::reconcile(
            "/dev/nvme0n1",
            &planned(&full_layout()),
            &unrecognised(),
            &[],
            ExistingDataPolicy::WipeAll,
        )
        .unwrap();
        let ReconcileAction::WipeAndCreate { destroyed } = action else {
            panic!("expected WipeAndCreate");
        };
        assert_eq!(destroyed.len(), 1);
        assert_eq!(destroyed[0].node, "/dev/nvme0n1");
        assert!(destroyed[0].describe().contains("ext4"));
    }

    // ── WipeAll ───────────────────────────────────────────────────────────────

    const WIPE: ExistingDataPolicy = ExistingDataPolicy::WipeAll;

    #[test]
    fn wipe_all_on_existing_layout_returns_wipe_and_create_listing_destroyed() {
        let on_disk = gpt(&["boot", "root", "var", "metadata", "music"]);
        let action = super::reconcile(
            "/dev/nvme0n1",
            &planned(&full_layout()),
            &on_disk,
            &[],
            WIPE,
        )
        .unwrap();
        let OnDiskTable::Table { partitions, .. } = &on_disk else {
            unreachable!()
        };
        assert_eq!(
            action,
            ReconcileAction::WipeAndCreate {
                destroyed: partitions.clone()
            }
        );
    }

    #[test]
    fn wipe_all_on_incompatible_and_dos_layouts_wipes() {
        for on_disk in [
            gpt(&["root", "var", "metadata", "music"]),
            OnDiskTable::Table {
                label: "dos".to_string(),
                partitions: vec![OnDiskPartition {
                    node: "/dev/nvme0n1p1".to_string(),
                    name: None,
                    size_bytes: None,
                }],
            },
        ] {
            assert!(matches!(
                super::reconcile(
                    "/dev/nvme0n1",
                    &planned(&full_layout()),
                    &on_disk,
                    &[],
                    WIPE
                ),
                Ok(ReconcileAction::WipeAndCreate { .. })
            ));
        }
    }

    #[test]
    fn wipe_all_on_blank_drive_just_creates() {
        assert_eq!(
            super::reconcile(
                "/dev/nvme0n1",
                &planned(&full_layout()),
                &OnDiskTable::NoTable,
                &[],
                WIPE
            ),
            Ok(ReconcileAction::CreateAll)
        );
    }

    #[test]
    fn wipe_all_still_aborts_on_music_on_unexpected_other_drive() {
        let foreign = vec![ForeignData {
            device: "/dev/nvme1n1".to_string(),
            labels: vec!["music".to_string()],
        }];
        let on_disk = gpt(&["boot", "root"]);
        assert!(matches!(
            super::reconcile(
                "/dev/nvme0n1",
                &planned(&full_layout()),
                &on_disk,
                &foreign,
                WIPE
            ),
            Err(LayoutError::DataOnOtherDrive { .. })
        ));
    }

    #[test]
    fn wipe_all_plan_with_unreadable_target_aborts() {
        let mut plan = dual_plan(true);
        let scan = vec![scanned("/dev/nvme1n1", OnDiskTable::NoTable)];
        assert!(matches!(
            super::reconcile_plan(&mut plan, &scan, WIPE, None),
            Err(LayoutError::Unreadable { .. })
        ));
    }

    #[test]
    fn wipe_all_plan_wipes_target_drives_data_but_not_other_drives() {
        // Primary holds old music (the user wants it gone); secondary is a
        // planned target too and also gets wiped.
        let mut plan = dual_plan(true);
        let scan = vec![
            scanned(
                "/dev/nvme0n1",
                gpt(&["boot", "root", "var", "metadata", "music"]),
            ),
            scanned("/dev/nvme1n1", gpt_on("/dev/nvme1n1", &["music"])),
        ];
        super::reconcile_plan(&mut plan, &scan, WIPE, None).unwrap();
        // Everything stays Planned: all of it will be created (and formatted).
        assert_eq!(plan.planned_devices().len(), 5);
    }

    #[test]
    fn wipe_all_plan_aborts_when_music_is_on_a_drive_not_being_repartitioned() {
        // dual_plan(false): music planned on primary, secondary left alone.
        // Secondary carries music: not a target, so it must abort even though
        // the user chose WipeAll.
        let mut plan = dual_plan(false);
        let scan = vec![
            scanned("/dev/nvme0n1", gpt(&["boot", "root"])),
            scanned("/dev/nvme1n1", gpt_on("/dev/nvme1n1", &["music"])),
        ];
        assert!(matches!(
            super::reconcile_plan(&mut plan, &scan, WIPE, None),
            Err(LayoutError::DataOnOtherDrive { .. })
        ));
    }

    #[test]
    fn preserve_plan_with_data_on_planned_target_but_wrong_drive_still_aborts() {
        // Without WipeAll, music sitting on a drive where the plan does not
        // expect it aborts, targets included.
        let mut plan = dual_plan(true); // primary: OS only
        let scan = vec![
            scanned(
                "/dev/nvme0n1",
                gpt(&["boot", "root", "var", "metadata", "music"]),
            ),
            scanned("/dev/nvme1n1", OnDiskTable::NoTable),
        ];
        assert!(
            super::reconcile_plan(&mut plan, &scan, ExistingDataPolicy::ReinstallOs, None).is_err()
        );
    }

    #[rstest]
    #[case(ExistingDataPolicy::Preserve)]
    #[case(ExistingDataPolicy::ReinstallOs)]
    fn write_guard_refuses_drive_with_partitions_without_wipe_all(
        #[case] policy: ExistingDataPolicy,
    ) {
        assert!(matches!(
            partitions_to_destroy("/dev/nvme0n1", &gpt(&["music"]), policy),
            Err(LayoutError::ChangedSincePlanning { .. })
        ));
        assert!(matches!(
            partitions_to_destroy("/dev/nvme0n1", &unrecognised(), policy),
            Err(LayoutError::ChangedSincePlanning { .. })
        ));
        assert_eq!(
            partitions_to_destroy("/dev/nvme0n1", &OnDiskTable::NoTable, policy),
            Ok(Vec::new())
        );
    }

    #[test]
    fn write_guard_lists_everything_destroyed_under_wipe_all() {
        let destroyed =
            partitions_to_destroy("/dev/nvme0n1", &gpt(&["metadata", "music"]), WIPE).unwrap();
        assert_eq!(destroyed.len(), 2);
        assert_eq!(destroyed[1].name.as_deref(), Some("music"));
    }

    #[test]
    fn partition_description_names_label_and_size() {
        let p = OnDiskPartition {
            node: "/dev/nvme0n1p5".to_string(),
            name: Some("music".to_string()),
            size_bytes: Some(3 * 1024 * 1024 * 1024),
        };
        assert_eq!(p.describe(), "/dev/nvme0n1p5 (label: music, size: 3072 MB)");
    }

    // ── All-or-nothing table writes ───────────────────────────────────────────

    #[test]
    fn count_to_create_all_planned_or_all_existing() {
        let all_planned = planned(&full_layout());
        assert_eq!(count_to_create("/dev/nvme0n1", &all_planned), Ok(5));

        let all_exist: Vec<PartitionState> = all_planned
            .iter()
            .map(|s| PartitionState::Exists(s.partition().clone()))
            .collect();
        assert_eq!(count_to_create("/dev/nvme0n1", &all_exist), Ok(0));
        assert_eq!(count_to_create("/dev/nvme0n1", &[]), Ok(0));
    }

    #[test]
    fn count_to_create_refuses_a_mix() {
        let mut mixed = planned(&full_layout());
        mixed[0] = PartitionState::Exists(mixed[0].partition().clone());
        assert!(matches!(
            count_to_create("/dev/nvme0n1", &mixed),
            Err(LayoutError::PartiallyExisting { .. })
        ));
    }

    #[test]
    fn parse_sfdisk_no_partition_table_is_empty_disk() {
        let table = parse_sfdisk(
            "/dev/nvme0n1",
            false,
            b"",
            "sfdisk: /dev/nvme0n1: does not contain a recognized partition table",
        )
        .unwrap();
        assert_eq!(table, OnDiskTable::NoTable);
    }

    #[test]
    fn parse_sfdisk_other_failure_is_an_error_not_an_empty_disk() {
        let err: LayoutError = parse_sfdisk(
            "/dev/nvme0n1",
            false,
            b"",
            "sfdisk: cannot open /dev/nvme0n1: Device or resource busy",
        )
        .expect_err("a failed read must abort")
        .into();
        assert!(matches!(err, LayoutError::Unreadable { .. }));
        assert!(err.to_string().contains("left untouched"));
    }

    #[test]
    fn parse_sfdisk_garbage_is_an_error() {
        assert!(parse_sfdisk("/dev/nvme0n1", true, b"not json", "").is_err());
        assert!(parse_sfdisk("/dev/nvme0n1", true, b"", "").is_err());
    }

    // ── sfdisk GPT type GUID tests ────────────────────────────────────────────

    /// Boot partition must use the Microsoft Basic Data GUID so Pi 5 firmware
    /// treats it as a NVMe boot candidate.
    #[test]
    fn sfdisk_boot_partition_uses_microsoft_basic_data_guid() {
        let partitions = planned(&[
            MountPoint::Os(OsMount::Boot),
            MountPoint::Os(OsMount::Root),
            MountPoint::Os(OsMount::Var),
        ]);

        let output = build_sfdisk_input(&partitions);

        // Boot partition must carry the Microsoft Basic Data GUID
        assert!(
            output.contains("EBD0A0A2-B9E5-4433-87C0-68B6B72699C7"),
            "boot partition must use Microsoft Basic Data GUID, got:\n{}",
            output
        );

        // Non-boot partitions must use plain linux type
        let non_boot_lines: Vec<&str> = output
            .lines()
            .filter(|l| l.contains("name=root") || l.contains("name=var"))
            .collect();
        assert!(
            !non_boot_lines.is_empty(),
            "expected root/var lines in sfdisk output"
        );
        for line in &non_boot_lines {
            assert!(
                line.contains("type=linux"),
                "non-boot partition should have type=linux, got: {}",
                line
            );
        }
    }

    /// The boot partition line must NOT contain the generic linux type.
    #[test]
    fn sfdisk_boot_partition_does_not_use_linux_type() {
        let partitions = planned(&[MountPoint::Os(OsMount::Boot)]);

        let output = build_sfdisk_input(&partitions);

        let boot_line = output
            .lines()
            .find(|l| l.contains("name=boot"))
            .expect("expected a boot line");
        assert!(
            !boot_line.contains("type=linux"),
            "boot partition must not have type=linux, got: {}",
            boot_line
        );
    }
}
