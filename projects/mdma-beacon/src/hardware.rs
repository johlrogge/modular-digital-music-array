//! Hardware detection module
//!
//! Uses consolidated types from crate::types and storage_primitives.

use crate::error::{BeaconError, Result};
use crate::types::{ByteSize, DevicePath, DriveIdentity};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tokio::fs;
use tokio::process::Command;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NvmeDrive {
    pub device: DevicePath,
    pub capacity: ByteSize,
    pub model: Option<String>,
    pub is_formatted: bool,
    /// Who the drive is (sysfs WWID and serial); `None` when sysfs names neither.
    pub identity: Option<DriveIdentity>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HardwareInfo {
    pub model: String,
    pub serial: Option<String>,
    pub memory_mb: Option<u64>,
    pub nvme_drives: Vec<NvmeDrive>,
}

/// Detect all NVMe drives in the system
pub async fn detect_nvme_drives() -> Result<Vec<NvmeDrive>> {
    let mut drives = Vec::new();

    // Try nvme0n1, nvme1n1, nvme2n1, etc. until we don't find any
    for i in 0..10 {
        // Support up to 10 NVMe drives (plenty for our use case)
        let device_path = format!("/dev/nvme{}n1", i);

        // Check if device exists
        if !Path::new(&device_path).exists() {
            // No more drives found
            if i == 0 {
                tracing::warn!("No NVMe drives detected (this is normal on development machines)");
            }
            break;
        }

        tracing::info!("Found NVMe drive: {}", device_path);

        // Get capacity using lsblk (doesn't need sudo)
        let capacity = match get_device_capacity(&device_path).await {
            Ok(cap) => cap,
            Err(e) => {
                tracing::warn!(
                    "Could not get capacity for {}: {} - skipping",
                    device_path,
                    e
                );
                continue;
            }
        };

        // Check if formatted by looking for existing partitions
        let is_formatted = has_partitions(&device_path).await.unwrap_or(false);

        // Try to get model name
        let nvme_name = format!("nvme{}", i);
        let model = get_device_model(&nvme_name).await.ok();

        // Use validated DevicePath constructor
        let device = DevicePath::new(device_path)
            .map_err(|e| BeaconError::Hardware(format!("Invalid device path: {}", e)))?;

        let identity = crate::block_devices::read_identity(device.as_str());
        drives.push(NvmeDrive {
            device,
            capacity: ByteSize::new(capacity),
            model,
            is_formatted,
            identity,
        });
    }

    tracing::info!("Detected {} NVMe drive(s)", drives.len());

    Ok(drives)
}

async fn get_device_capacity(device: &str) -> Result<u64> {
    // Use lsblk instead of blockdev - doesn't require sudo
    let output = Command::new("lsblk")
        .args(["-b", "-d", "-n", "-o", "SIZE", device])
        .output()
        .await
        .map_err(|e| BeaconError::command_failed("lsblk", e))?;

    if !output.status.success() {
        return Err(BeaconError::CommandExitCode {
            command: format!("lsblk -b -d -n -o SIZE {}", device),
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        });
    }

    let size_str = String::from_utf8_lossy(&output.stdout);
    size_str
        .trim()
        .parse()
        .map_err(|e| BeaconError::Hardware(format!("invalid size format: {}", e)))
}

async fn has_partitions(device: &str) -> Result<bool> {
    // Check if device has partition table by looking for partition entries
    let output = Command::new("blkid")
        .arg(device)
        .output()
        .await
        .map_err(|e| BeaconError::command_failed("blkid", e))?;

    // If blkid succeeds, device has filesystem/partition table
    Ok(output.status.success())
}

async fn get_device_model(nvme_name: &str) -> Result<String> {
    let model_path = PathBuf::from(format!("/sys/class/nvme/{}/model", nvme_name));
    let model = fs::read_to_string(&model_path)
        .await
        .map_err(|e| BeaconError::hardware_info(&model_path, e))?;

    Ok(model.trim().to_string())
}

/// Get Raspberry Pi model information
async fn get_pi_model() -> Result<String> {
    let model_path = PathBuf::from("/proc/device-tree/model");
    let model = fs::read_to_string(&model_path).await.unwrap_or_else(|_| {
        // Not a Raspberry Pi, try to get generic system info
        std::fs::read_to_string("/sys/devices/virtual/dmi/id/product_name")
            .unwrap_or_else(|_| "Unknown (Development Machine)".to_string())
    });

    Ok(model.trim_end_matches('\0').to_string())
}

/// Get Raspberry Pi serial number
async fn get_pi_serial() -> Result<Option<String>> {
    let serial = fs::read_to_string("/proc/device-tree/serial-number")
        .await
        .ok()
        .map(|s| s.trim_end_matches('\0').to_string());

    Ok(serial)
}

/// Get system memory in MB
async fn get_memory_mb() -> Result<Option<u64>> {
    let meminfo = fs::read_to_string("/proc/meminfo").await.ok();

    Ok(meminfo.and_then(|content| parse_mem_total_mb(&content)))
}

/// The `MemTotal` of the text of `/proc/meminfo`, in MB.
fn parse_mem_total_mb(meminfo: &str) -> Option<u64> {
    meminfo
        .lines()
        .filter(|line| line.starts_with("MemTotal:"))
        .find_map(|line| line.split_whitespace().nth(1)?.parse::<u64>().ok())
        .map(|kb| kb / 1024)
}

/// Detect all hardware information
pub async fn detect_hardware() -> Result<HardwareInfo> {
    let model = get_pi_model().await?;
    let serial = get_pi_serial().await?;
    let memory_mb = get_memory_mb().await?;
    let nvme_drives = detect_nvme_drives().await?;

    Ok(HardwareInfo {
        model,
        serial,
        memory_mb,
        nvme_drives,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_total_is_read_in_mb() {
        let meminfo = "MemFree:  100 kB\nMemTotal:       8142336 kB\nMemAvailable: 5 kB\n";
        assert_eq!(parse_mem_total_mb(meminfo), Some(7951));
    }

    #[test]
    fn mem_total_missing_or_malformed_is_none() {
        assert_eq!(parse_mem_total_mb("MemFree: 1 kB\n"), None);
        assert_eq!(parse_mem_total_mb("MemTotal:\n"), None);
        assert_eq!(parse_mem_total_mb("MemTotal: lots kB\n"), None);
    }
}
