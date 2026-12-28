// bases/beacon/src/provisioning/mod.rs
//! Provisioning system for MDMA units using plan-then-execute architecture

use crate::actions::{Action, ProvisioningPlan};
use crate::error::Result;
use crate::hardware::HardwareInfo;
use crate::provisioning::types::CompletedPartitionPlan;
use node_profile::NodeInstall;
use tokio::sync::mpsc;

pub mod types;

mod stage0_safety;
mod stage1_validate;
mod stage2_partition;
mod stage3_format;
mod stage4_install;
mod stage5_configure;
mod stage6_finalize;

pub use stage0_safety::CheckRaspberryPiAction;
pub use stage1_validate::ValidateHardwareAction;
pub use stage2_partition::{
    describe_existing_drives, drives_fingerprint, repartitioned_drives, ExistingDrive, LayoutError,
    PartitionDrivesAction,
};
pub use stage3_format::FormatPartitionsAction;
pub use stage4_install::InstallSystemAction;
pub use stage5_configure::ConfigureSystemAction;
pub use stage6_finalize::FinalizeProvisioningAction;

pub use types::{DriveInfo, ProvisionConfig, ProvisionedSystem, UnitType, ValidatedDrives};

/// Build a provisioning plan for the given configuration and hardware
///
/// This function creates a type-safe plan that can be displayed to the user
/// before execution. The type system ensures stages are chained correctly.
/// `install` is what the node profiles add to the base system (ADR-071): there is
/// none without an installed profile, so a beacon without one never gets here.
pub async fn build_provisioning_plan(
    config: ProvisionConfig,
    hardware: HardwareInfo,
    install: NodeInstall,
    execution_mode: crate::actions::ExecutionMode,
) -> Result<ProvisioningPlan> {
    // Stage 0: Safety check
    let check_pi = CheckRaspberryPiAction { execution_mode };
    let stage0 = check_pi.plan(&hardware).await?;

    // Stage 1: Validate hardware
    let validate = ValidateHardwareAction {
        config: config.clone(),
    };
    let stage1 = validate.plan(&stage0.assumed_output).await?;

    // Stage 2: Partition drives
    let partition = PartitionDrivesAction {
        data: install.partitions().to_vec(),
    };
    let stage2 = partition.plan(&stage1.assumed_output).await?;

    // Stage 3: Format partitions
    let format = FormatPartitionsAction;
    let stage3 = format.plan(&stage2.assumed_output).await?;

    // Stage 4: Install system
    let install_system = InstallSystemAction;
    let stage4 = install_system.plan(&stage3.assumed_output).await?;

    // Stage 5: Configure system
    let configure = ConfigureSystemAction { install };
    let stage5 = configure.plan(&stage4.assumed_output).await?;

    // Stage 6: Finalize
    let finalize = FinalizeProvisioningAction;
    let stage6 = finalize.plan(&stage5.assumed_output).await?;

    // Build the plan - type system enforces correct chaining!
    let plan = ProvisioningPlan::new(stage0)
        .append(stage1)
        .append(stage2)
        .append(stage3)
        .append(stage4)
        .append(stage5)
        .append(stage6);

    Ok(plan)
}

/// Execute the provisioning pipeline, emitting progress via `tracing`.
///
/// The `log_tx` broadcast channel is intentionally absent — all progress is
/// now emitted via `tracing::info!` / `tracing::error!` so it lands on disk
/// through svlogd. Step 3 of the logging redesign will wire the UI's `/stream`
/// endpoint to tail that file instead.
pub async fn provision_system(
    config: ProvisionConfig,
    hardware: HardwareInfo,
    install: NodeInstall,
    execution_mode: crate::actions::ExecutionMode,
) -> Result<ProvisionedSystem> {
    use crate::actions::ExecutionProgress;

    // Build the plan
    let plan =
        build_provisioning_plan(config.clone(), hardware.clone(), install, execution_mode).await?;

    // Show plan summary
    tracing::info!("📋 Provisioning Plan:");
    for summary in plan.summary() {
        tracing::info!("  {} - {}", summary.id, summary.description);
        tracing::info!("    {}", summary.details);
    }

    // Check execution mode
    if execution_mode == crate::actions::ExecutionMode::DryRun {
        tracing::info!("✅ Dry-run complete - no changes made");

        // In dry-run mode, build a mock ProvisionedSystem representing what WOULD be created
        return build_provisioned_system_from_hardware(&config, &hardware);
    }

    // Execute with progress feedback
    let (progress_tx, mut progress_rx) = mpsc::channel(100);

    // Spawn execution task
    let execution_handle = tokio::spawn(async move { plan.execute(progress_tx).await });

    // Forward progress to tracing
    while let Some(progress) = progress_rx.recv().await {
        match progress {
            ExecutionProgress::Started { id: _, description } => {
                tracing::info!("🚀 Starting: {}", description);
            }
            ExecutionProgress::Progress { id: _, message } => {
                tracing::info!("   {}", message);
            }
            ExecutionProgress::Complete { id, summary } => {
                if let Some(summary) = summary {
                    tracing::info!("✅ Complete: {}", summary);
                } else {
                    tracing::info!("✅ Complete: {}", id);
                }
            }
            ExecutionProgress::Failed { id, error } => {
                tracing::error!("❌ Failed: {} - {}", id, error);
            }
        }
    }

    // Wait for execution to complete
    execution_handle
        .await
        .map_err(|e| {
            crate::error::BeaconError::Provisioning(format!("Execution task panicked: {}", e))
        })?
        .map_err(|e| crate::error::BeaconError::Provisioning(format!("Execution failed: {}", e)))?;

    tracing::info!("✅ Provisioning complete!");

    // TODO: In real implementation, need to return actual ProvisionedSystem
    // For now, since stages are stubs, build a mock result
    build_provisioned_system_from_hardware(&config, &hardware)
}

/// Build a mock `ProvisionedSystem` from config and hardware info.
///
/// Used in both dry-run mode (to represent what would be created) and after
/// real execution (since stages are currently stubs that do not return typed
/// output yet).
fn build_provisioned_system_from_hardware(
    config: &ProvisionConfig,
    hardware: &HardwareInfo,
) -> Result<types::ProvisionedSystem> {
    let drives = match config.unit_type {
        UnitType::Mdma909 => {
            if hardware.nvme_drives.len() >= 2 {
                ValidatedDrives::TwoDrives(
                    DriveInfo {
                        device: hardware.nvme_drives[0].device.clone(),
                        size_bytes: hardware.nvme_drives[0].capacity,
                        model: hardware.nvme_drives[0]
                            .model
                            .clone()
                            .unwrap_or_else(|| "Unknown".to_string()),
                    },
                    DriveInfo {
                        device: hardware.nvme_drives[1].device.clone(),
                        size_bytes: hardware.nvme_drives[1].capacity,
                        model: hardware.nvme_drives[1]
                            .model
                            .clone()
                            .unwrap_or_else(|| "Unknown".to_string()),
                    },
                )
            } else if !hardware.nvme_drives.is_empty() {
                ValidatedDrives::OneDrive(DriveInfo {
                    device: hardware.nvme_drives[0].device.clone(),
                    size_bytes: hardware.nvme_drives[0].capacity,
                    model: hardware.nvme_drives[0]
                        .model
                        .clone()
                        .unwrap_or_else(|| "Unknown".to_string()),
                })
            } else {
                return Err(crate::error::BeaconError::Hardware(
                    "No NVMe drives found".to_string(),
                ));
            }
        }
        _ => {
            if hardware.nvme_drives.is_empty() {
                return Err(crate::error::BeaconError::Hardware(
                    "No NVMe drives found".to_string(),
                ));
            }
            ValidatedDrives::OneDrive(DriveInfo {
                device: hardware.nvme_drives[0].device.clone(),
                size_bytes: hardware.nvme_drives[0].capacity,
                model: hardware.nvme_drives[0]
                    .model
                    .clone()
                    .unwrap_or_else(|| "Unknown".to_string()),
            })
        }
    };

    let formatted = types::FormattedSystem {
        partitioned: types::CompletedPartitionedDrives {
            validated: types::ValidatedHardware {
                config: config.clone(),
                drives: drives.clone(),
            },
            plan: match drives {
                ValidatedDrives::OneDrive(device) => CompletedPartitionPlan::SingleDrive {
                    device,
                    partitions: vec![],
                },
                ValidatedDrives::TwoDrives(primary_device, secondary_device) => {
                    CompletedPartitionPlan::DualDrive {
                        primary_device,
                        primary_partitions: vec![],
                        secondary_device,
                        secondary_partitions: vec![],
                    }
                }
            },
            created: vec![],
        },
        format_actions: vec![],
    };

    let mounted = types::MountedPartitions {
        formatted,
        mount_root: std::path::PathBuf::from("/mnt/mdma-install"),
        partitions: vec![],
    };

    let installed = types::InstalledPackages {
        mounted,
        packages: vec!["base-system".to_string()],
    };

    let fstab_configured = types::ConfiguredFstab { installed };

    let configured = types::ConfiguredSystem { fstab_configured };

    Ok(types::ProvisionedSystem { configured })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::NvmeDrive;
    use crate::provisioning::types::UnitType;
    use crate::types::{DevicePath, Hostname, SshPublicKeys};
    use storage_primitives::StorageCapacity;

    fn mock_hardware() -> HardwareInfo {
        HardwareInfo {
            model: "Raspberry Pi 5 Model B".to_string(),
            nvme_drives: vec![NvmeDrive {
                device: DevicePath::from("/dev/nvme0n1"),
                capacity: StorageCapacity::from(512_000_000_000u64),
                model: Some("Test NVMe".to_string()),
                is_formatted: false,
            }],
            memory_mb: Some(8192),
            serial: Some("test123".to_string()),
        }
    }

    fn mock_config() -> ProvisionConfig {
        ProvisionConfig {
            hostname: Hostname::new("test-909".to_string()).unwrap(),
            unit_type: UnitType::Mdma909,
            ssh_keys: SshPublicKeys::parse("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA96k1y1Y1326DtI4csBGXSqu57wjNuBYEkyjUQ3uS7x mdma-pi-access").unwrap(),
            console_password: None,
            existing_data: crate::types::ExistingDataPolicy::Preserve,
            wifi: crate::types::WifiSetup::None,
            wipe_other: None,
            wipe_all_fingerprint: None,
        }
    }

    /// A file's code up to its test module (`#[cfg(test)]` then `mod tests`), not up to the
    /// first `#[cfg(test)]` item, which may be a helper in the middle of the file.
    pub(crate) fn without_test_module(code: &str) -> &str {
        let mut from = 0;
        while let Some(at) = code[from..].find("#[cfg(test)]") {
            let at = from + at;
            let after = code[at + "#[cfg(test)]".len()..].trim_start();
            if after.starts_with("mod tests") {
                return &code[..at];
            }
            from = at + 1;
        }
        code
    }

    #[test]
    fn the_scan_stops_at_the_test_module_not_at_a_test_helper() {
        let code = "a\n#[cfg(test)]\npub fn helper() {}\nb\n#[cfg(test)]\nmod tests {\nc\n}\n";
        assert_eq!(
            without_test_module(code),
            "a\n#[cfg(test)]\npub fn helper() {}\nb\n"
        );
        assert_eq!(without_test_module("no tests"), "no tests");
    }

    /// The beacon knows nothing about music (#276): the data partitions are the profiles'. The
    /// code of the partition, format and mount stages, and the types they share, names none of
    /// MDMA's (stage 5 has its own scan for packages and services).
    #[test]
    fn the_disk_stages_name_no_data_partition() {
        let sources = [
            ("stage1_validate.rs", include_str!("stage1_validate.rs")),
            ("stage2_partition.rs", include_str!("stage2_partition.rs")),
            ("stage3_format.rs", include_str!("stage3_format.rs")),
            ("stage4_install.rs", include_str!("stage4_install.rs")),
            ("stage6_finalize.rs", include_str!("stage6_finalize.rs")),
            ("provisioning/types.rs", include_str!("types.rs")),
            ("provisioning/mod.rs", include_str!("mod.rs")),
            ("types.rs", include_str!("../types.rs")),
            ("block_devices.rs", include_str!("../block_devices.rs")),
        ];
        for (file, code) in sources {
            let code = without_test_module(code).to_lowercase();
            assert!(
                code.lines().count() > 50,
                "{file}: only {} lines scanned",
                code.lines().count()
            );
            for name in ["music", "metadata", "cache", "303"] {
                assert!(!code.contains(name), "{file} names {name}");
            }
        }
    }

    #[tokio::test]
    async fn plan_builds_successfully() {
        // Note: This test will fail if not on Pi (stage0 checks /proc/cpuinfo)
        // That's intentional - the safety check is working!
        let config = mock_config();
        let hardware = mock_hardware();

        let profile = node_profile::Profile::parse(
            node_profile::ProfileName::new("test").unwrap(),
            "packages = [\"a\"]",
        )
        .unwrap();
        let install = node_profile::merge(vec![profile], &node_profile::Reserved::default())
            .unwrap()
            .select(&[])
            .unwrap();

        let result = build_provisioning_plan(
            config,
            hardware,
            install,
            crate::actions::ExecutionMode::DryRun,
        )
        .await;

        // On non-Pi systems, expect the safety check to fail. Where it passes,
        // the mock drive does not exist, so stage 2 must refuse (it never
        // mistakes an unreadable disk for an empty one).
        if result.is_err() {
            let err = result.unwrap_err().to_string();
            assert!(
                err.contains("Raspberry Pi") || err.contains("Cannot read the partition table"),
                "unexpected error: {err}"
            );
        }
    }
}
