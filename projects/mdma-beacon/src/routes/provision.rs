use crate::hardware::HardwareInfo;
use crate::network_fallback::NetworkFallback;
use crate::node_profiles::{self, ProfileError};
use crate::provisioning;
use crate::provisioning::types::{ProvisionConfig, UnitType};
use crate::provisioning::{drives_fingerprint, ExistingDrive, LayoutError};
use crate::provisioning::{DriveInfo, ValidatedDrives};
use crate::server::AppState;
use crate::types::{ConsolePassword, ExistingDataPolicy, Hostname, SshPublicKeys, WifiSetup};
use crate::types::{DrivesFingerprint, NvmeDisk, OtherDriveWipe};
use askama::Template;
use axum::{
    extract::{RawForm, State},
    http::StatusCode,
    response::{
        sse::{Event, KeepAlive, Sse},
        Html,
    },
};
use futures::stream::Stream;
use futures::StreamExt;
use node_profile::{NodeProfile, PackageName};
use serde::Deserialize;
use std::convert::Infallible;
use std::time::Duration;
use tracing::info;
use wifi_config::{CountryCode, NetworkConfig, WifiPassphrase, WifiSsid};

use super::{spawn_with_start_signal, AppError};

/// Main template for the welcome page
#[derive(Template)]
#[template(path = "index.html")]
struct IndexTemplate {
    hardware: HardwareInfo,
    version: String,
    build_time: &'static str,
    /// Where the network came from; shown on the page, and a wifi source adds a
    /// warning to the provisioning form.
    network: NetworkFallback,
    /// Present when stage 2 refused the existing disk layout. Nothing was
    /// changed. The page explains why and, where a wipe could resolve it,
    /// offers the deliberate (typed-confirmation) override.
    layout_error: Option<LayoutErrorContext>,
    /// What is on the NVMe drives right now: shown in the wipe confirmation.
    existing_drives: Vec<ExistingDrive>,
    /// Set when the drives could not be read (the wipe would abort too).
    existing_drives_error: Option<String>,
    /// The word the user must type to enable a wipe.
    wipe_word: &'static str,
    /// Identifies the drive list shown above; posted back with the wipe so the
    /// server can tell whether the drives changed while the page was open.
    /// Empty when the drives could not be read.
    wipe_fingerprint: String,
    /// A message shown at the top of the page (nothing was changed).
    notice: Option<String>,
    /// The optional packages of the installed node profiles, as form checkboxes.
    optional_packages: Vec<OptionalChoice>,
    /// Set when there is no usable node profile: the form is not shown, nothing can be
    /// provisioned (ADR-071).
    profile_error: Option<String>,
}

/// One optional package in the form.
#[derive(Debug, Clone, PartialEq)]
struct OptionalChoice {
    name: String,
    checked: bool,
}

/// The form's view of the node profiles: the checkboxes (checked as `chosen` says, or as the
/// profiles pre-check them) or why there is nothing to provision.
fn profile_view(
    profile: &Result<NodeProfile, ProfileError>,
    chosen: Option<&[PackageName]>,
) -> (Vec<OptionalChoice>, Option<String>) {
    match profile {
        Ok(node) => {
            let defaults = node.default_choice();
            let chosen = chosen.unwrap_or(&defaults);
            let choices = node
                .optional_packages()
                .map(|p| OptionalChoice {
                    name: p.name.to_string(),
                    checked: chosen.contains(&p.name),
                })
                .collect();
            (choices, None)
        }
        Err(e) => (Vec::new(), Some(e.to_string())),
    }
}

impl IndexTemplate {
    /// The main page for these drives and node profiles, with no layout error or notice.
    fn new(
        state: &AppState,
        hardware: HardwareInfo,
        (existing_drives, existing_drives_error): (Vec<ExistingDrive>, Option<String>),
        profile: &Result<NodeProfile, ProfileError>,
        chosen: Option<&[PackageName]>,
    ) -> Self {
        let (optional_packages, profile_error) = profile_view(profile, chosen);
        let repartitioned = match (profile, page_drives(&hardware)) {
            (Ok(node), Some(drives)) => {
                provisioning::repartitioned_drives(&drives, node.partitions())
            }
            _ => Vec::new(),
        };
        let existing_drives = data_lost_only_on(existing_drives, &repartitioned);
        IndexTemplate {
            hardware,
            version: crate::update::full_version(),
            build_time: crate::update::build_timestamp(),
            network: state.network.clone(),
            layout_error: None,
            wipe_fingerprint: page_fingerprint(&existing_drives, &existing_drives_error),
            existing_drives,
            existing_drives_error,
            wipe_word: WIPE_CONFIRMATION,
            notice: None,
            optional_packages,
            profile_error,
        }
    }

    fn into_html(self) -> Result<Html<String>, AppError> {
        self.render()
            .map(Html)
            .map_err(|e| AppError::Template(e.to_string()))
    }

    /// The page explaining a refused provisioning, with an error status: nothing was changed.
    fn refusal(self, status: StatusCode) -> Result<(StatusCode, Html<String>), AppError> {
        self.into_html().map(|html| (status, html))
    }
}

/// Shown when the drives differ from what the user confirmed.
const DRIVES_CHANGED_NOTICE: &str = "The drives changed since this page was loaded. Nothing was changed; review the list and confirm again.";

/// Why a Wipe all was refused when posted: the scan's own reason when the drives could not be
/// read or fingerprinted (a drive with no identity, say), else that they changed.
fn wipe_refusal_notice(scan_error: &Option<String>) -> String {
    match scan_error {
        Some(reason) => format!("The drives could not be checked: {reason}"),
        None => DRIVES_CHANGED_NOTICE.to_string(),
    }
}

/// Context passed to the template when stage 2 refuses the disk layout.
#[derive(Debug, Clone)]
struct LayoutErrorContext {
    /// Human-readable error from stage 2 (escaped by the template).
    message: String,
    /// Whether a deliberate wipe could resolve this. False when the drive could
    /// not be read or data partitions sit on a drive the plan does not touch.
    can_wipe: bool,
    /// The submitted form, re-posted by the wipe override.
    unit_type: String,
    hostname: String,
    /// The submitted keys, one per line (multi-line), re-posted as-is.
    ssh_keys: String,
    /// Wifi network name and country, re-posted by the override. The
    /// passphrase is deliberately absent: it is never echoed back into a page.
    wifi_ssid: String,
    wifi_country: String,
    /// The chosen optional packages, re-posted by the override.
    optional_packages: Vec<String>,
    /// The submitted policy (`preserve`, `reinstall_os` or `wipe_all`), re-posted by the
    /// other-drive confirmation so that choice stays what the user made it.
    existing_data: String,
    /// A drive the plan does not use whose data stopped the run, offered to be wiped on its
    /// own confirmation (Joakim, 1135), with its fingerprint.
    other_drive: Option<OtherDriveOffer>,
    /// An other-drive wipe the user already confirmed in this request: the Wipe all override
    /// re-posts it, so the user is not asked twice for one drive.
    confirmed_other: Option<OtherDriveWipe>,
}

/// What the page shows of a drive the plan does not use when offering to wipe it.
#[derive(Debug, Clone)]
struct OtherDriveOffer {
    drive: ExistingDrive,
    fingerprint: DrivesFingerprint,
}

/// The offer to wipe a drive the plan does not use: when its data stopped the run, or it
/// changed since its wipe was confirmed. The drive is the one the scan just read.
fn other_drive_offer(err: &LayoutError, drives: &[ExistingDrive]) -> Option<OtherDriveOffer> {
    let device = match err {
        LayoutError::DataOnOtherDrive { other, .. } => other,
        LayoutError::WipeConfirmationStale { device } => device,
        _ => return None,
    };
    let mut drive = drives.iter().find(|d| d.device == *device)?.clone();
    let fingerprint = drives_fingerprint(std::slice::from_ref(&drive));
    // The plan does not use it: everything on it is lost, OS-named partitions too (1149).
    drive.data = drive.all_data.clone();
    Some(OtherDriveOffer { drive, fingerprint })
}

/// The drives as stage 1 takes them (the first is the primary), for deciding which ones a
/// wipe repartitions. None for a machine stage 1 refuses (no drive, or more than two).
fn page_drives(hardware: &HardwareInfo) -> Option<ValidatedDrives> {
    let info = |d: &crate::hardware::NvmeDrive| DriveInfo {
        device: d.device.clone(),
        size_bytes: d.capacity,
        model: d.model.clone().unwrap_or_else(|| "Unknown".to_string()),
    };
    match hardware.nvme_drives.as_slice() {
        [one] => Some(ValidatedDrives::OneDrive(info(one))),
        [primary, secondary] => Some(ValidatedDrives::TwoDrives(info(primary), info(secondary))),
        _ => None,
    }
}

/// The form value of a policy, as the radio group posts it.
fn policy_field(policy: ExistingDataPolicy) -> String {
    match policy {
        ExistingDataPolicy::Preserve => "preserve",
        ExistingDataPolicy::ReinstallOs => "reinstall_os",
        ExistingDataPolicy::WipeAll => "wipe_all",
    }
    .to_string()
}

/// The word that must be typed to authorise `WipeAll`.
pub(crate) const WIPE_CONFIRMATION: &str = "WIPE";

/// Whether a wipe of the target drive(s) could resolve this refusal. It cannot
/// when the disk could not be read, or when data sits on a drive the plan does
/// not repartition (the enumeration-swap protection is never a user choice).
fn wipe_can_resolve(err: &LayoutError) -> bool {
    matches!(
        err,
        LayoutError::NotGpt { .. }
            | LayoutError::Mismatch { .. }
            | LayoutError::Unrecognised { .. }
            | LayoutError::UnexpectedData { .. }
    )
}

/// Validate the chosen policy. `WipeAll` is accepted only when the
/// confirmation word was typed exactly; a wipe choice with a missing or wrong
/// confirmation is an error, never a downgrade, so the user is not surprised
/// by a different outcome. Other choices ignore the confirmation.
fn resolve_existing_data(
    chosen: ExistingDataPolicy,
    confirmation: &str,
) -> Result<ExistingDataPolicy, String> {
    if chosen == ExistingDataPolicy::WipeAll && confirmation.trim() != WIPE_CONFIRMATION {
        return Err(format!(
            "Wiping the drive requires typing {} to confirm. Nothing was changed.",
            WIPE_CONFIRMATION
        ));
    }
    Ok(chosen)
}

/// The wipe of a drive the plan does not use (Joakim, 1135): only with its own typed
/// confirmation and the fingerprint of what the page showed of it. No device: no such wipe.
/// A device without the confirmation is an error, never silently ignored.
fn resolve_wipe_other(
    device: &str,
    confirmation: &str,
    fingerprint: &str,
) -> Result<Option<OtherDriveWipe>, String> {
    let device = device.trim();
    if device.is_empty() {
        return Ok(None);
    }
    if confirmation.trim() != WIPE_CONFIRMATION {
        return Err(format!(
            "Wiping {device} requires typing {WIPE_CONFIRMATION} in its own confirmation. \
             Nothing was changed."
        ));
    }
    let fingerprint = DrivesFingerprint::parse(fingerprint).map_err(|_| {
        format!(
            "The wipe of {device} was not bound to what the page showed of it. Nothing was changed."
        )
    })?;
    let device = NvmeDisk::parse(device).map_err(|e| format!("{e}. Nothing was changed."))?;
    Ok(Some(OtherDriveWipe {
        device,
        fingerprint,
    }))
}

/// Turn the submitted wifi fields into a network config. The SSID and country
/// are trimmed, so SSIDs with leading or trailing spaces are not supported; the
/// passphrase is not trimmed (spaces are valid in it). All three blank
/// means no wifi. There is no default country: the regulatory domain is the
/// user's to state.
fn resolve_network(ssid: &str, psk: &str, country: &str) -> Result<Option<NetworkConfig>, String> {
    let ssid = ssid.trim();
    let country = country.trim();

    if ssid.is_empty() && psk.is_empty() && country.is_empty() {
        return Ok(None);
    }
    if ssid.is_empty() {
        return Err(
            "Wifi settings were given without a network name (SSID). Nothing was changed."
                .to_string(),
        );
    }
    if psk.is_empty() {
        return Err(
            "A wifi network name (SSID) was given without a password. Nothing was changed."
                .to_string(),
        );
    }
    if country.is_empty() {
        return Err(
            "Wifi needs a two-letter country code (for example SE). Nothing was changed."
                .to_string(),
        );
    }

    let ssid = WifiSsid::new(ssid)
        .map_err(|e| format!("Invalid wifi network name: {e}. Nothing was changed."))?;
    let passphrase = WifiPassphrase::new(psk)
        .map_err(|e| format!("Invalid wifi password: {e}. Nothing was changed."))?;
    let country = CountryCode::new(country)
        .map_err(|e| format!("Invalid wifi country: {e}. Nothing was changed."))?;

    Ok(Some(NetworkConfig::new(ssid, &passphrase, country)))
}

/// Decide which wifi the installed system gets. Explicit form fields always
/// win. With the fields blank, a beacon running on the installed system's wifi
/// carries that configuration over (verbatim, `freq_list` included), so a
/// wifi-only unit is not cut off by reprovisioning; otherwise no wifi.
fn resolve_wifi(
    ssid: &str,
    psk: &str,
    country: &str,
    network: &NetworkFallback,
) -> Result<WifiSetup, String> {
    Ok(match resolve_network(ssid, psk, country)? {
        Some(net) => WifiSetup::FromForm(net),
        None => network
            .installed_wifi_conf()
            .map_or(WifiSetup::None, |conf| WifiSetup::CarriedOver(conf.clone())),
    })
}

/// The devices provisioning writes to. Stage 1 requires exactly the NVMe drives
/// the hardware reports (1-2 for the 909, exactly 1 otherwise), so every one of
/// them is a target; other NVMe devices that may appear are never wiped.
fn target_devices(hardware: &HardwareInfo) -> Vec<String> {
    hardware
        .nvme_drives
        .iter()
        .map(|d| d.device.as_str().to_string())
        .collect()
}

/// A wipe repartitions only the `repartitioned` drives; any other drive keeps its data (and
/// data there aborts the wipe), so it is never shown as losing any.
fn data_lost_only_on(drives: Vec<ExistingDrive>, repartitioned: &[String]) -> Vec<ExistingDrive> {
    drives
        .into_iter()
        .map(|d| {
            if repartitioned.contains(&d.device) {
                d
            } else {
                ExistingDrive {
                    data: Vec::new(),
                    ..d
                }
            }
        })
        .collect()
}

/// Keep only the drives a wipe could touch.
fn limit_to_targets(drives: Vec<ExistingDrive>, targets: &[String]) -> Vec<ExistingDrive> {
    drives
        .into_iter()
        .filter(|d| targets.contains(&d.device))
        .collect()
}

/// Whether the posted fingerprint matches the drives as they are now. `None`
/// (the scan failed) never matches, and neither does a missing fingerprint.
fn wipe_fingerprint_confirmed(submitted: &str, current: Option<&[ExistingDrive]>) -> bool {
    match current {
        Some(drives) => !submitted.is_empty() && submitted == drives_fingerprint(drives).as_str(),
        None => false,
    }
}

/// Read the target drives for the confirmation panel without blocking the
/// runtime. Returns the drives and, if the scan failed, the reason.
async fn load_existing_drives(targets: &[String]) -> (Vec<ExistingDrive>, Option<String>) {
    match tokio::task::spawn_blocking(provisioning::describe_existing_drives).await {
        Ok(Ok(drives)) => (limit_to_targets(drives, targets), None),
        Ok(Err(reason)) => (Vec::new(), Some(reason)),
        Err(e) => (Vec::new(), Some(format!("drive scan failed: {}", e))),
    }
}

/// The fingerprint to embed in the page: empty when the scan failed, so the
/// wipe is refused later.
fn page_fingerprint(drives: &[ExistingDrive], error: &Option<String>) -> String {
    if error.is_some() {
        String::new()
    } else {
        drives_fingerprint(drives).to_string()
    }
}

/// Template for the provisioning progress page
#[derive(Template)]
#[template(path = "provision.html")]
struct ProvisionPageTemplate {
    is_dry_run: bool,
}

/// Provisioning form submission
#[derive(Deserialize)]
pub(crate) struct ProvisionForm {
    unit_type: String,
    hostname: String,
    /// SSH public keys, one per line. `ssh_key` is the older single-key name.
    #[serde(alias = "ssh_key")]
    ssh_keys: String,
    /// Radio group, one exclusive choice: `preserve` (default), `reinstall_os`
    /// (reformat boot, root and var; the data partitions are never touched) or
    /// `wipe_all` (destroys ALL data including the data partitions; honoured
    /// only together with `wipe_confirmation`).
    #[serde(default)]
    existing_data: ExistingDataPolicy,
    /// Must equal [`WIPE_CONFIRMATION`] for `wipe_all` to take effect.
    #[serde(default)]
    wipe_confirmation: String,
    /// Fingerprint of the drive list the user saw; a wipe is refused unless it
    /// matches the drives as they are when the form is posted.
    #[serde(default)]
    wipe_fingerprint: String,
    /// A drive the plan does not use that the user chose to wipe on its own (Joakim, 1135),
    /// honoured only with its own `wipe_other_confirmation` and bound to its own fingerprint.
    #[serde(default)]
    wipe_other_device: String,
    #[serde(default)]
    wipe_other_confirmation: String,
    #[serde(default)]
    wipe_other_fingerprint: String,
    /// Optional wifi network name.
    #[serde(default)]
    wifi_ssid: String,
    /// Wifi passphrase. Secret: never logged (see the manual `Debug`) and never
    /// rendered back into a page.
    #[serde(default)]
    wifi_psk: String,
    /// Two-letter regulatory country code for wifi.
    #[serde(default)]
    wifi_country: String,
    /// Optional local console password for admin, and its repeat. Secrets:
    /// never logged (see the manual `Debug`) and never rendered back.
    #[serde(default)]
    console_password: String,
    #[serde(default)]
    console_password_repeat: String,
}

/// The checkbox name of an optional package; one pair per chosen package.
const OPTIONAL_PACKAGE_FIELD: &str = "optional_package";

/// Parse the urlencoded `/provision` body: the form, and the optional packages chosen (a
/// repeated field, which `ProvisionForm` cannot hold).
fn parse_provision_body(body: &[u8]) -> Result<(ProvisionForm, Vec<PackageName>), String> {
    let form: ProvisionForm = serde_urlencoded::from_bytes(body)
        .map_err(|e| format!("The form could not be read: {e}. Nothing was changed."))?;
    let pairs: Vec<(String, String)> = serde_urlencoded::from_bytes(body)
        .map_err(|e| format!("The form could not be read: {e}. Nothing was changed."))?;
    let chosen = pairs
        .into_iter()
        .filter(|(key, _)| key == OPTIONAL_PACKAGE_FIELD)
        .map(|(_, value)| PackageName::new(value).map_err(|e| format!("{e}. Nothing was changed.")))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((form, chosen))
}

/// Shown for any console password validation failure: the password is never
/// echoed back, so the user has to type it again.
fn console_password_error(err: &crate::types::ValidationError) -> String {
    format!("{err}. Nothing was changed. The password is never kept on the page: go back and type it again.")
}

/// Redacted stand-in for a secret field in `Debug` output.
fn redacted(secret: &str) -> &'static str {
    if secret.is_empty() {
        "<empty>"
    } else {
        "<redacted>"
    }
}

// Hand-written so the passphrases can never reach the log (shown at /logs).
impl std::fmt::Debug for ProvisionForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let psk = redacted(&self.wifi_psk);
        f.debug_struct("ProvisionForm")
            .field("unit_type", &self.unit_type)
            .field("hostname", &self.hostname)
            .field("ssh_keys", &self.ssh_keys)
            .field("existing_data", &self.existing_data)
            .field("wipe_confirmation", &self.wipe_confirmation)
            .field("wipe_fingerprint", &self.wipe_fingerprint)
            .field("wipe_other_device", &self.wipe_other_device)
            .field("wipe_other_confirmation", &self.wipe_other_confirmation)
            .field("wipe_other_fingerprint", &self.wipe_other_fingerprint)
            .field("wifi_ssid", &self.wifi_ssid)
            .field("wifi_psk", &format_args!("{psk}"))
            .field("wifi_country", &self.wifi_country)
            .field(
                "console_password",
                &format_args!("{}", redacted(&self.console_password)),
            )
            .field(
                "console_password_repeat",
                &format_args!("{}", redacted(&self.console_password_repeat)),
            )
            .finish()
    }
}

/// Handler for the main page
pub async fn index(State(state): State<AppState>) -> Result<Html<String>, AppError> {
    let hardware = state.hardware.lock().await.clone();
    let profile = node_profiles::load(&state.config.profiles_dir);
    // Without a profile the form is not shown, so the drives are not even read.
    let drives = match profile {
        Ok(_) => load_existing_drives(&target_devices(&hardware)).await,
        Err(_) => (Vec::new(), None),
    };
    IndexTemplate::new(&state, hardware, drives, &profile, None).into_html()
}

/// TEST endpoint - Simple SSE stream that sends messages every second
pub async fn test_stream() -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let stream = async_stream::stream! {
        for i in 1..=10 {
            yield Ok(Event::default().data(format!("Test message {}", i)));
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        yield Ok(Event::default().data("Stream complete!"));
    };

    Sse::new(stream).keep_alive(KeepAlive::default())
}

/// SSE endpoint for streaming provisioning logs — tails the on-disk log file.
pub async fn stream_events(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let stream = crate::log_tail::follow(state.log_path.clone(), 5000)
        .map(|line| Ok::<Event, Infallible>(Event::default().data(line)));

    Sse::new(stream).keep_alive(KeepAlive::default())
}

/// Handler for provisioning request
///
/// A refusal (no usable node profile: 503; the drives changed or their layout is refused: 409)
/// answers the page explaining it with an error status.
pub async fn provision(
    State(state): State<AppState>,
    RawForm(body): RawForm,
) -> Result<(StatusCode, Html<String>), AppError> {
    let (form, chosen) = parse_provision_body(&body).map_err(AppError::Validation)?;
    info!(
        "Received provisioning request: {:?}, optional packages {:?}",
        form, chosen
    );

    // Parse and validate inputs using newtype constructors
    let unit_type = form.unit_type.parse::<UnitType>().map_err(AppError::from)?;
    let hostname = Hostname::new(form.hostname.clone())?;
    let ssh_keys = SshPublicKeys::parse(&form.ssh_keys)?;
    info!("SSH access for admin: {}", ssh_keys.summary());

    let wifi = resolve_wifi(
        &form.wifi_ssid,
        &form.wifi_psk,
        &form.wifi_country,
        &state.network,
    )
    .map_err(AppError::Validation)?;

    let console_password =
        ConsolePassword::parse(&form.console_password, &form.console_password_repeat)
            .map_err(|e| AppError::Validation(console_password_error(&e)))?;
    info!(
        "Local console password for admin: {}",
        if console_password.is_some() {
            "set"
        } else {
            "not set"
        }
    );

    let config = ProvisionConfig {
        wifi,
        ssh_keys,
        console_password,
        unit_type,
        hostname,
        // Validated here, server-side: a wipe needs the typed confirmation.
        existing_data: resolve_existing_data(form.existing_data, &form.wipe_confirmation)
            .map_err(AppError::Validation)?,
        wipe_other: resolve_wipe_other(
            &form.wipe_other_device,
            &form.wipe_other_confirmation,
            &form.wipe_other_fingerprint,
        )
        .map_err(AppError::Validation)?,
        // What the user saw when confirming Wipe all; stage 2 binds the wipe to it too.
        wipe_all_fingerprint: (form.existing_data == ExistingDataPolicy::WipeAll)
            .then(|| DrivesFingerprint::parse(&form.wipe_fingerprint).ok())
            .flatten(),
    };

    let hardware = state.hardware.lock().await.clone();
    let execution_mode = state.config.execution_mode;
    let targets = target_devices(&hardware);

    // What the node gets comes from the installed node profiles (ADR-071). Without a usable
    // one nothing is provisioned: refused here, before any stage looks at a disk.
    let profile = node_profiles::load(&state.config.profiles_dir);
    let install = match &profile {
        Ok(node) => node
            .select(&chosen)
            .map_err(|e| AppError::Validation(format!("{e}. Nothing was changed.")))?,
        Err(e) => {
            // Refused before any stage runs and before any disk is read.
            tracing::error!("Provisioning refused, nothing was changed: {e}");
            return IndexTemplate::new(&state, hardware, (Vec::new(), None), &profile, None)
                .refusal(StatusCode::SERVICE_UNAVAILABLE);
        }
    };
    info!(
        "Node profiles {:?}: installing {:?}",
        install.profiles(),
        install.packages().collect::<Vec<_>>()
    );

    if config.existing_data == ExistingDataPolicy::WipeAll {
        // The confirmation is bound to the drives the user saw: rescan and
        // refuse if they differ (or cannot be read) before anything starts.
        let (current, scan_error) = load_existing_drives(&targets).await;
        let scan = scan_error.is_none().then_some(current.as_slice());
        if !wipe_fingerprint_confirmed(&form.wipe_fingerprint, scan) {
            let notice = wipe_refusal_notice(&scan_error);
            tracing::warn!("WIPE ALL refused for {}: {}", form.hostname, notice);
            return IndexTemplate {
                notice: Some(notice),
                ..IndexTemplate::new(
                    &state,
                    hardware,
                    (current, scan_error),
                    &profile,
                    Some(&chosen),
                )
            }
            .refusal(StatusCode::CONFLICT);
        }
        tracing::warn!(
            "User confirmed WIPE ALL for {}: all data on the target drive(s) will be destroyed",
            form.hostname
        );
    }

    if let Some(wipe) = &config.wipe_other {
        // Stage 2 re-reads it and refuses unless it still holds what the user confirmed.
        tracing::warn!(
            "User confirmed wiping {} on its own, a drive the plan does not use: all data on it \
             will be destroyed",
            wipe.device
        );
    }

    // Eagerly build the plan to catch layout-incompatibility before spawning the
    // background task. This lets us explain the problem to the user without
    // waiting for the SSE log stream.
    if let Err(plan_err) = provisioning::build_provisioning_plan(
        config.clone(),
        hardware.clone(),
        install.clone(),
        execution_mode,
    )
    .await
    {
        if let crate::error::BeaconError::Layout(layout_err) = &plan_err {
            tracing::warn!("Stage 2 refused the disk layout during planning; nothing was changed");
            let drives = load_existing_drives(&targets).await;
            let other_drive = other_drive_offer(layout_err, &drives.0);
            return IndexTemplate {
                layout_error: Some(LayoutErrorContext {
                    message: layout_err.to_string(),
                    can_wipe: wipe_can_resolve(layout_err),
                    unit_type: form.unit_type.clone(),
                    hostname: form.hostname.clone(),
                    ssh_keys: form.ssh_keys.clone(),
                    wifi_ssid: form.wifi_ssid.trim().to_string(),
                    wifi_country: form.wifi_country.trim().to_string(),
                    optional_packages: chosen.iter().map(|p| p.to_string()).collect(),
                    existing_data: policy_field(config.existing_data),
                    other_drive,
                    confirmed_other: config.wipe_other.clone(),
                }),
                ..IndexTemplate::new(&state, hardware, drives, &profile, Some(&chosen))
            }
            .refusal(StatusCode::CONFLICT);
        }
        // All other plan errors surface as normal AppErrors.
        return Err(AppError::Beacon(plan_err));
    }

    // Plan succeeded — spawn provisioning in background, waiting for start signal from JavaScript
    spawn_with_start_signal(&state.provision_start, move || async move {
        match provisioning::provision_system(config, hardware, install, execution_mode).await {
            Ok(provisioned) => {
                info!("Provisioning completed successfully {provisioned:?}");
            }
            Err(e) => {
                tracing::error!("Provisioning failed: {}", e);
            }
        }
    })
    .await;

    let is_dry_run = execution_mode == crate::actions::ExecutionMode::DryRun;
    let html = ProvisionPageTemplate { is_dry_run }
        .render()
        .map_err(|e| AppError::Template(e.to_string()))?;

    Ok((StatusCode::OK, Html(html)))
}

/// Handler for provision start signal from JavaScript
pub async fn provision_start(State(state): State<AppState>) -> Result<StatusCode, AppError> {
    // Take the sender out of the mutex and signal start
    if let Some(tx) = state.provision_start.lock().await.take() {
        let _ = tx.send(());
        info!("Provisioning start signal received");
        Ok(StatusCode::OK)
    } else {
        tracing::warn!("Provision start called but no provisioning task waiting");
        Err(AppError::Validation(
            "No provisioning task waiting".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use rstest::rstest;

    #[rstest]
    #[case(ExistingDataPolicy::Preserve, "", ExistingDataPolicy::Preserve)]
    #[case(ExistingDataPolicy::ReinstallOs, "", ExistingDataPolicy::ReinstallOs)]
    // A confirmation word without choosing wipe changes nothing.
    #[case(ExistingDataPolicy::Preserve, "WIPE", ExistingDataPolicy::Preserve)]
    #[case(
        ExistingDataPolicy::ReinstallOs,
        "WIPE",
        ExistingDataPolicy::ReinstallOs
    )]
    #[case(ExistingDataPolicy::WipeAll, "WIPE", ExistingDataPolicy::WipeAll)]
    #[case(ExistingDataPolicy::WipeAll, " WIPE ", ExistingDataPolicy::WipeAll)]
    fn resolves_policy(
        #[case] chosen: ExistingDataPolicy,
        #[case] confirmation: &str,
        #[case] expected: ExistingDataPolicy,
    ) {
        assert_eq!(resolve_existing_data(chosen, confirmation), Ok(expected));
    }

    /// Parse a urlencoded POST body the way the `/provision` handler does.
    async fn parse_form(extra: &str) -> Option<ProvisionForm> {
        let body = format!("unit_type=mdma-909&hostname=h&ssh_key=k&{extra}");
        parse_provision_body(body.as_bytes()).ok().map(|(f, _)| f)
    }

    #[rstest]
    #[case("", ExistingDataPolicy::Preserve)]
    #[case("existing_data=preserve", ExistingDataPolicy::Preserve)]
    #[case("existing_data=reinstall_os", ExistingDataPolicy::ReinstallOs)]
    #[case("existing_data=wipe_all", ExistingDataPolicy::WipeAll)]
    // The old checkbox fields are gone and select nothing.
    #[case("wipe_all=true&reinstall_os=true", ExistingDataPolicy::Preserve)]
    #[tokio::test]
    async fn form_parses_existing_data_choice(
        #[case] extra: &str,
        #[case] expected: ExistingDataPolicy,
    ) {
        let form = parse_form(extra).await.expect("form should parse");
        assert_eq!(form.existing_data, expected);
    }

    #[tokio::test]
    async fn form_rejects_unknown_existing_data_choice() {
        assert!(parse_form("existing_data=both").await.is_none());
    }

    #[rstest]
    #[case("")]
    #[case("wipe")]
    #[case("WIPE IT")]
    #[case("yes")]
    #[case("mdma-909")]
    fn wipe_without_correct_confirmation_is_rejected(#[case] confirmation: &str) {
        let err = resolve_existing_data(ExistingDataPolicy::WipeAll, confirmation).unwrap_err();
        assert!(err.contains("Nothing was changed"), "got: {err}");
    }

    #[test]
    fn wipe_override_is_not_offered_for_unreadable_or_foreign_data() {
        assert!(!wipe_can_resolve(&LayoutError::Unreadable {
            device: "d".into(),
            reason: "r".into()
        }));
        assert!(!wipe_can_resolve(&LayoutError::DataOnOtherDrive {
            device: "d".into(),
            other: "o".into(),
            labels: "music".into()
        }));
        assert!(wipe_can_resolve(&LayoutError::NotGpt {
            device: "d".into(),
            label: "dos".into()
        }));
        assert!(wipe_can_resolve(&LayoutError::Mismatch {
            device: "d".into(),
            expected: "e".into(),
            found: "f".into(),
            hint: String::new()
        }));
        assert!(wipe_can_resolve(&LayoutError::Unrecognised {
            device: "d".into(),
            signature: "ext4".into()
        }));
    }

    fn render(layout_error: Option<LayoutErrorContext>, drives: Vec<ExistingDrive>) -> String {
        render_with_network(NetworkFallback::NoInstalledSystem, layout_error, drives)
    }

    fn render_with_network(
        network: NetworkFallback,
        layout_error: Option<LayoutErrorContext>,
        drives: Vec<ExistingDrive>,
    ) -> String {
        IndexTemplate {
            network,
            hardware: HardwareInfo {
                model: "Raspberry Pi 5".into(),
                serial: None,
                memory_mb: None,
                nvme_drives: Vec::new(),
            },
            version: "v".into(),
            build_time: "t",
            layout_error,
            wipe_fingerprint: drives_fingerprint(&drives).to_string(),
            existing_drives: drives,
            existing_drives_error: None,
            wipe_word: WIPE_CONFIRMATION,
            notice: None,
            optional_packages: vec![
                OptionalChoice {
                    name: "mdma-bandcamp".into(),
                    checked: true,
                },
                OptionalChoice {
                    name: "mdma-usb".into(),
                    checked: false,
                },
            ],
            profile_error: None,
        }
        .render()
        .unwrap()
    }

    /// A drive identity for tests: a serial derived from the path.
    fn test_identity(device: &str) -> crate::types::DriveIdentity {
        crate::types::DriveIdentity::from_sysfs(None, Some(&format!("serial-of-{device}")))
            .expect("identity")
    }

    fn drive(device: &str, partitions: &[&str]) -> ExistingDrive {
        ExistingDrive {
            device: device.into(),
            partitions: partitions.iter().map(|p| p.to_string()).collect(),
            data: Vec::new(),
            identity: test_identity(device),
            all_data: Vec::new(),
        }
    }

    #[test]
    fn fingerprint_is_deterministic_and_order_independent() {
        let a = drive("/dev/nvme0n1", &["p1 (label: boot)", "p2 (label: music)"]);
        let b = drive("/dev/nvme1n1", &["whole-disk signature: ext4"]);
        let forward = drives_fingerprint(&[a.clone(), b.clone()]);
        assert_eq!(forward, drives_fingerprint(&[a.clone(), b.clone()]));
        assert_eq!(forward, drives_fingerprint(&[b.clone(), a.clone()]));
        let shuffled = drive("/dev/nvme0n1", &["p2 (label: music)", "p1 (label: boot)"]);
        assert_eq!(forward, drives_fingerprint(&[shuffled, b]));
    }

    #[test]
    fn fingerprint_changes_when_drives_change() {
        let base = drives_fingerprint(&[drive("/dev/nvme0n1", &["p1 (label: boot)"])]);
        for other in [
            vec![drive("/dev/nvme0n1", &["p1 (label: music)"])],
            vec![drive("/dev/nvme1n1", &["p1 (label: boot)"])],
            vec![drive(
                "/dev/nvme0n1",
                &["p1 (label: boot)", "p2 (label: x)"],
            )],
            vec![],
        ] {
            assert_ne!(base, drives_fingerprint(&other));
        }
    }

    #[test]
    fn matching_fingerprint_is_confirmed() {
        let drives = vec![drive("/dev/nvme0n1", &["p1 (label: boot)"])];
        let fp = drives_fingerprint(&drives);
        assert!(wipe_fingerprint_confirmed(fp.as_str(), Some(&drives)));
    }

    #[test]
    fn mismatched_missing_or_unreadable_fingerprint_is_rejected() {
        let drives = vec![drive("/dev/nvme0n1", &["p1 (label: boot)"])];
        let fp = drives_fingerprint(&drives);
        let swapped = vec![drive("/dev/nvme0n1", &["p1 (label: music)"])];
        assert!(!wipe_fingerprint_confirmed(fp.as_str(), Some(&swapped)));
        assert!(!wipe_fingerprint_confirmed("", Some(&drives)));
        assert!(!wipe_fingerprint_confirmed("", Some(&[])));
        assert!(!wipe_fingerprint_confirmed(fp.as_str(), None));
    }

    #[test]
    fn only_target_drives_are_listed() {
        let drives = vec![
            drive("/dev/nvme0n1", &["p1"]),
            drive("/dev/nvme1n1", &["p1"]),
        ];
        let kept = limit_to_targets(drives, &["/dev/nvme1n1".to_string()]);
        assert_eq!(kept, vec![drive("/dev/nvme1n1", &["p1"])]);
    }

    #[test]
    fn wipe_forms_carry_the_fingerprint() {
        let drives = vec![drive("/dev/nvme0n1", &["p1"])];
        let fp = drives_fingerprint(&drives);
        let ctx = LayoutErrorContext {
            message: "m".into(),
            can_wipe: true,
            unit_type: "mdma-909".into(),
            hostname: "h".into(),
            ssh_keys: "k".into(),
            wifi_ssid: String::new(),
            wifi_country: String::new(),
            optional_packages: Vec::new(),
            existing_data: "preserve".into(),
            other_drive: None,
            confirmed_other: None,
        };
        let html = render(Some(ctx), drives);
        let field = format!("name=\"wipe_fingerprint\" value=\"{fp}\"");
        assert_eq!(html.matches(&field).count(), 2, "both wipe forms");
    }

    #[test]
    fn disk_strings_are_escaped_in_the_pages() {
        let evil = "<script>alert(1)</script>";
        let evil_ssid = "<script>\"&";
        let html = render(
            Some(LayoutErrorContext {
                message: evil.into(),
                can_wipe: true,
                unit_type: "mdma-909".into(),
                hostname: evil.into(),
                ssh_keys: evil.into(),
                wifi_ssid: evil_ssid.into(),
                wifi_country: evil.into(),
                optional_packages: Vec::new(),
                existing_data: "preserve".into(),
                other_drive: None,
                confirmed_other: None,
            }),
            vec![ExistingDrive {
                device: "/dev/nvme0n1".into(),
                partitions: vec![format!("{evil} (label: {evil})")],
                data: vec![evil.into()],
                identity: test_identity("/dev/nvme0n1"),
                all_data: vec![evil.into()],
            }],
        );
        assert!(!html.contains(evil), "unescaped markup in page");
        assert!(!html.contains(evil_ssid), "unescaped SSID in page");
        assert!(html.contains("&lt;script&gt;"));
    }

    /// A drive the plan does not repartition loses nothing to a wipe: its data is not listed
    /// as lost (the wipe would abort on it instead).
    #[test]
    fn only_a_repartitioned_drive_is_shown_losing_data() {
        let with_data = |device: &str| ExistingDrive {
            device: device.into(),
            partitions: vec![format!("{device}p1 (label: music, size: 1 MB)")],
            data: vec!["music".into()],
            identity: test_identity(device),
            all_data: vec!["music".into()],
        };
        let drives = data_lost_only_on(
            vec![with_data("/dev/nvme0n1"), with_data("/dev/nvme1n1")],
            &["/dev/nvme0n1".to_string()],
        );
        assert_eq!(drives[0].data, ["music"]);
        assert!(drives[1].data.is_empty());
        // Its partitions are still listed as found.
        assert_eq!(drives[1].partitions.len(), 1);

        let html = render(None, drives);
        assert!(
            html.contains("Data that will be lost on /dev/nvme0n1"),
            "{html}"
        );
        assert!(
            !html.contains("Data that will be lost on /dev/nvme1n1"),
            "{html}"
        );
    }

    #[test]
    fn confirmation_page_lists_partitions_and_warns_about_music() {
        let html = render(
            None,
            vec![ExistingDrive {
                device: "/dev/nvme0n1".into(),
                partitions: vec!["/dev/nvme0n1p5 (label: music, size: 3072 MB)".into()],
                data: vec!["music".into(), "photos".into()],
                identity: test_identity("/dev/nvme0n1"),
                all_data: vec!["music".into(), "photos".into()],
            }],
        );
        assert!(html.contains("/dev/nvme0n1p5 (label: music, size: 3072 MB)"));
        assert!(html.contains("name=\"wipe_confirmation\""));
        assert!(html.contains("name=\"existing_data\""));
        assert!(html.contains("value=\"preserve\""));
        assert!(html.contains("value=\"reinstall_os\""));
        assert!(html.contains("value=\"wipe_all\""));
        assert!(!html.contains("name=\"wipe_all\""));
        assert!(!html.contains("name=\"reinstall_os\""));
        assert!(html.contains("music"));
        // Every non-OS label is named as data that will be lost (Joakim, 1115).
        assert!(
            html.contains("Data that will be lost on /dev/nvme0n1: <strong>music, photos</strong>"),
            "{html}"
        );
    }

    #[test]
    fn wipe_override_hidden_when_it_cannot_help() {
        let ctx = |can_wipe| LayoutErrorContext {
            message: "m".into(),
            can_wipe,
            unit_type: "mdma-909".into(),
            hostname: "h".into(),
            ssh_keys: "k".into(),
            wifi_ssid: String::new(),
            wifi_country: String::new(),
            optional_packages: Vec::new(),
            existing_data: "preserve".into(),
            other_drive: None,
            confirmed_other: None,
        };
        assert!(render(Some(ctx(true)), Vec::new()).contains("id=\"wipe-override\""));
        assert!(!render(Some(ctx(false)), Vec::new()).contains("id=\"wipe-override\""));
    }

    // ── Wiping a drive the plan does not use (Joakim, 1135) ──────────────────

    fn context_for(
        err: &LayoutError,
        policy: &str,
        drives: &[ExistingDrive],
    ) -> LayoutErrorContext {
        LayoutErrorContext {
            message: err.to_string(),
            can_wipe: wipe_can_resolve(err),
            unit_type: "mdma-909".into(),
            hostname: "h".into(),
            ssh_keys: "k".into(),
            wifi_ssid: String::new(),
            wifi_country: String::new(),
            optional_packages: Vec::new(),
            existing_data: policy.into(),
            other_drive: other_drive_offer(err, drives),
            confirmed_other: None,
        }
    }

    fn photos_drive() -> ExistingDrive {
        ExistingDrive {
            device: "/dev/nvme1n1".into(),
            partitions: vec!["/dev/nvme1n1p1 (label: photos, size: 1 MB)".into()],
            data: vec!["photos".into()],
            identity: test_identity("/dev/nvme1n1"),
            all_data: vec!["photos".into()],
        }
    }

    fn data_on_other_drive() -> LayoutError {
        LayoutError::DataOnOtherDrive {
            device: "/dev/nvme0n1".into(),
            other: "/dev/nvme1n1".into(),
            labels: "photos".into(),
        }
    }

    #[test]
    fn data_on_another_drive_offers_its_own_wipe_bound_to_its_fingerprint() {
        let drives = vec![drive("/dev/nvme0n1", &["p1"]), photos_drive()];
        let ctx = context_for(&data_on_other_drive(), "preserve", &drives);
        let offer = ctx.other_drive.as_ref().expect("an offer");
        assert_eq!(offer.drive.device, "/dev/nvme1n1");
        assert_eq!(
            offer.fingerprint,
            drives_fingerprint(std::slice::from_ref(&photos_drive()))
        );
        // The planned drive's wipe would not resolve it, so that form is not shown.
        assert!(!ctx.can_wipe);

        let html = render(Some(ctx), drives);
        assert!(html.contains("id=\"wipe-other\""), "{html}");
        assert!(!html.contains("id=\"wipe-override\""));
        assert!(!html.contains("A wipe would not resolve this"));
        assert!(html.contains("Data that will be lost on /dev/nvme1n1: <strong>photos</strong>"));
        assert!(html.contains("/dev/nvme1n1p1 (label: photos, size: 1 MB)"));
        assert!(html.contains("name=\"wipe_other_device\" value=\"/dev/nvme1n1\""));
        let fp = drives_fingerprint(std::slice::from_ref(&photos_drive()));
        assert!(html.contains(&format!("name=\"wipe_other_fingerprint\" value=\"{fp}\"")));
        // Its own typed confirmation, never pre-filled.
        assert!(html.contains("type=\"text\" name=\"wipe_other_confirmation\""));
        assert!(!html.contains("name=\"wipe_other_confirmation\" value="));
        // The user's own policy is re-posted, not turned into a wipe of the planned drive.
        assert!(html.contains("type=\"hidden\" name=\"existing_data\" value=\"preserve\""));
        assert!(!html.contains("type=\"hidden\" name=\"existing_data\" value=\"wipe_all\""));
    }

    /// Joakim, 1149: an old system drive in the unused slot is offered with its own wipe, and
    /// all of it is listed as lost, its OS-named partitions too.
    #[test]
    fn an_old_system_drive_in_the_unused_slot_is_offered_with_all_of_it_as_data() {
        let old_system = ExistingDrive {
            device: "/dev/nvme1n1".into(),
            identity: test_identity("/dev/nvme1n1"),
            partitions: vec!["/dev/nvme1n1p1 (label: boot, size: 512 MB)".into()],
            data: Vec::new(),
            all_data: vec!["boot".into(), "root".into(), "var".into()],
        };
        let err = LayoutError::DataOnOtherDrive {
            device: "/dev/nvme0n1".into(),
            other: "/dev/nvme1n1".into(),
            labels: "boot, root, var".into(),
        };
        let drives = vec![old_system];
        let ctx = context_for(&err, "wipe_all", &drives);
        assert_eq!(
            ctx.other_drive.as_ref().unwrap().drive.data,
            ["boot", "root", "var"]
        );
        let html = render(Some(ctx), drives);
        assert!(html
            .contains("Data that will be lost on /dev/nvme1n1: <strong>boot, root, var</strong>"));
        assert!(html.contains("type=\"text\" name=\"wipe_other_confirmation\""));
    }

    #[test]
    fn the_other_wipe_form_keeps_a_wipe_all_already_confirmed_in_the_request() {
        let drives = vec![photos_drive()];
        let html = render(
            Some(context_for(&data_on_other_drive(), "wipe_all", &drives)),
            drives,
        );
        assert!(html.contains("type=\"hidden\" name=\"existing_data\" value=\"wipe_all\""));
        assert!(html.contains("type=\"hidden\" name=\"wipe_confirmation\" value=\"WIPE\""));
    }

    #[test]
    fn a_stale_other_wipe_is_offered_again_and_other_refusals_offer_none() {
        let drives = vec![photos_drive()];
        let stale = LayoutError::WipeConfirmationStale {
            device: "/dev/nvme1n1".into(),
        };
        assert!(other_drive_offer(&stale, &drives).is_some());
        let mismatch = LayoutError::Mismatch {
            device: "/dev/nvme1n1".into(),
            expected: "a".into(),
            found: "b".into(),
            hint: String::new(),
        };
        assert!(other_drive_offer(&mismatch, &drives).is_none());
        // A drive the scan no longer finds is not offered.
        assert!(other_drive_offer(&data_on_other_drive(), &[]).is_none());
        let html = render(
            Some(context_for(&data_on_other_drive(), "preserve", &[])),
            vec![],
        );
        assert!(html.contains("A wipe would not resolve this"));
    }

    #[test]
    fn the_override_re_posts_an_other_wipe_confirmed_in_the_request() {
        let mut ctx = context_for(
            &LayoutError::UnexpectedData {
                device: "/dev/nvme0n1".into(),
                labels: "unnamed partition /dev/nvme0n1p1".into(),
            },
            "preserve",
            &[],
        );
        assert!(
            ctx.can_wipe,
            "a wipe of the planned drive resolves unexpected data on it"
        );
        ctx.confirmed_other = Some(OtherDriveWipe {
            device: NvmeDisk::parse("/dev/nvme1n1").unwrap(),
            fingerprint: DrivesFingerprint::parse(FP).unwrap(),
        });
        let html = render(Some(ctx), vec![]);
        assert!(html.contains("name=\"wipe_other_device\" value=\"/dev/nvme1n1\""));
        assert!(html.contains("name=\"wipe_other_fingerprint\" value=\"0123456789abcdef\""));
        assert!(html.contains("name=\"wipe_other_confirmation\" value=\"WIPE\""));
    }

    /// A drive with no identity makes the scan fail (describe_existing_drives gives this
    /// error's text): the refusal says so, not that the drives changed.
    #[test]
    fn a_wipe_refused_by_a_drive_without_identity_says_why() {
        let reason = LayoutError::NoIdentity {
            device: "/dev/nvme1n1".into(),
        }
        .to_string();
        let notice = wipe_refusal_notice(&Some(reason));
        assert!(notice.contains("/dev/nvme1n1 has no identity"), "{notice}");
        assert!(
            !notice.contains("changed since this page was loaded"),
            "{notice}"
        );
        assert_eq!(wipe_refusal_notice(&None), DRIVES_CHANGED_NOTICE);
        // And a scan that failed never confirms the wipe.
        assert!(!wipe_fingerprint_confirmed(FP, None));
    }

    const FP: &str = "0123456789abcdef";

    #[test]
    fn an_other_drive_wipe_needs_its_own_typed_confirmation() {
        assert_eq!(resolve_wipe_other("", "", ""), Ok(None));
        assert_eq!(resolve_wipe_other("  ", "WIPE", FP), Ok(None));
        let err = resolve_wipe_other("/dev/nvme1n1", "", FP).unwrap_err();
        assert!(
            err.contains("Wiping /dev/nvme1n1 requires typing WIPE"),
            "{err}"
        );
        assert!(resolve_wipe_other("/dev/nvme1n1", "wipe", FP).is_err());
        assert!(resolve_wipe_other("/dev/nvme1n1", "WIPE", "").is_err());
        // Parsed: a whole NVMe disk and a real fingerprint only.
        assert!(resolve_wipe_other("/dev/nvme1n1", "WIPE", "f").is_err());
        for device in ["/dev/nvme1n1p1", "/dev/sda", "/dev/nvme1"] {
            let err = resolve_wipe_other(device, "WIPE", FP).unwrap_err();
            assert!(err.contains("not a whole NVMe disk"), "{device}: {err}");
        }
        for device in ["nvme1n1", "/etc/passwd"] {
            assert!(resolve_wipe_other(device, "WIPE", FP).is_err(), "{device}");
        }
        assert_eq!(
            resolve_wipe_other("/dev/nvme1n1", "WIPE", FP),
            Ok(Some(OtherDriveWipe {
                device: NvmeDisk::parse("/dev/nvme1n1").unwrap(),
                fingerprint: DrivesFingerprint::parse(FP).unwrap(),
            }))
        );
    }

    #[test]
    fn the_other_wipe_fields_are_read_from_the_form() {
        let body = b"unit_type=mdma-909&hostname=h&ssh_keys=k&wipe_other_device=%2Fdev%2Fnvme1n1\
&wipe_other_confirmation=WIPE&wipe_other_fingerprint=f";
        let (form, _) = parse_provision_body(body).unwrap();
        assert_eq!(form.wipe_other_device, "/dev/nvme1n1");
        assert_eq!(form.wipe_other_confirmation, "WIPE");
        assert_eq!(form.wipe_other_fingerprint, "f");
    }

    #[test]
    fn override_form_posts_wipe_all_once_and_main_form_defaults_to_preserve() {
        let html = render(
            Some(LayoutErrorContext {
                message: "m".into(),
                can_wipe: true,
                unit_type: "mdma-909".into(),
                hostname: "h".into(),
                ssh_keys: "k".into(),
                wifi_ssid: String::new(),
                wifi_country: String::new(),
                optional_packages: Vec::new(),
                existing_data: "preserve".into(),
                other_drive: None,
                confirmed_other: None,
            }),
            Vec::new(),
        );
        let hidden = "type=\"hidden\" name=\"existing_data\" value=\"wipe_all\"";
        assert_eq!(html.matches(hidden).count(), 1);
        let preserve = html
            .find("value=\"preserve\"")
            .expect("preserve radio present");
        let tag_end = html[preserve..].find('>').expect("tag end") + preserve;
        assert!(html[preserve..tag_end].contains("checked"));
        assert!(html[preserve..tag_end].contains("autocomplete=\"off\""));
    }

    // ---- wifi ----

    const GOOD_PSK: &str = "correct horse battery";

    #[test]
    fn all_blank_wifi_is_none() {
        assert_eq!(resolve_network("", "", ""), Ok(None));
        assert_eq!(resolve_network("  ", "", " "), Ok(None));
    }

    #[rstest]
    #[case("1234567")]
    #[case("pässword-long-enough")]
    fn invalid_passphrase_error_does_not_echo_the_passphrase(#[case] psk: &str) {
        let err = resolve_network("net", psk, "SE").unwrap_err();
        assert!(err.contains("password"), "got: {err}");
        assert!(!err.contains(psk), "error leaks the passphrase: {err}");
    }

    #[test]
    fn valid_trio_resolves_and_normalises() {
        let net = resolve_network("  Home Net ", GOOD_PSK, " se ")
            .unwrap()
            .expect("some network");
        assert_eq!(net.ssid().as_str(), "Home Net");
        assert_eq!(net.country().as_str(), "SE");
    }

    #[test]
    fn passphrase_is_not_trimmed() {
        let spaced = resolve_network("net", "  spaced out  ", "SE")
            .unwrap()
            .unwrap();
        let trimmed = resolve_network("net", "spaced out", "SE").unwrap().unwrap();
        assert_ne!(spaced.psk(), trimmed.psk());
    }

    #[rstest]
    #[case("net", "", "SE")]
    #[case("net", "", "")]
    #[case("", GOOD_PSK, "SE")]
    #[case("", GOOD_PSK, "")]
    #[case("net", GOOD_PSK, "")]
    #[case("", "", "SE")]
    #[case("net", GOOD_PSK, "  ")]
    fn incomplete_wifi_is_rejected(#[case] ssid: &str, #[case] psk: &str, #[case] country: &str) {
        let err = resolve_network(ssid, psk, country).unwrap_err();
        assert!(err.ends_with("Nothing was changed."), "got: {err}");
    }

    #[rstest]
    #[case(&"s".repeat(33), GOOD_PSK, "SE", "network name")]
    #[case("net", "short", "SE", "password")]
    #[case("net", GOOD_PSK, "SWE", "country")]
    #[case("net", GOOD_PSK, "S1", "country")]
    fn invalid_wifi_values_are_rejected(
        #[case] ssid: &str,
        #[case] psk: &str,
        #[case] country: &str,
        #[case] what: &str,
    ) {
        let err = resolve_network(ssid, psk, country).unwrap_err();
        assert!(err.contains(what), "got: {err}");
        assert!(err.ends_with("Nothing was changed."), "got: {err}");
    }

    fn form_with_psk(psk: String) -> ProvisionForm {
        ProvisionForm {
            unit_type: "mdma-909".into(),
            hostname: "h".into(),
            ssh_keys: "k".into(),
            existing_data: ExistingDataPolicy::Preserve,
            wipe_confirmation: String::new(),
            wipe_fingerprint: String::new(),
            wipe_other_device: String::new(),
            wipe_other_confirmation: String::new(),
            wipe_other_fingerprint: String::new(),
            wifi_ssid: "net".into(),
            wifi_psk: psk,
            wifi_country: "SE".into(),
            console_password: String::new(),
            console_password_repeat: String::new(),
        }
    }

    const CONSOLE_PW: &str = "Zq9-console-pw-never-echo";

    #[test]
    fn form_debug_redacts_console_password() {
        let mut form = form_with_psk(String::new());
        form.console_password = CONSOLE_PW.into();
        form.console_password_repeat = CONSOLE_PW.into();
        let debug = format!("{form:?}");
        assert!(!debug.contains(CONSOLE_PW), "{debug}");
        assert!(debug.contains("console_password: <redacted>"), "{debug}");
        assert!(
            debug.contains("console_password_repeat: <redacted>"),
            "{debug}"
        );
    }

    #[test]
    fn console_password_error_says_to_retype_and_never_echoes() {
        let err = ConsolePassword::parse(CONSOLE_PW, "different-repeat").unwrap_err();
        let message = console_password_error(&err);
        assert!(message.contains("type it again"), "{message}");
        assert!(!message.contains(CONSOLE_PW), "{message}");
        assert!(!message.contains("different-repeat"), "{message}");
    }

    #[test]
    fn main_form_has_console_password_fields_without_values() {
        let html = render(None, Vec::new());
        for name in ["console_password", "console_password_repeat"] {
            let marker = format!("name=\"{name}\"");
            let start = html
                .find(&marker)
                .unwrap_or_else(|| panic!("{name} missing"));
            let tag_start = html[..start].rfind('<').unwrap();
            let tag_end = start + html[start..].find('>').unwrap();
            let tag = &html[tag_start..tag_end];
            assert!(tag.contains("type=\"password\""), "{tag}");
            assert!(tag.contains("autocomplete=\"new-password\""), "{tag}");
            assert!(!tag.contains("value="), "{tag}");
        }
        assert!(html.contains("SSH stays key-only."));
    }

    #[test]
    fn override_page_asks_for_the_console_password_again_without_echo() {
        let html = render(
            Some(LayoutErrorContext {
                message: "m".into(),
                can_wipe: true,
                unit_type: "mdma-909".into(),
                hostname: "h".into(),
                ssh_keys: "k".into(),
                wifi_ssid: String::new(),
                wifi_country: String::new(),
                optional_packages: Vec::new(),
                existing_data: "preserve".into(),
                other_drive: None,
                confirmed_other: None,
            }),
            Vec::new(),
        );
        let start = html
            .find("name=\"console_password\" id=\"override_console_password\"")
            .expect("override console password input");
        let end = start + html[start..].find('>').unwrap();
        assert!(!html[start..end].contains("value="));
        assert!(html
            .contains("name=\"console_password_repeat\" id=\"override_console_password_repeat\""));
        assert!(!html.contains("type=\"hidden\" name=\"console_password"));
    }

    #[test]
    fn form_debug_marks_empty_and_redacted_psk() {
        assert!(format!("{:?}", form_with_psk(String::new())).contains("wifi_psk: <empty>"));
        assert!(format!("{:?}", form_with_psk(GOOD_PSK.into())).contains("wifi_psk: <redacted>"));
    }

    mod props {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn form_debug_never_contains_psk(psk in "[ -~]{8,63}[g-zG-Z]") {
                let debug = format!("{:?}", form_with_psk(psk.clone()));
                prop_assert!(!debug.contains(&psk));
            }
        }
    }

    #[test]
    fn override_page_never_echoes_the_psk() {
        let psk = "Zq9-never-echo-me";
        let form = form_with_psk(psk.into());
        let html = render(
            Some(LayoutErrorContext {
                message: "m".into(),
                can_wipe: true,
                unit_type: form.unit_type.clone(),
                hostname: form.hostname.clone(),
                ssh_keys: form.ssh_keys.clone(),
                wifi_ssid: form.wifi_ssid.clone(),
                wifi_country: form.wifi_country.clone(),
                optional_packages: Vec::new(),
                existing_data: "preserve".into(),
                other_drive: None,
                confirmed_other: None,
            }),
            Vec::new(),
        );
        assert!(!html.contains(psk));
        assert!(html.contains("name=\"wifi_ssid\" value=\"net\""));
        assert!(html.contains("name=\"wifi_country\" value=\"SE\""));
        // The visible password input for the override has no value and is
        // required because an SSID was given.
        let start = html
            .find("name=\"wifi_psk\" id=\"override_wifi_psk\"")
            .unwrap();
        let end = start + html[start..].find('>').unwrap();
        let tag = &html[start..end];
        assert!(!tag.contains("value="), "got: {tag}");
        assert!(tag.contains("required"), "got: {tag}");
        assert!(tag.contains("autocomplete=\"new-password\""), "got: {tag}");
    }

    // ---- network source ----

    const WIFI_WARNING: &str = "Provisioning over wifi: in some cases (Argon NEO 5) the NVMe may drop while wifi is active; ethernet is recommended.";

    const INSTALLED_PSK: &str = "installed-psk-do-not-show";

    fn installed_conf(freq_list: Option<&str>) -> wifi_config::InstalledWifiConf {
        let freq = freq_list.map_or(String::new(), |f| format!("    freq_list={f}\n"));
        wifi_config::InstalledWifiConf::parse(&format!(
            "country=SE\nnetwork={{\n    ssid=\"Home <Net>\"\n    psk=\"{INSTALLED_PSK}\"\n{freq}}}\n"
        ))
        .expect("usable conf")
    }

    fn wifi_outcome(has_freq_list: bool) -> NetworkFallback {
        NetworkFallback::WifiFromInstalledSystem {
            conf: installed_conf(has_freq_list.then_some("5180 5200")),
        }
    }

    // ---- carrying the installed wifi over ----

    const NOTE_ID: &str = "id=\"wifi-carry-over-note\"";

    #[test]
    fn blank_fields_carry_the_installed_wifi_over() {
        let network = wifi_outcome(true);
        let setup = resolve_wifi("", "", "", &network).unwrap();
        assert_eq!(
            setup,
            WifiSetup::CarriedOver(installed_conf(Some("5180 5200")))
        );
    }

    #[test]
    fn filled_fields_win_over_the_installed_wifi() {
        let network = wifi_outcome(true);
        let setup = resolve_wifi("Other Net", GOOD_PSK, "se", &network).unwrap();
        let WifiSetup::FromForm(net) = setup else {
            panic!("expected the form to win, got {setup:?}");
        };
        assert_eq!(net.ssid().as_str(), "Other Net");
    }

    #[test]
    fn incomplete_fields_are_rejected_even_when_wifi_could_be_carried_over() {
        let network = wifi_outcome(true);
        let err = resolve_wifi("Other Net", "", "SE", &network).unwrap_err();
        assert!(err.ends_with("Nothing was changed."), "got: {err}");
    }

    #[rstest]
    #[case(NetworkFallback::Skipped)]
    #[case(NetworkFallback::Ethernet)]
    #[case(NetworkFallback::NoWifiHardware)]
    #[case(NetworkFallback::NoInstalledSystem)]
    #[case(NetworkFallback::Failed("x".into()))]
    fn blank_fields_without_installed_wifi_mean_no_wifi(#[case] network: NetworkFallback) {
        assert_eq!(resolve_wifi("", "", "", &network), Ok(WifiSetup::None));
    }

    #[test]
    fn ethernet_with_filled_fields_is_unchanged() {
        let setup = resolve_wifi("Home", GOOD_PSK, "SE", &NetworkFallback::Ethernet).unwrap();
        assert!(matches!(setup, WifiSetup::FromForm(_)));
    }

    #[test]
    fn form_shows_the_keep_note_for_installed_wifi_without_the_psk() {
        let html = render_with_network(wifi_outcome(true), None, Vec::new());
        assert!(html.contains(NOTE_ID), "note missing");
        assert!(
            html.contains("Leave blank to keep the current wifi settings (SSID Home &lt;Net&gt;).")
        );
        assert!(!html.contains(INSTALLED_PSK));
    }

    #[rstest]
    #[case(NetworkFallback::Ethernet)]
    #[case(NetworkFallback::Skipped)]
    #[case(NetworkFallback::NoWifiHardware)]
    #[case(NetworkFallback::NoInstalledSystem)]
    #[case(NetworkFallback::Failed("x".into()))]
    fn form_has_no_keep_note_without_installed_wifi(#[case] network: NetworkFallback) {
        let html = render_with_network(network, None, Vec::new());
        assert!(!html.contains(NOTE_ID));
        assert!(!html.contains("Leave blank to keep the current wifi settings"));
    }

    #[test]
    fn page_shows_ethernet_without_wifi_warning() {
        let html = render_with_network(NetworkFallback::Ethernet, None, Vec::new());
        assert!(html.contains("Network: ethernet"));
        assert!(!html.contains(WIFI_WARNING));
    }

    #[rstest]
    #[case(NetworkFallback::Skipped)]
    #[case(NetworkFallback::NoWifiHardware)]
    #[case(NetworkFallback::NoInstalledSystem)]
    #[case(NetworkFallback::Failed("mounting failed".into()))]
    fn page_shows_no_network_without_wifi_warning(#[case] outcome: NetworkFallback) {
        let html = render_with_network(outcome, None, Vec::new());
        assert!(html.contains("Network: none detected"));
        assert!(!html.contains(WIFI_WARNING));
        assert!(!html.contains("mounting failed"));
    }

    #[test]
    fn page_shows_wifi_ssid_pinned_and_warns() {
        let html = render_with_network(wifi_outcome(true), None, Vec::new());
        // SSIDs come from a disk and are escaped.
        assert!(html.contains(
            "Network: wifi from installed system \u{2014} SSID Home &lt;Net&gt; (5 GHz pinned)"
        ));
        assert!(!html.contains("Home <Net>"));
        assert!(html.contains(WIFI_WARNING));
    }

    #[test]
    fn page_labels_a_non_five_ghz_pin_as_frequencies_pinned() {
        let outcome = NetworkFallback::WifiFromInstalledSystem {
            conf: installed_conf(Some("2412 5180")),
        };
        let html = render_with_network(outcome, None, Vec::new());
        assert!(html.contains("SSID Home &lt;Net&gt; (frequencies pinned)"));
        assert!(!html.contains("5 GHz pinned"));
    }

    #[test]
    fn page_omits_pinned_note_without_freq_list_but_still_warns() {
        let html = render_with_network(wifi_outcome(false), None, Vec::new());
        assert!(html.contains("SSID Home &lt;Net&gt;"));
        assert!(!html.contains("5 GHz pinned"));
        assert!(html.contains(WIFI_WARNING));
    }

    #[test]
    fn wifi_warning_sits_above_the_provisioning_form_which_stays_available() {
        let html = render_with_network(wifi_outcome(true), None, Vec::new());
        let warning = html.find(WIFI_WARNING).expect("warning");
        let form = html
            .find("id=\"provision_button\"")
            .expect("provision button");
        assert!(warning < form);
        assert!(!html.contains("id=\"provision_button\" disabled"));
    }

    #[test]
    fn ssh_keys_with_comments_round_trip_through_the_override_form() {
        let keys = "ssh-ed25519 AAAAC3Nza owner@laptop\nssh-rsa AAAAB3Nza helper \"q\" <x>";
        let html = render(
            Some(LayoutErrorContext {
                message: "m".into(),
                can_wipe: true,
                unit_type: "mdma-909".into(),
                hostname: "h".into(),
                ssh_keys: keys.into(),
                wifi_ssid: String::new(),
                wifi_country: String::new(),
                optional_packages: Vec::new(),
                existing_data: "preserve".into(),
                other_drive: None,
                confirmed_other: None,
            }),
            Vec::new(),
        );
        let marker = "name=\"ssh_keys\" value=\"";
        let start = html.find(marker).expect("hidden ssh_keys field") + marker.len();
        let end = start + html[start..].find('"').expect("closing quote");
        let escaped = &html[start..end];
        assert!(escaped.contains("owner@laptop"), "got: {escaped}");
        assert!(escaped.contains('\n'), "newline kept: {escaped}");
        assert!(!escaped.contains('<'), "unescaped markup: {escaped}");
        // Un-escaping what the browser would post back gives the original text.
        let posted = escaped
            .replace("&#60;", "<")
            .replace("&#62;", ">")
            .replace("&#38;", "&");
        assert!(posted.starts_with("ssh-ed25519 AAAAC3Nza owner@laptop\nssh-rsa"));
    }

    #[tokio::test]
    async fn form_accepts_multi_line_ssh_keys_and_the_old_field_name() {
        let post = |body: &'static str| async move {
            parse_provision_body(body.as_bytes())
                .map(|(f, _)| f)
                .expect("form parses")
        };
        let many =
            post("unit_type=mdma-909&hostname=h&ssh_keys=ssh-rsa+AAAA+a%0D%0Assh-rsa+BBBB+b").await;
        assert_eq!(many.ssh_keys, "ssh-rsa AAAA a\r\nssh-rsa BBBB b");
        assert_eq!(
            SshPublicKeys::parse(&many.ssh_keys)
                .unwrap()
                .as_slice()
                .len(),
            2
        );
        let old = post("unit_type=mdma-909&hostname=h&ssh_key=ssh-rsa+AAAA+a").await;
        assert_eq!(old.ssh_keys, "ssh-rsa AAAA a");
    }

    #[test]
    fn override_psk_not_required_without_ssid() {
        let html = render(
            Some(LayoutErrorContext {
                message: "m".into(),
                can_wipe: true,
                unit_type: "mdma-909".into(),
                hostname: "h".into(),
                ssh_keys: "k".into(),
                wifi_ssid: String::new(),
                wifi_country: String::new(),
                optional_packages: Vec::new(),
                existing_data: "preserve".into(),
                other_drive: None,
                confirmed_other: None,
            }),
            Vec::new(),
        );
        let start = html
            .find("name=\"wifi_psk\" id=\"override_wifi_psk\"")
            .unwrap();
        let end = start + html[start..].find('>').unwrap();
        assert!(!html[start..end].contains("required"));
    }

    // ---- node profiles (ADR-071) ----

    use crate::node_profiles::MDMA_TOML;

    fn mdma_profile() -> Result<NodeProfile, ProfileError> {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("mdma.toml"), MDMA_TOML).unwrap();
        node_profiles::load(dir.path())
    }

    fn checkbox<'a>(html: &'a str, package: &str) -> &'a str {
        let marker = format!("name=\"optional_package\" value=\"{package}\"");
        let start = html
            .find(&marker)
            .unwrap_or_else(|| panic!("{package} missing"));
        let tag_start = html[..start].rfind('<').unwrap();
        let tag_end = start + html[start..].find('>').unwrap();
        &html[tag_start..tag_end]
    }

    #[test]
    fn the_form_offers_the_profiles_optional_packages_as_they_pre_check_them() {
        let (choices, error) = profile_view(&mdma_profile(), None);
        assert_eq!(error, None);
        assert_eq!(
            choices,
            [
                ("mdma-bandcamp", true),
                ("mdma-capture", false),
                ("mdma-share", false),
                ("mdma-usb", false),
            ]
            .map(|(name, checked)| OptionalChoice {
                name: name.into(),
                checked
            })
        );
    }

    #[test]
    fn a_re_shown_form_keeps_what_was_chosen() {
        let chosen = [PackageName::new("mdma-usb").unwrap()];
        let (choices, _) = profile_view(&mdma_profile(), Some(&chosen));
        let checked: Vec<_> = choices
            .iter()
            .filter(|c| c.checked)
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(checked, ["mdma-usb"]);
    }

    #[test]
    fn the_page_renders_one_checkbox_per_optional_package() {
        let html = render(None, Vec::new());
        assert!(checkbox(&html, "mdma-bandcamp").contains("checked"));
        assert!(!checkbox(&html, "mdma-usb").contains("checked"));
        assert!(checkbox(&html, "mdma-usb").contains("type=\"checkbox\""));
        assert!(!html.contains("id=\"profile-error\""));
    }

    #[test]
    fn the_wipe_override_re_posts_the_chosen_packages() {
        let html = render(
            Some(LayoutErrorContext {
                message: "m".into(),
                can_wipe: true,
                unit_type: "mdma-909".into(),
                hostname: "h".into(),
                ssh_keys: "k".into(),
                wifi_ssid: String::new(),
                wifi_country: String::new(),
                optional_packages: vec!["mdma-usb".into()],
                existing_data: "preserve".into(),
                other_drive: None,
                confirmed_other: None,
            }),
            Vec::new(),
        );
        assert!(
            html.contains("<input type=\"hidden\" name=\"optional_package\" value=\"mdma-usb\">")
        );
    }

    #[test]
    fn without_a_profile_the_page_explains_and_offers_no_form() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (optional_packages, profile_error) =
            profile_view(&node_profiles::load(dir.path()), None);
        assert!(optional_packages.is_empty());
        let html = IndexTemplate {
            optional_packages,
            profile_error,
            ..template_for_tests()
        }
        .render()
        .unwrap();
        assert!(html.contains("id=\"profile-error\""), "{html}");
        assert!(html.contains("no node profile is installed"), "{html}");
        assert!(!html.contains("action=\"/provision\""), "{html}");
        assert!(!html.contains("id=\"provision_button\""), "{html}");
    }

    #[test]
    fn a_profile_declaring_the_beacon_admin_is_shown_on_the_page() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("mdma.toml"), MDMA_TOML).unwrap();
        std::fs::write(
            dir.path().join("home.toml"),
            "packages = []\n[[user]]\nname = \"admin\"\nshell = \"/bin/sh\"\n",
        )
        .unwrap();
        let (optional_packages, profile_error) =
            profile_view(&node_profiles::load(dir.path()), None);
        let html = IndexTemplate {
            optional_packages,
            profile_error,
            ..template_for_tests()
        }
        .render()
        .unwrap();
        assert!(html.contains("id=\"profile-error\""), "{html}");
        assert!(
            html.contains("node profile home declares the user admin"),
            "{html}"
        );
        assert!(!html.contains("id=\"provision_button\""), "{html}");
    }

    fn template_for_tests() -> IndexTemplate {
        IndexTemplate {
            network: NetworkFallback::NoInstalledSystem,
            hardware: HardwareInfo {
                model: "Raspberry Pi 5".into(),
                serial: None,
                memory_mb: None,
                nvme_drives: Vec::new(),
            },
            version: "v".into(),
            build_time: "t",
            layout_error: None,
            wipe_fingerprint: String::new(),
            existing_drives: Vec::new(),
            existing_drives_error: None,
            wipe_word: WIPE_CONFIRMATION,
            notice: None,
            optional_packages: Vec::new(),
            profile_error: None,
        }
    }

    #[test]
    fn the_body_carries_the_chosen_packages() {
        let (form, chosen) = parse_provision_body(
            b"unit_type=mdma-909&hostname=h&ssh_keys=k&optional_package=mdma-bandcamp&optional_package=mdma-usb",
        )
        .expect("parses");
        assert_eq!(form.hostname, "h");
        assert_eq!(
            chosen,
            [
                PackageName::new("mdma-bandcamp").unwrap(),
                PackageName::new("mdma-usb").unwrap()
            ]
        );
        let (_, none) = parse_provision_body(b"unit_type=mdma-909&hostname=h&ssh_keys=k").unwrap();
        assert!(none.is_empty(), "unchecked boxes post nothing");
    }

    #[test]
    fn a_chosen_package_that_is_no_package_name_is_refused() {
        let err = parse_provision_body(
            b"unit_type=mdma-909&hostname=h&ssh_keys=k&optional_package=a%20b",
        )
        .unwrap_err();
        assert!(err.contains("Nothing was changed"), "{err}");
    }

    fn test_state(profiles_dir: &std::path::Path) -> AppState {
        use std::sync::Arc;
        use tokio::sync::Mutex;
        AppState {
            hardware: Arc::new(Mutex::new(template_for_tests().hardware)),
            config: crate::config::Config {
                port: 0,
                execution_mode: crate::actions::ExecutionMode::DryRun,
                log_file: profiles_dir.join("log"),
                profiles_dir: profiles_dir.to_path_buf(),
            },
            network: NetworkFallback::NoInstalledSystem,
            log_path: profiles_dir.join("log"),
            provision_start: Arc::new(Mutex::new(None)),
        }
    }

    const VALID_BODY: &str = "unit_type=mdma-909&hostname=test-909&ssh_keys=ssh-ed25519+AAAAC3NzaC1lZDI1NTE5AAAAIA96k1y1Y1326DtI4csBGXSqu57wjNuBYEkyjUQ3uS7x+t";

    #[tokio::test]
    async fn provisioning_without_a_profile_is_refused_before_anything_starts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = test_state(dir.path());
        let (status, Html(html)) = provision(
            State(state.clone()),
            RawForm(axum::body::Bytes::from_static(VALID_BODY.as_bytes())),
        )
        .await
        .expect("a page, not an error");
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(html.contains("id=\"profile-error\""), "{html}");
        assert!(
            state.provision_start.lock().await.is_none(),
            "no provisioning task may wait to start"
        );
    }

    #[tokio::test]
    async fn a_choice_the_profiles_do_not_offer_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("mdma.toml"), MDMA_TOML).unwrap();
        let state = test_state(dir.path());
        let body = format!("{VALID_BODY}&optional_package=vim");
        let err = provision(State(state.clone()), RawForm(axum::body::Bytes::from(body)))
            .await
            .unwrap_err();
        match err {
            AppError::Validation(message) => assert!(
                message.contains("vim is not an optional package"),
                "{message}"
            ),
            other => panic!("expected a validation error, got {other:?}"),
        }
        assert!(state.provision_start.lock().await.is_none());
    }
}
