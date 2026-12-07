//! IPC Protocol types for the admin service.
//!
//! Pure types with no network dependencies. Shared between:
//! - mdma-admin (server)
//! - mdma-console (consumer via gateway)
//! - mdma-cli (consumer via gateway)
//! - gateway envelope routing

use boot_health::BootHealth;
use removable_media::{DiskSeq, KernelName, MountMode, RemovableDevice};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use usb_protocol::DeviceId;

/// Prefix of the `AdminResponse::Error` message when a reboot is refused by
/// the boot-health guard (as opposed to an operational failure).
pub const REBOOT_REFUSED_PREFIX: &str = "reboot refused";

/// Whether an admin error message is a boot-health reboot refusal.
pub fn is_reboot_refusal(message: &str) -> bool {
    message.starts_with(REBOOT_REFUSED_PREFIX)
}

// ============================================================================
// Request Types
// ============================================================================

/// Requests that can be sent to the admin service.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type")]
pub enum AdminRequest {
    /// Ping to check if service is alive.
    Ping,
    /// Query current service-mode status and boot configuration.
    ServiceModeStatus,
    /// Arm service mode: configure boot order to SD-first on next reboot.
    ServiceModeEnable,
    /// Disarm service mode: restore NVMe-first boot order.
    ServiceModeDisable,
    /// Report whether the unit can safely reboot into its installed kernel.
    BootHealth,
    /// Trigger a system reboot. Refused unless boot health allows it,
    /// unless `force` is set.
    Reboot {
        #[serde(default)]
        force: bool,
    },
    /// List the removable USB media (ADR-039 §3.1). Answered with
    /// `AdminResponse::Removable`.
    ListRemovable,
    /// Mount a removable USB device under the admin-owned mount root (ADR-039 §3). The admin
    /// service checks the device itself: removable, on a USB bus, with a medium and a FAT or
    /// exFAT filesystem (NTFS and HFS+ only for `MountForImport`). Idempotent for the same mode. Only `ReadOnly` is available yet; a
    /// `ReadWrite` request is refused. Answered with `AdminResponse::Mounted`.
    Mount { device: KernelName, mode: MountMode },
    /// Mount a removable USB device read-only for an explicit import of its music (ADR-048).
    /// The same checks, pin and options as `Mount`, but the filesystems widen to NTFS (`ntfs3`)
    /// and HFS+ (`hfsplus`); APFS and the Linux filesystems are refused with a message. Sent only
    /// by an import, never on identify or plug-in. Answered with `AdminResponse::Mounted`.
    MountForImport { device: KernelName },
    /// Flush and unmount a device mounted by `Mount` or `MountForImport`. Answered with
    /// `AdminResponse::Ok`.
    Unmount { device: KernelName },
    /// Write the registration marker `/.mdma/device.json` to a medium (ADR-039 §2.4), the one
    /// write to removable media this service does for a client. `diskseq` is the medium the
    /// client listed: if the device holds another one now, nothing is mounted. Otherwise it
    /// mounts the device read-write (the same checks and `diskseq` pin as `Mount`, root-only),
    /// builds the marker itself from `device_id`, writes exactly that file atomically (refusing a
    /// symlinked `.mdma` or marker), and unmounts. The client sends no content and no path. A
    /// `ReadWrite` `Mount` stays refused. Answered with `AdminResponse::MarkerWritten`.
    WriteMarker {
        device: KernelName,
        device_id: DeviceId,
        diskseq: DiskSeq,
    },
    /// Power a removable USB disk off after every partition of it is unmounted (ADR-048, Eject):
    /// detach its SCSI device and remove its USB device, so the drive's light goes dark and it can
    /// be pulled. Local only, like the other removable-media requests. `diskseq` is the medium
    /// that was ejected: another one in the disk now is refused. Refused (`Error`) for a disk that
    /// is not removable and behind USB (the boot SD card, the NVMe), that has a partition still
    /// mounted or in use by another block device, or whose USB device is more than one mass
    /// storage interface. Not done, and no fault (`PowerOffSkipped`), for a card reader (it stays
    /// on the bus for the next card) and a USB device with another block device holding a medium.
    /// The disk is a kernel name, never a path. Answered with `AdminResponse::Ok`; the disk is
    /// gone from the system afterwards.
    PowerOff { disk: KernelName, diskseq: DiskSeq },
}

// ============================================================================
// Response Types
// ============================================================================

/// Responses from the admin service.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type")]
pub enum AdminResponse {
    /// Pong response to Ping.
    Pong,
    /// Current boot and service-mode status.
    Status {
        /// Raw boot order value from rpi-eeprom-config, e.g. "0xf164" or "0xf461".
        boot_order: String,
        /// True if boot_order differs from the NVMe-first canonical value.
        service_mode_armed: bool,
        /// PCIE_PROBE value from rpi-eeprom-config, e.g. "1" or "0".
        pcie_probe: String,
    },
    /// Boot health verdict (reply to `BootHealth`).
    BootHealth { verdict: BootHealth },
    /// The removable USB media (reply to `ListRemovable`).
    Removable { devices: Vec<RemovableDevice> },
    /// Where the device is mounted (reply to `Mount`).
    Mounted { path: PathBuf },
    /// The marker is on the medium (reply to `WriteMarker`). `unmount_error` is set when the
    /// medium could not be unmounted afterwards: it is written, and left mounted.
    MarkerWritten { unmount_error: Option<String> },
    /// The disk was not powered off, for a reason that is no fault (reply to `PowerOff`).
    PowerOffSkipped { reason: String },
    /// Success with no additional data (Enable/Disable/Reboot/Unmount/PowerOff).
    Ok,
    /// Error response for any failure path.
    Error { message: String },
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    // ---- AdminRequest -------------------------------------------------------

    #[test]
    fn reboot_refusal_is_recognised_by_prefix() {
        assert!(is_reboot_refusal("reboot refused: /boot is not vfat"));
        assert!(!is_reboot_refusal("failed to determine boot health: x"));
    }

    #[test]
    fn admin_request_roundtrip() {
        let variants: Vec<AdminRequest> = vec![
            AdminRequest::Ping,
            AdminRequest::ServiceModeStatus,
            AdminRequest::ServiceModeEnable,
            AdminRequest::ServiceModeDisable,
            AdminRequest::BootHealth,
            AdminRequest::Reboot { force: false },
            AdminRequest::Reboot { force: true },
        ];
        for req in variants {
            let json = serde_json::to_string(&req).unwrap();
            let parsed: AdminRequest = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, req, "roundtrip failed for: {json}");
        }
    }

    #[test]
    fn the_removable_media_requests_roundtrip_and_are_additive() {
        let device = KernelName::new("sda1").unwrap();
        let variants = vec![
            AdminRequest::ListRemovable,
            AdminRequest::Mount {
                device: device.clone(),
                mode: MountMode::ReadOnly,
            },
            AdminRequest::MountForImport {
                device: device.clone(),
            },
            AdminRequest::Unmount { device },
        ];
        for req in variants {
            let json = serde_json::to_string(&req).unwrap();
            assert_eq!(serde_json::from_str::<AdminRequest>(&json).unwrap(), req);
        }
        let mount = serde_json::to_string(&AdminRequest::Mount {
            device: KernelName::new("sda1").unwrap(),
            mode: MountMode::ReadOnly,
        })
        .unwrap();
        assert_eq!(
            mount,
            r#"{"type":"Mount","device":"sda1","mode":"read_only"}"#
        );
    }

    #[test]
    fn mount_for_import_has_a_pinned_wire_shape_and_only_a_kernel_name() {
        let json = serde_json::to_string(&AdminRequest::MountForImport {
            device: KernelName::new("sda1").unwrap(),
        })
        .unwrap();
        assert_eq!(json, r#"{"type":"MountForImport","device":"sda1"}"#);
        for device in ["../sda1", "/dev/sda1", "sda1/..", ""] {
            let json = format!(r#"{{"type":"MountForImport","device":{device:?}}}"#);
            assert!(
                serde_json::from_str::<AdminRequest>(&json).is_err(),
                "{json}"
            );
        }
    }

    #[test]
    fn write_marker_is_additive_and_carries_a_typed_id_and_no_content() {
        let request = AdminRequest::WriteMarker {
            device: KernelName::new("sda1").unwrap(),
            device_id: "67e55044-10b1-426f-9247-bb680e5fe0c8".parse().unwrap(),
            diskseq: DiskSeq::new(7),
        };
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(
            json,
            r#"{"type":"WriteMarker","device":"sda1","device_id":"67e55044-10b1-426f-9247-bb680e5fe0c8","diskseq":7}"#
        );
        assert_eq!(
            serde_json::from_str::<AdminRequest>(&json).unwrap(),
            request
        );
        // The id is a UUID, the device a kernel name and the medium is named: nothing else parses.
        for bad in [
            r#"{"type":"WriteMarker","device":"sda1","device_id":"../../etc","diskseq":7}"#,
            r#"{"type":"WriteMarker","device":"../sda1","device_id":"67e55044-10b1-426f-9247-bb680e5fe0c8","diskseq":7}"#,
            r#"{"type":"WriteMarker","device":"sda1","device_id":"67e55044-10b1-426f-9247-bb680e5fe0c8"}"#,
            r#"{"type":"WriteMarker","device":"sda1"}"#,
        ] {
            assert!(serde_json::from_str::<AdminRequest>(bad).is_err(), "{bad}");
        }
        for answer in [
            AdminResponse::MarkerWritten {
                unmount_error: None,
            },
            AdminResponse::MarkerWritten {
                unmount_error: Some("busy".into()),
            },
        ] {
            let json = serde_json::to_string(&answer).unwrap();
            assert_eq!(
                serde_json::from_str::<AdminResponse>(&json).unwrap(),
                answer
            );
        }
    }

    #[test]
    fn power_off_has_a_pinned_wire_shape_and_only_a_kernel_name() {
        let request = AdminRequest::PowerOff {
            disk: KernelName::new("sda").unwrap(),
            diskseq: DiskSeq::new(7),
        };
        let json = serde_json::to_string(&request).unwrap();
        assert_eq!(json, r#"{"type":"PowerOff","disk":"sda","diskseq":7}"#);
        assert_eq!(
            serde_json::from_str::<AdminRequest>(&json).unwrap(),
            request
        );
        for disk in ["../sda", "/dev/sda", "sda/..", ""] {
            let json = format!(r#"{{"type":"PowerOff","disk":{disk:?},"diskseq":7}}"#);
            assert!(
                serde_json::from_str::<AdminRequest>(&json).is_err(),
                "{json}"
            );
        }
        // The medium is named: a request without it does not parse.
        assert!(
            serde_json::from_str::<AdminRequest>(r#"{"type":"PowerOff","disk":"sda"}"#).is_err()
        );
        let skipped = AdminResponse::PowerOffSkipped {
            reason: "a card reader".into(),
        };
        let json = serde_json::to_string(&skipped).unwrap();
        assert_eq!(
            serde_json::from_str::<AdminResponse>(&json).unwrap(),
            skipped
        );
    }

    #[test]
    fn a_mount_request_with_a_path_for_a_device_does_not_parse() {
        for device in ["../sda1", "/dev/sda1", "sda1/..", ""] {
            let json = format!(r#"{{"type":"Unmount","device":{device:?}}}"#);
            assert!(
                serde_json::from_str::<AdminRequest>(&json).is_err(),
                "{json}"
            );
        }
    }

    #[test]
    fn the_removable_media_responses_roundtrip() {
        let responses = vec![
            AdminResponse::Removable { devices: vec![] },
            AdminResponse::Mounted {
                path: PathBuf::from("/run/mdma/usb/sda1"),
            },
        ];
        for resp in responses {
            let json = serde_json::to_string(&resp).unwrap();
            assert_eq!(serde_json::from_str::<AdminResponse>(&json).unwrap(), resp);
        }
    }

    #[test]
    fn admin_request_ping_has_type_tag() {
        let req = AdminRequest::Ping;
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"type\":\"Ping\""), "json was: {json}");
    }

    #[test]
    fn admin_request_service_mode_status_has_type_tag() {
        let req = AdminRequest::ServiceModeStatus;
        let json = serde_json::to_string(&req).unwrap();
        assert!(
            json.contains("\"type\":\"ServiceModeStatus\""),
            "json was: {json}"
        );
    }

    #[test]
    fn admin_request_service_mode_enable_has_type_tag() {
        let req = AdminRequest::ServiceModeEnable;
        let json = serde_json::to_string(&req).unwrap();
        assert!(
            json.contains("\"type\":\"ServiceModeEnable\""),
            "json was: {json}"
        );
    }

    #[test]
    fn admin_request_service_mode_disable_has_type_tag() {
        let req = AdminRequest::ServiceModeDisable;
        let json = serde_json::to_string(&req).unwrap();
        assert!(
            json.contains("\"type\":\"ServiceModeDisable\""),
            "json was: {json}"
        );
    }

    #[test]
    fn admin_request_reboot_has_type_tag() {
        let req = AdminRequest::Reboot { force: false };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains("\"type\":\"Reboot\""), "json was: {json}");
    }

    #[test]
    fn admin_request_reboot_without_force_field_defaults_to_false() {
        // Wire format of older clients that predate the `force` field.
        let parsed: AdminRequest = serde_json::from_str(r#"{"type":"Reboot"}"#).unwrap();
        assert_eq!(parsed, AdminRequest::Reboot { force: false });
    }

    #[test]
    fn admin_response_boot_health_roundtrip() {
        let resp = AdminResponse::BootHealth {
            verdict: BootHealth::KernelImageStale {
                pkg: "rpi-kernel-6.12.95_1".to_string(),
            },
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"type\":\"BootHealth\""), "json was: {json}");
        let parsed: AdminResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, resp);
    }

    // ---- AdminResponse ------------------------------------------------------

    #[test]
    fn admin_response_roundtrip() {
        let variants: Vec<AdminResponse> = vec![
            AdminResponse::Pong,
            AdminResponse::Status {
                boot_order: "0xf164".to_string(),
                service_mode_armed: false,
                pcie_probe: "1".to_string(),
            },
            AdminResponse::Status {
                boot_order: "0xf461".to_string(),
                service_mode_armed: true,
                pcie_probe: "0".to_string(),
            },
            AdminResponse::Ok,
            AdminResponse::Error {
                message: "rpi-eeprom-config not found".to_string(),
            },
        ];
        for resp in variants {
            let json = serde_json::to_string(&resp).unwrap();
            let parsed: AdminResponse = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, resp, "roundtrip failed for: {json}");
        }
    }

    #[test]
    fn admin_response_pong_has_type_tag() {
        let resp = AdminResponse::Pong;
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"type\":\"Pong\""), "json was: {json}");
    }

    #[test]
    fn admin_response_status_has_type_tag_and_fields() {
        let resp = AdminResponse::Status {
            boot_order: "0xf164".to_string(),
            service_mode_armed: false,
            pcie_probe: "1".to_string(),
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"type\":\"Status\""), "json was: {json}");
        assert!(
            json.contains("\"boot_order\":\"0xf164\""),
            "json was: {json}"
        );
        assert!(
            json.contains("\"service_mode_armed\":false"),
            "json was: {json}"
        );
        assert!(json.contains("\"pcie_probe\":\"1\""), "json was: {json}");
        let parsed: AdminResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            AdminResponse::Status {
                boot_order,
                service_mode_armed,
                pcie_probe,
            } => {
                assert_eq!(boot_order, "0xf164");
                assert!(!service_mode_armed);
                assert_eq!(pcie_probe, "1");
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn admin_response_ok_has_type_tag() {
        let resp = AdminResponse::Ok;
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"type\":\"Ok\""), "json was: {json}");
    }

    #[test]
    fn admin_response_error_has_type_tag_and_message() {
        let resp = AdminResponse::Error {
            message: "sudo denied".to_string(),
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains("\"type\":\"Error\""), "json was: {json}");
        assert!(
            json.contains("\"message\":\"sudo denied\""),
            "json was: {json}"
        );
        let parsed: AdminResponse = serde_json::from_str(&json).unwrap();
        match parsed {
            AdminResponse::Error { message } => assert_eq!(message, "sudo denied"),
            other => panic!("unexpected variant: {other:?}"),
        }
    }
}
