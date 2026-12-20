//! USB media: listing, mounting read-only under a root-owned directory, and the one marker write
//! (ADR-039 §3).
//!
//! mdma-admin is privileged and mdma-usb is not trusted: the only thing a request contributes is
//! a [`KernelName`], which cannot hold a separator or a dot. Everything else is decided here:
//!
//! - the device must be in a fresh sysfs scan (so behind a USB bus and not the machine's own
//!   disk, with a medium),
//!   carry vfat or exfat (an explicit import, [`Purpose::Import`], also NTFS and HFS+, ADR-048),
//!   have nothing stacked on it and have no part of its disk mounted elsewhere;
//! - the source is `/dev/<name>` and the mount point `<root>/<name>`, both built from the checked
//!   name;
//! - the mount root is `/run/mdma-usb`, **root-owned directly under root-owned `/run`**, so no
//!   unprivileged user can replace a directory in it with a symlink: it is checked on every mount
//!   (a real directory, owned by root, writable by nobody else) and so is each mount point;
//! - the medium is pinned by its `diskseq`, read again after the mount: a card swapped while the
//!   mount ran is unmounted and refused;
//! - the mount is `ro,nosuid,nodev,noexec`. A client cannot ask for read-write: `Mount` refuses
//!   it, and only [`Purpose::WriteMarker`] maps to a read-write mount. That is the one write to a
//!   medium, and `WriteMarker` is its only request: it refuses a medium other than the one the
//!   client listed (before mounting anything), mounts read-write for root alone (the same
//!   checks, the same pin), writes exactly `/.mdma/device.json` from a typed id, and unmounts.

use admin_ipc_protocol::{AdminRequest, AdminResponse};
use device_registry::write_marker as write_marker_file;
use removable_media::{
    mount_point, parse_mountinfo, power_off_paths, scan, scan_mounted, validate_mountable, DiskSeq,
    KernelName, MountEntry, MountIntent, MountMode, MountType, RemovableDevice, Roots,
};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use usb_protocol::DeviceId;

/// The `diskseq` each mounted device had when this service mounted it. A mount is only ever
/// handed out again for the medium it was made for: a card swapped since (or a service that
/// restarted and so remembers nothing) gets the old mount torn down and a fresh one made.
#[derive(Default)]
pub struct Pins(Mutex<HashMap<KernelName, DiskSeq>>);

impl Pins {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<KernelName, DiskSeq>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn get(&self, name: &KernelName) -> Option<DiskSeq> {
        self.lock().get(name).copied()
    }

    fn pin(&self, name: &KernelName, diskseq: DiskSeq) {
        self.lock().insert(name.clone(), diskseq);
    }

    fn forget(&self, name: &KernelName) {
        self.lock().remove(name);
    }
}

/// Where everything is read from and mounted to.
pub struct RemovableEnv {
    /// Sysfs, udev, and the one mount table (`/proc/self/mountinfo`) and swap table.
    pub roots: Roots,
    /// `/dev`.
    pub dev_root: PathBuf,
    /// `/run/mdma-usb`: one directory per mounted device.
    pub mount_root: PathBuf,
    /// The user that must own the mount root and every mount point: root. Injected, so a test
    /// that is not root can say who it is, and refuse a directory that is somebody else's.
    pub owner_uid: u32,
    /// The group that can read what is mounted.
    pub gid: u32,
    /// The `mdma` user. Only an HFS+ import mount is owned by it (see [`mount_data`]).
    pub uid: u32,
}

impl RemovableEnv {
    pub fn system(uid: u32, gid: u32) -> Self {
        Self {
            roots: Roots::system(),
            dev_root: PathBuf::from("/dev"),
            mount_root: PathBuf::from("/run/mdma-usb"),
            owner_uid: 0,
            gid,
            uid,
        }
    }
}

/// The system calls that mount and unmount. A trait so tests mount nothing.
pub trait Mounter {
    /// Mount `source` at `target` as `fs_type` in `mode`, `nosuid,nodev,noexec`, readable by
    /// `gid` and by nobody else. `uid` is the `mdma` user, used only where [`mount_data`] says.
    fn mount(
        &self,
        source: &Path,
        target: &Path,
        fs_type: MountType,
        uid: u32,
        gid: u32,
        mode: MountMode,
    ) -> io::Result<()>;

    /// Flush and unmount `target`, without following a symlink at its end.
    fn unmount(&self, target: &Path) -> io::Result<()>;

    /// Detach `target` now and let the kernel finish when it stops being busy (`MNT_DETACH`).
    fn unmount_detach(&self, target: &Path) -> io::Result<()>;
}

/// Unmount `target`, and if it is busy detach it instead: a mount that must not be handed out
/// again has to go even while someone holds it open.
fn teardown(mounter: &dyn Mounter, target: &Path) -> io::Result<()> {
    match mounter.unmount(target) {
        Err(e) if e.raw_os_error() == Some(libc::EBUSY) => mounter.unmount_detach(target),
        other => other,
    }
}

/// The kernel's.
pub struct SystemMounter;

fn c_path(path: &Path) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL"))
}

/// The mount data for `fs_type`. Read-only: owned by root, readable by `gid`, files `0440` and
/// directories `0550` (`fmask` and `dmask` are the bits taken away). Read-write: owned by root and
/// closed to everybody else (`0600`, `0700`), so no one but root can touch the medium while it is
/// writable. Either way timestamps are read as the wall clock they were written as
/// (`time_offset=0`), whatever the node's own time zone says, which is what the recorder's
/// readings need (ADR-039 §6.4).
///
/// Each driver gets only the options it knows (an unknown option fails the mount):
/// - vfat and exfat: `fmask`, `dmask` and `time_offset`; vfat spells the charset `utf8`;
/// - ntfs3 (import): `fmask`, `dmask` and `iocharset`, no `time_offset`;
/// - hfsplus (import): one `umask` for files and directories, and `nls`. A Mac stores an owner and
///   a mode on every file, and the stored mode is always kept (`umask` only fills in what the
///   drive leaves empty). On kernels with `HFSPLUS_SB_UID`/`HFSPLUS_SB_GID`, an explicit `uid=`
///   or `gid=` overrides the stored owner on every inode. This mount relies on that: owned by the
///   `mdma` user (`uid`) instead of root, a Mac `0600` or `0700` entry is readable through its
///   owner bits. If the node's kernel does not override, such entries read as unreadable (and the
///   plan says so). The mount is still `ro,nosuid,nodev,noexec`. **Verify on the node's kernel
///   (ADR-048 slice I0).**
///
/// `None` for a read-write mount of a driver that is import-only: it is refused, so it cannot be
/// made.
pub fn mount_data(fs_type: MountType, uid: u32, gid: u32, mode: MountMode) -> Option<String> {
    if mode == MountMode::ReadWrite && !fs_type.may_write() {
        return None;
    }
    let (owner_gid, fmask, dmask) = match mode {
        MountMode::ReadOnly => (gid, "0337", "0227"),
        MountMode::ReadWrite => (0, "0177", "0077"),
    };
    Some(match fs_type {
        MountType::Vfat => {
            format!("uid=0,gid={owner_gid},fmask={fmask},dmask={dmask},utf8,time_offset=0")
        }
        MountType::Exfat => format!(
            "uid=0,gid={owner_gid},fmask={fmask},dmask={dmask},iocharset=utf8,time_offset=0"
        ),
        MountType::Ntfs3 => {
            format!("uid=0,gid={owner_gid},fmask={fmask},dmask={dmask},iocharset=utf8")
        }
        // The directory mask also gives files 0440: a file starts from 0666, a directory from
        // 0777.
        MountType::Hfsplus => format!("uid={uid},gid={owner_gid},umask={dmask},nls=utf8"),
    })
}

/// Whether the mount at `target` in the mount table `text` has `option` (`nosymfollow`).
///
/// A kernel before Linux 5.10 ignores the `MS_NOSYMFOLLOW` bit, and the table then does not show
/// the option: an import mount is refused for that (ADR-048 §4), the walk's never following a link
/// being the other lock, not the only one.
fn mount_has_option(text: &str, target: &Path, option: &str) -> bool {
    parse_mountinfo(text)
        .iter()
        .any(|entry| entry.target == target && entry.options.iter().any(|o| o == option))
}

/// The mount flags for `mode`: never `exec`, never a device or a setuid file, never a followed
/// symlink (an import mount, and so every mount: FAT and exFAT have no links to follow);
/// read-only unless read-write was asked for.
fn mount_flags(mode: MountMode) -> libc::c_ulong {
    let base = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC | libc::MS_NOSYMFOLLOW;
    match mode {
        MountMode::ReadOnly => base | libc::MS_RDONLY,
        MountMode::ReadWrite => base,
    }
}

impl Mounter for SystemMounter {
    fn mount(
        &self,
        source: &Path,
        target: &Path,
        fs_type: MountType,
        uid: u32,
        gid: u32,
        mode: MountMode,
    ) -> io::Result<()> {
        let data = mount_data(fs_type, uid, gid, mode).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{fs_type} is never mounted read-write"),
            )
        })?;
        let source = c_path(source)?;
        let target = c_path(target)?;
        let fs_type_c = std::ffi::CString::new(fs_type.as_str()).expect("no NUL in a type name");
        let data = std::ffi::CString::new(data).expect("no NUL in mount data");
        let flags = mount_flags(mode);
        // SAFETY: every pointer is a NUL-terminated string that outlives the call.
        let rc = unsafe {
            libc::mount(
                source.as_ptr(),
                target.as_ptr(),
                fs_type_c.as_ptr(),
                flags,
                data.as_ptr().cast(),
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn unmount(&self, target: &Path) -> io::Result<()> {
        umount(target, libc::UMOUNT_NOFOLLOW)
    }

    fn unmount_detach(&self, target: &Path) -> io::Result<()> {
        umount(target, libc::UMOUNT_NOFOLLOW | libc::MNT_DETACH)
    }
}

fn umount(target: &Path, flags: libc::c_int) -> io::Result<()> {
    let target = c_path(target)?;
    // SAFETY: a NUL-terminated string that outlives the call.
    let rc = unsafe { libc::umount2(target.as_ptr(), flags) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn error(message: impl Into<String>) -> AdminResponse {
    AdminResponse::Error {
        message: message.into(),
    }
}

fn read_mounts_text(env: &RemovableEnv) -> io::Result<String> {
    fs::read_to_string(&env.roots.mounts)
}

fn read_mounts(env: &RemovableEnv) -> io::Result<Vec<MountEntry>> {
    read_mounts_text(env).map(|text| parse_mountinfo(&text))
}

fn source_of(env: &RemovableEnv, name: &KernelName) -> PathBuf {
    env.dev_root.join(name.as_str())
}

/// Answer one removable-media request. Every other request is a programming error here.
pub fn handle(
    env: &RemovableEnv,
    mounter: &dyn Mounter,
    pins: &Pins,
    request: AdminRequest,
) -> AdminResponse {
    match request {
        AdminRequest::ListRemovable => list(env),
        AdminRequest::Mount { device, mode } => {
            let response = if mode != MountMode::ReadOnly {
                error("read-write mounts are not available")
            } else {
                mount(env, mounter, pins, &device, Purpose::Read)
            };
            logged_refusal(&device, response)
        }
        AdminRequest::MountForImport { device } => {
            logged_refusal(&device, mount(env, mounter, pins, &device, Purpose::Import))
        }
        AdminRequest::Unmount { device } => unmount(env, mounter, pins, &device),
        AdminRequest::PowerOff { disk, diskseq } => {
            logged_refusal(&disk, power_off(env, &disk, diskseq))
        }
        AdminRequest::WriteMarker {
            device,
            device_id,
            diskseq,
        } => logged_refusal(
            &device,
            write_marker(env, mounter, pins, &device, device_id, diskseq),
        ),
        other => error(format!("not a removable-media request: {other:?}")),
    }
}

/// Why `response` refuses a request, if it does.
fn refusal(response: &AdminResponse) -> Option<&str> {
    match response {
        AdminResponse::Error { message } => Some(message),
        _ => None,
    }
}

/// `response`, and a warning in the log if it refuses the request: the client gets the reason, and
/// so does whoever reads the log of what the service was asked to do.
fn logged_refusal(device: &KernelName, response: AdminResponse) -> AdminResponse {
    if let Some(reason) = refusal(&response) {
        tracing::warn!(%device, reason, "request refused");
    }
    response
}

/// The USB devices of a fresh scan, each with where it is mounted, by device number: whatever the
/// mounter wrote as the source. When the machine's own disks cannot be told apart, this is the
/// error, and so is every list, mount and power-off.
fn scan_with_mounts(env: &RemovableEnv) -> Result<Vec<RemovableDevice>, String> {
    scan_mounted(&env.roots, &env.mount_root).map_err(|e| format!("failed to scan USB media: {e}"))
}

fn list(env: &RemovableEnv) -> AdminResponse {
    match scan_with_mounts(env) {
        Ok(devices) => AdminResponse::Removable { devices },
        Err(message) => error(message),
    }
}

/// `path` must be a real directory (not a symlink to one), owned by `owner`, and, when
/// `closed`, writable by its owner alone.
fn check_owned_dir(path: &Path, owner: u32, closed: bool) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|e| format!("cannot inspect {}: {e}", path.display()))?;
    if !metadata.file_type().is_dir() {
        return Err(format!(
            "{} is not a real directory (a symlink or a file in its place)",
            path.display()
        ));
    }
    if metadata.uid() != owner {
        return Err(format!(
            "{} is owned by uid {}, not uid {owner}",
            path.display(),
            metadata.uid()
        ));
    }
    if closed && metadata.mode() & 0o022 != 0 {
        return Err(format!(
            "{} is writable by others (mode {:o})",
            path.display(),
            metadata.mode() & 0o7777
        ));
    }
    Ok(())
}

/// The mount root, checked on every mount, and made if it is missing. One directory, never
/// `create_dir_all`: nothing is created through a path that something else could have swapped.
fn prepare_root(env: &RemovableEnv) -> Result<(), String> {
    match fs::symlink_metadata(&env.mount_root) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(&env.mount_root)
                .and_then(|()| {
                    fs::set_permissions(&env.mount_root, fs::Permissions::from_mode(0o755))
                })
                .map_err(|e| format!("cannot create {}: {e}", env.mount_root.display()))?;
        }
        Err(e) => return Err(format!("cannot inspect {}: {e}", env.mount_root.display())),
    }
    check_owned_dir(&env.mount_root, env.owner_uid, true)
}

/// The device's own directory under the root: made with a plain mkdir and then looked at again,
/// because a leftover could be a symlink.
fn prepare_point(env: &RemovableEnv, point: &Path) -> Result<(), String> {
    match fs::create_dir(point) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("cannot create {}: {e}", point.display())),
    }
    check_owned_dir(point, env.owner_uid, false)
}

/// Why a medium is mounted. The only thing that decides the mount mode: read-write is not a
/// value a request can carry, it is what [`Purpose::WriteMarker`] means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Read,
    /// An explicit import of the medium's music: read-only, and the only purpose that widens the
    /// filesystems to NTFS and HFS+ (ADR-048).
    Import,
    WriteMarker,
}

impl Purpose {
    fn mode(self) -> MountMode {
        match self {
            Purpose::Read | Purpose::Import => MountMode::ReadOnly,
            Purpose::WriteMarker => MountMode::ReadWrite,
        }
    }

    fn intent(self) -> MountIntent {
        match self {
            Purpose::Import => MountIntent::Import,
            Purpose::Read | Purpose::WriteMarker => MountIntent::Standard,
        }
    }
}

/// The scan and the gate: the device `name` is, fresh from sysfs and the mount table, and the
/// filesystem to mount it as, or why it may not be mounted.
fn validate(
    env: &RemovableEnv,
    name: &KernelName,
    intent: MountIntent,
) -> Result<(RemovableDevice, MountType), AdminResponse> {
    let devices = scan_with_mounts(env).map_err(error)?;
    validate_mountable(&devices, name, &env.mount_root, intent)
        .map(|(device, fs_type)| (device.clone(), fs_type))
        .map_err(|refusal| error(refusal.to_string()))
}

fn mount(
    env: &RemovableEnv,
    mounter: &dyn Mounter,
    pins: &Pins,
    name: &KernelName,
    purpose: Purpose,
) -> AdminResponse {
    match validate(env, name, purpose.intent()) {
        Ok((device, fs_type)) => {
            mount_validated(env, mounter, pins, name, purpose, &device, fs_type)
        }
        Err(refusal) => refusal,
    }
}

/// Mount `device`, which [`validate`] passed: the mode follows from `purpose`, the medium is
/// pinned by its `diskseq` and read again after the mount.
fn mount_validated(
    env: &RemovableEnv,
    mounter: &dyn Mounter,
    pins: &Pins,
    name: &KernelName,
    purpose: Purpose,
    device: &RemovableDevice,
    fs_type: MountType,
) -> AdminResponse {
    let mode = purpose.mode();
    let point = mount_point(&env.mount_root, name);
    match &device.mounted {
        // Ours, in this mode, and made for the medium that is in the device now: the same mount.
        Some(state)
            if state.path == point
                && state.mode == mode
                && device.diskseq.is_some()
                && pins.get(name) == device.diskseq =>
        {
            return AdminResponse::Mounted { path: point };
        }
        // Ours and in this mode, but for another medium, or for one this service no longer
        // remembers (it restarted): never hand it out. Tear it down and mount afresh.
        Some(state) if state.path == point && state.mode == mode => {
            pins.forget(name);
            if let Err(e) = teardown(mounter, &point) {
                return error(format!(
                    "{name} is mounted for another medium and cannot be unmounted: {e}"
                ));
            }
            tracing::info!(device = %name, "unmounted a mount made for another medium");
        }
        Some(state) => {
            return error(format!(
                "{name} is already mounted at {} ({:?}); unmount it first",
                state.path.display(),
                state.mode
            ));
        }
        None => {}
    }
    let mounts = match read_mounts(env) {
        Ok(mounts) => mounts,
        Err(e) => return error(format!("failed to read the mount table: {e}")),
    };
    if mounts.iter().any(|entry| entry.target == point) {
        return error(format!("{} is in use by another mount", point.display()));
    }
    if let Err(message) = prepare_root(env).and_then(|()| prepare_point(env, &point)) {
        return error(message);
    }
    let pinned = device.diskseq;
    if let Err(e) = mounter.mount(
        &source_of(env, name),
        &point,
        fs_type,
        env.uid,
        env.gid,
        mode,
    ) {
        let _ = fs::remove_dir(&point);
        return error(mount_failure(name, fs_type, &e));
    }
    // The medium may have been swapped while the mount ran: the same name, another card.
    let same_medium = scan(&env.roots).is_ok_and(|now| {
        now.iter()
            .find(|d| &d.device == name)
            .is_some_and(|d| d.diskseq == pinned)
    });
    if !same_medium {
        if let Err(e) = teardown(mounter, &point) {
            tracing::error!(device = %name, error = %e, "could not unmount a swapped medium");
        }
        let _ = fs::remove_dir(&point);
        return error(format!("the medium in {name} changed during the mount"));
    }
    // An import walks a drive nobody trusts: without `nosymfollow` on the mount it is not made.
    if purpose == Purpose::Import {
        let followed = read_mounts_text(env)
            .map(|text| !mount_has_option(&text, &point, "nosymfollow"))
            .unwrap_or(true);
        if followed {
            if let Err(e) = teardown(mounter, &point) {
                tracing::error!(device = %name, error = %e, "could not unmount a mount without nosymfollow");
            }
            let _ = fs::remove_dir(&point);
            return error(format!(
                "{name} was not mounted for the import: this kernel does not keep symbolic \
                 links on the drive from being followed (nosymfollow needs Linux 5.10)"
            ));
        }
    }
    if let Some(diskseq) = pinned {
        pins.pin(name, diskseq);
    }
    tracing::info!(device = %name, path = %point.display(), %fs_type, ?mode, "mounted");
    AdminResponse::Mounted { path: point }
}

/// What a failed mount says. The two import drivers fail in ways a person can act on: no driver
/// in the kernel, and an NTFS volume Windows left dirty.
fn mount_failure(name: &KernelName, fs_type: MountType, error: &io::Error) -> String {
    match (fs_type, error.raw_os_error()) {
        (MountType::Ntfs3 | MountType::Hfsplus, Some(libc::ENODEV)) => {
            format!("the node's kernel has no {fs_type} driver")
        }
        (MountType::Ntfs3, Some(libc::EINVAL)) => format!(
            "failed to mount {name}: Windows may not have shut this drive down cleanly (Fast \
             Startup or hibernation): shut the PC down fully (Shift + Shut down) or use Safely \
             Remove, then try again"
        ),
        _ => format!("failed to mount {name}: {error}"),
    }
}

/// Write the registration marker to `name`, if the medium in it is the one the client listed
/// (`expected`): mounted read-write for the one file, and given back whatever happened. A medium
/// that is another one now is refused before anything is mounted. The mount is the same one
/// `Mount` makes, with the same checks and the same `diskseq` pin (so a card swapped mid-way is
/// refused too); a device already mounted is refused until it is unmounted, because the mode
/// never changes under a mount. The mount is given back with a detach if it is busy.
fn write_marker(
    env: &RemovableEnv,
    mounter: &dyn Mounter,
    pins: &Pins,
    name: &KernelName,
    id: DeviceId,
    expected: DiskSeq,
) -> AdminResponse {
    let (device, fs_type) = match validate(env, name, Purpose::WriteMarker.intent()) {
        Ok(found) => found,
        Err(refusal) => return refusal,
    };
    if device.diskseq != Some(expected) {
        return error(format!(
            "the medium in {name} is not the one that was listed; list again"
        ));
    }
    let point = match mount_validated(
        env,
        mounter,
        pins,
        name,
        Purpose::WriteMarker,
        &device,
        fs_type,
    ) {
        AdminResponse::Mounted { path } => path,
        refusal => return refusal,
    };
    let written = write_marker_file(&point, id)
        .map_err(|e| format!("failed to write the marker to {name}: {e}"));
    let given_back = teardown(mounter, &point);
    if given_back.is_ok() {
        pins.forget(name);
        let _ = fs::remove_dir(&point);
    }
    match (written, given_back) {
        (Ok(()), given_back) => {
            tracing::info!(device = %name, %id, "wrote the marker");
            AdminResponse::MarkerWritten {
                unmount_error: given_back
                    .err()
                    .map(|e| format!("failed to unmount {name}: {e}")),
            }
        }
        (Err(message), given_back) => {
            if let Err(e) = given_back {
                tracing::error!(device = %name, error = %e, "could not unmount after a failed write");
            }
            error(message)
        }
    }
}

fn unmount(
    env: &RemovableEnv,
    mounter: &dyn Mounter,
    pins: &Pins,
    name: &KernelName,
) -> AdminResponse {
    let mounts = match read_mounts(env) {
        Ok(mounts) => mounts,
        Err(e) => return error(format!("failed to read the mount table: {e}")),
    };
    let point = mount_point(&env.mount_root, name);
    let source = source_of(env, name);
    // Only what this service mounted: this device, at its own mount point.
    if !mounts
        .iter()
        .any(|entry| entry.source == source && entry.target == point)
    {
        return error(format!("{name} is not mounted by mdma"));
    }
    match mounter.unmount(&point) {
        Ok(()) => {
            pins.forget(name);
            let _ = fs::remove_dir(&point);
            tracing::info!(device = %name, "unmounted");
            AdminResponse::Ok
        }
        Err(e) => error(format!("failed to unmount {name}: {e}")),
    }
}

/// Whether the disk reports itself as spinning (`queue/rotational` is 1).
fn is_rotational(sys: &Path, name: &KernelName) -> bool {
    fs::read_to_string(
        sys.join("block")
            .join(name.as_str())
            .join("queue/rotational"),
    )
    .is_ok_and(|text| text.trim() == "1")
}

/// Power the disk `name` off, once nothing on it is mounted: have the drive stop, detach its SCSI
/// device and remove its USB device, so the drive's light goes dark and it can be pulled (what
/// udisks2's "power off" does). The disk must be in a fresh scan (behind a USB bus and not the
/// machine's own: never the boot SD card or the NVMe) and none of its partitions may be mounted,
/// wherever and under whatever source name, nor anything stacked on them: unmounting is `Unmount`'s, and
/// a disk is never pulled from under a mount. The kernel name can only be a disk, not a partition,
/// and the medium in it must be the one (`diskseq`) that was ejected: with nothing remembered of
/// what mdma mounted once it is unmounted, the person's eject of that medium is the authority.
/// A disk that is better left on the bus (a card reader, another slot in use) is answered
/// `PowerOffSkipped`, which is no fault.
fn power_off(env: &RemovableEnv, name: &KernelName, diskseq: DiskSeq) -> AdminResponse {
    let devices = match scan_with_mounts(env) {
        Ok(devices) => devices,
        Err(message) => return error(message),
    };
    let on_disk: Vec<&RemovableDevice> = devices.iter().filter(|d| &d.disk == name).collect();
    if on_disk.is_empty() {
        return error(format!("{name} is not a USB disk"));
    }
    if let Some(mounted) = on_disk.iter().find(|d| d.mounted.is_some()) {
        return error(format!("{} is still mounted", mounted.device));
    }
    if on_disk.iter().any(|d| d.diskseq != Some(diskseq)) {
        return error(format!("{name} does not hold the medium that was ejected"));
    }
    let paths = match power_off_paths(&env.roots, name) {
        Ok(paths) => paths,
        Err(refusal) if refusal.is_skip() => {
            return AdminResponse::PowerOffSkipped {
                reason: refusal.to_string(),
            }
        }
        Err(refusal) => return error(refusal.to_string()),
    };
    // A spinning drive that cannot be told to stop is detached with its platters turning.
    if paths.stop.is_none() && is_rotational(&env.roots.sys, name) {
        tracing::warn!(disk = %name, "the kernel has no switch to stop this spinning drive on detach");
    }
    match removable_media::power_off(&paths) {
        Ok(()) => {
            tracing::info!(disk = %name, "powered off");
            AdminResponse::Ok
        }
        Err(e) => error(format!("failed to power off {name}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use removable_media::fake_sysfs::FakeSysfs;
    use removable_media::MountState;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    fn name(text: &str) -> KernelName {
        KernelName::new(text).unwrap()
    }

    /// A fake machine and a mounter that records what it was asked and keeps the fake mount
    /// table in step, as the kernel would.
    struct Fixture {
        sys: Rc<FakeSysfs>,
        dir: tempfile::TempDir,
        mounter: FakeMounter,
        pins: Pins,
        env: RemovableEnv,
    }

    struct FakeMounter {
        sys: Rc<FakeSysfs>,
        calls: RefCell<Vec<String>>,
        fail_mount: bool,
        /// The mount fails with this errno.
        fail_errno: Cell<Option<i32>>,
        /// A plain unmount finds the mount busy (a detach still works).
        unmount_busy: Cell<bool>,
        /// Nothing unmounts it.
        unmount_fails: Cell<bool>,
        /// Run while a mount is in progress: what happens to the card meanwhile.
        during_mount: RefCell<Option<Box<dyn Fn()>>>,
        /// The kernel ignores `MS_NOSYMFOLLOW`: the mount table does not show it.
        old_kernel: Cell<bool>,
    }

    impl Mounter for FakeMounter {
        fn mount(
            &self,
            source: &Path,
            target: &Path,
            fs_type: MountType,
            uid: u32,
            gid: u32,
            mode: MountMode,
        ) -> io::Result<()> {
            let access = match mode {
                MountMode::ReadOnly => "ro",
                MountMode::ReadWrite => "rw",
            };
            self.calls.borrow_mut().push(format!(
                "mount {} {} {fs_type} uid={uid} gid={gid} {access}",
                source.display(),
                target.display()
            ));
            if let Some(errno) = self.fail_errno.get() {
                return Err(io::Error::from_raw_os_error(errno));
            }
            if self.fail_mount {
                return Err(io::Error::other("no such filesystem driver"));
            }
            if let Some(during) = self.during_mount.borrow().as_ref() {
                during();
            }
            let device = source.file_name().unwrap().to_str().unwrap();
            self.sys.mount_dev(
                &self.sys.dev_of(device),
                source.to_str().unwrap(),
                target.to_str().unwrap(),
                &format!(
                    "{access},nosuid,nodev,noexec{}",
                    // what a kernel before 5.10 does not show: it ignores the flag
                    if self.old_kernel.get() {
                        ""
                    } else {
                        ",nosymfollow"
                    }
                ),
            );
            Ok(())
        }

        fn unmount(&self, target: &Path) -> io::Result<()> {
            self.calls
                .borrow_mut()
                .push(format!("unmount {}", target.display()));
            if self.unmount_fails.get() {
                return Err(io::Error::other("cannot unmount"));
            }
            if self.unmount_busy.get() {
                return Err(io::Error::from_raw_os_error(libc::EBUSY));
            }
            self.drop_from_table(target);
            Ok(())
        }

        fn unmount_detach(&self, target: &Path) -> io::Result<()> {
            self.calls
                .borrow_mut()
                .push(format!("detach {}", target.display()));
            if self.unmount_fails.get() {
                return Err(io::Error::other("cannot detach"));
            }
            self.drop_from_table(target);
            Ok(())
        }
    }

    impl FakeMounter {
        fn drop_from_table(&self, target: &Path) {
            self.sys.unmount(target.to_str().unwrap());
        }
    }

    fn fixture(fail_mount: bool) -> Fixture {
        let sys = FakeSysfs::new();
        sys.usb_disk("sda", "058f:6335", Some("058F63356336"), true, 62_333_952);
        let part = sys.partition("sda", "sda1", 62_332_928);
        sys.filesystem(&part, "exfat", Some("DR-40X"), Some("0123-4567"));
        let dev = sys.usb_disk("sdb", "0781:5567", None, true, 100);
        sys.filesystem(&dev, "ext4", None, None);
        let dev = sys.usb_disk("sdc", "0781:5567", None, false, 100);
        sys.filesystem(&dev, "exfat", None, None);
        let dev = sys.non_usb_disk("sdd", true, 100);
        sys.filesystem(&dev, "exfat", None, None);
        let dev = sys.non_usb_disk("nvme0n1", false, 100);
        sys.filesystem(&dev, "vfat", None, None);
        sys.usb_disk("sde", "0781:5567", None, true, 0);

        let sys = Rc::new(sys);
        let dir = tempfile::tempdir().unwrap();
        let env = RemovableEnv {
            roots: sys.roots(),
            dev_root: PathBuf::from("/dev"),
            mount_root: dir.path().join("mdma-usb"),
            // The tests are not root: they say who they are.
            owner_uid: fs::metadata(dir.path()).unwrap().uid(),
            gid: 977,
            uid: 976,
        };
        let mounter = FakeMounter {
            sys: Rc::clone(&sys),
            calls: RefCell::new(Vec::new()),
            fail_mount,
            fail_errno: Cell::new(None),
            unmount_busy: Cell::new(false),
            unmount_fails: Cell::new(false),
            during_mount: RefCell::new(None),
            old_kernel: Cell::new(false),
        };
        Fixture {
            sys,
            dir,
            mounter,
            pins: Pins::default(),
            env,
        }
    }

    impl Fixture {
        fn ask(&self, request: AdminRequest) -> AdminResponse {
            handle(&self.env, &self.mounter, &self.pins, request)
        }

        fn mount(&self, device: &str) -> AdminResponse {
            self.ask(AdminRequest::Mount {
                device: name(device),
                mode: MountMode::ReadOnly,
            })
        }

        fn calls(&self) -> Vec<String> {
            self.mounter.calls.borrow().clone()
        }

        fn point(&self, device: &str) -> PathBuf {
            self.env.mount_root.join(device)
        }
    }

    fn refused(response: AdminResponse) -> String {
        refusal(&response)
            .unwrap_or_else(|| panic!("expected a refusal, got {response:?}"))
            .to_string()
    }

    #[test]
    fn the_usb_media_are_listed_with_their_filesystems_and_nothing_else() {
        let fx = fixture(false);
        let AdminResponse::Removable { devices } = fx.ask(AdminRequest::ListRemovable) else {
            panic!("expected Removable");
        };
        let names: Vec<_> = devices.iter().map(|d| d.device.as_str()).collect();
        // sdc is a USB SSD that says it is not removable: media all the same.
        assert_eq!(names, ["sda1", "sdb", "sdc", "sde"]);
        let card = &devices[0];
        assert_eq!(card.label.as_ref().unwrap().as_str(), "DR-40X");
        assert_eq!(card.disk.as_str(), "sda");
        assert!(card.medium_present && card.mounted.is_none());
        assert!(devices[2].medium_present);
        assert!(!devices[3].medium_present);
    }

    #[test]
    fn a_mounted_device_is_listed_with_where_and_how() {
        let fx = fixture(false);
        fx.mount("sda1");
        let AdminResponse::Removable { devices } = fx.ask(AdminRequest::ListRemovable) else {
            panic!("expected Removable");
        };
        assert_eq!(
            devices[0].mounted,
            Some(MountState {
                path: fx.point("sda1"),
                mode: MountMode::ReadOnly
            })
        );
    }

    #[test]
    fn an_exfat_card_is_mounted_read_only_at_its_own_mount_point() {
        let fx = fixture(false);
        assert_eq!(
            fx.mount("sda1"),
            AdminResponse::Mounted {
                path: fx.point("sda1")
            }
        );
        assert!(fx.point("sda1").is_dir());
        assert_eq!(
            fx.calls(),
            [format!(
                "mount /dev/sda1 {} exfat uid=976 gid=977 ro",
                fx.point("sda1").display()
            )]
        );
        // The root was made closed to everybody but its owner.
        let mode = fs::metadata(&fx.env.mount_root).unwrap().mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    #[test]
    fn mounting_twice_in_the_same_mode_mounts_once() {
        let fx = fixture(false);
        let first = fx.mount("sda1");
        let second = fx.mount("sda1");
        assert_eq!(first, second);
        assert_eq!(fx.calls().len(), 1);
    }

    #[test]
    fn a_refused_mount_or_marker_has_a_reason_to_log_and_a_success_has_none() {
        let fx = fixture(false);
        assert_eq!(
            refusal(&fx.mount("sdb")),
            Some("sdb has ext4; only vfat and exfat are mounted")
        );
        assert_eq!(
            refusal(&fx.ask(AdminRequest::Mount {
                device: name("sda1"),
                mode: MountMode::ReadWrite,
            })),
            Some("read-write mounts are not available")
        );
        assert_eq!(refusal(&fx.write_marker("sde")), Some("sde has no medium"));
        assert_eq!(refusal(&fx.mount("sda1")), None);
    }

    #[test]
    fn read_write_is_refused_and_nothing_is_mounted() {
        let fx = fixture(false);
        let message = refused(fx.ask(AdminRequest::Mount {
            device: name("sda1"),
            mode: MountMode::ReadWrite,
        }));
        assert_eq!(message, "read-write mounts are not available");
        assert_eq!(fx.calls(), Vec::<String>::new());
        assert!(!fx.point("sda1").exists());
    }

    #[test]
    fn only_usb_exfat_and_vfat_with_a_medium_is_ever_mounted() {
        let fx = fixture(false);
        // Not USB, the NVMe, not there, a whole disk that has partitions.
        for not_a_device in ["sdd", "nvme0n1", "sdz", "sda"] {
            assert_eq!(
                refused(fx.mount(not_a_device)),
                format!("{not_a_device} is not a USB media device")
            );
        }
        assert_eq!(refused(fx.mount("sde")), "sde has no medium");
        assert_eq!(
            refused(fx.mount("sdb")),
            "sdb has ext4; only vfat and exfat are mounted"
        );
        assert_eq!(fx.calls(), Vec::<String>::new());
        assert!(!fx.env.mount_root.join("sdd").exists());
    }

    #[test]
    fn a_device_with_something_stacked_on_it_is_not_mounted() {
        let fx = fixture(false);
        fx.sys.add_holder("sda1");
        assert_eq!(
            refused(fx.mount("sda1")),
            "sda1 has other block devices stacked on it"
        );
        assert_eq!(fx.calls(), Vec::<String>::new());
    }

    #[test]
    fn a_disk_with_a_part_mounted_elsewhere_is_not_mounted() {
        let fx = fixture(false);
        let part = fx.sys.partition("sda", "sda2", 100);
        fx.sys.filesystem(&part, "exfat", Some("OTHER"), None);
        fx.sys.system_mount("sda2", "/media/other");
        assert_eq!(
            refused(fx.mount("sda1")),
            "sda1 is on a disk whose sda2 is mounted at /media/other"
        );
    }

    #[test]
    fn a_card_swapped_while_the_mount_ran_is_unmounted_and_refused() {
        let fx = fixture(false);
        let sys = Rc::clone(&fx.sys);
        *fx.mounter.during_mount.borrow_mut() = Some(Box::new(move || {
            sys.set_diskseq("sda", 9_999);
        }));
        assert_eq!(
            refused(fx.mount("sda1")),
            "the medium in sda1 changed during the mount"
        );
        let calls = fx.calls();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(calls[1].starts_with("unmount "), "{calls:?}");
        assert!(!fx.point("sda1").exists());
    }

    #[test]
    fn a_mount_is_never_handed_out_again_for_another_medium() {
        let fx = fixture(false);
        let first = fx.mount("sda1");
        // Another card in the same reader: same name, same mount, new diskseq.
        fx.sys.set_diskseq("sda", 500);
        let second = fx.mount("sda1");
        assert_eq!(second, first, "mounted afresh at the same point");
        let calls = fx.calls();
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert!(calls[0].starts_with("mount "), "{calls:?}");
        assert!(calls[1].starts_with("unmount "), "{calls:?}");
        assert!(calls[2].starts_with("mount "), "{calls:?}");
        // The new mount is pinned to the new medium: asking again changes nothing.
        fx.mount("sda1");
        assert_eq!(fx.calls().len(), 3);
    }

    #[test]
    fn a_mount_a_restarted_service_does_not_remember_is_not_handed_out_either() {
        let fx = fixture(false);
        fx.mount("sda1");
        fx.pins.forget(&name("sda1"));
        assert!(matches!(fx.mount("sda1"), AdminResponse::Mounted { .. }));
        let calls = fx.calls();
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert!(calls[1].starts_with("unmount "), "{calls:?}");
    }

    #[test]
    fn a_busy_mount_for_another_medium_is_detached() {
        let fx = fixture(false);
        fx.mount("sda1");
        fx.sys.set_diskseq("sda", 500);
        fx.mounter.unmount_busy.set(true);
        assert!(matches!(fx.mount("sda1"), AdminResponse::Mounted { .. }));
        let calls = fx.calls();
        assert_eq!(calls.len(), 4, "{calls:?}");
        assert!(calls[1].starts_with("unmount "), "{calls:?}");
        assert!(calls[2].starts_with("detach "), "{calls:?}");
        assert!(calls[3].starts_with("mount "), "{calls:?}");
    }

    #[test]
    fn a_stale_mount_that_cannot_be_torn_down_is_refused_not_handed_out() {
        let fx = fixture(false);
        fx.mount("sda1");
        fx.sys.set_diskseq("sda", 500);
        fx.mounter.unmount_fails.set(true);
        let message = refused(fx.mount("sda1"));
        assert!(
            message.contains("is mounted for another medium and cannot be unmounted"),
            "{message}"
        );
        // Nothing was mounted over it, and it is not pinned to the new medium.
        let calls = fx.calls();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!(fx.pins.get(&name("sda1")), None);
    }

    #[test]
    fn a_swapped_medium_whose_teardown_fails_is_refused_and_dealt_with_on_the_next_mount() {
        let fx = fixture(false);
        let sys = Rc::clone(&fx.sys);
        *fx.mounter.during_mount.borrow_mut() = Some(Box::new(move || {
            sys.set_diskseq("sda", 9_999);
        }));
        fx.mounter.unmount_fails.set(true);
        assert_eq!(
            refused(fx.mount("sda1")),
            "the medium in sda1 changed during the mount"
        );
        assert_eq!(fx.pins.get(&name("sda1")), None, "nothing is pinned");

        // The stale mount is still there. Once it can be unmounted, the next Mount removes it
        // and mounts the medium that is in the device now.
        fx.mounter.unmount_fails.set(false);
        *fx.mounter.during_mount.borrow_mut() = None;
        assert!(matches!(fx.mount("sda1"), AdminResponse::Mounted { .. }));
        assert_eq!(fx.pins.get(&name("sda1")), Some(DiskSeq::new(9_999)));
    }

    #[test]
    fn a_device_the_kernel_gave_no_diskseq_is_not_mounted() {
        let fx = fixture(false);
        fx.sys.remove_diskseq("sda");
        assert_eq!(
            refused(fx.mount("sda1")),
            "sda1 reports no diskseq, so its medium cannot be pinned"
        );
        assert_eq!(fx.calls(), Vec::<String>::new());
        assert!(!fx.point("sda1").exists());
    }

    #[test]
    fn a_device_named_with_a_path_never_reaches_the_admin_service() {
        // The request type refuses the name before any handler runs, so a mount point outside
        // the root cannot be built.
        for tricky in [
            "../etc",
            "sda1/../../etc",
            "/dev/sda1",
            "sda1\0",
            ".",
            "..",
            "",
            "SDA1",
        ] {
            let json = format!(r#"{{"type":"Mount","device":{tricky:?},"mode":"read_only"}}"#);
            assert!(
                serde_json::from_str::<AdminRequest>(&json).is_err(),
                "{tricky:?}"
            );
        }
    }

    #[test]
    fn every_mount_point_is_a_direct_child_of_the_root() {
        let fx = fixture(false);
        for good in ["sda1", "sdb", "mmcblk0p1"] {
            let point = mount_point(&fx.env.mount_root, &name(good));
            assert_eq!(point.parent(), Some(fx.env.mount_root.as_path()));
        }
    }

    // The mount root is what keeps an unprivileged user from steering a root mount.

    #[test]
    fn a_mount_root_that_is_a_symlink_is_refused() {
        let fx = fixture(false);
        let elsewhere = fx.dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &fx.env.mount_root).unwrap();
        let message = refused(fx.mount("sda1"));
        assert!(message.contains("not a real directory"), "{message}");
        assert_eq!(fx.calls(), Vec::<String>::new());
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    #[test]
    fn a_mount_point_that_is_a_symlink_is_refused() {
        let fx = fixture(false);
        fs::create_dir(&fx.env.mount_root).unwrap();
        fs::set_permissions(&fx.env.mount_root, fs::Permissions::from_mode(0o755)).unwrap();
        let etc = fx.dir.path().join("etc");
        fs::create_dir(&etc).unwrap();
        std::os::unix::fs::symlink(&etc, fx.point("sda1")).unwrap();
        let message = refused(fx.mount("sda1"));
        assert!(message.contains("not a real directory"), "{message}");
        assert_eq!(fx.calls(), Vec::<String>::new());
    }

    #[test]
    fn a_mount_root_others_can_write_to_is_refused() {
        let fx = fixture(false);
        fs::create_dir(&fx.env.mount_root).unwrap();
        fs::set_permissions(&fx.env.mount_root, fs::Permissions::from_mode(0o775)).unwrap();
        let message = refused(fx.mount("sda1"));
        assert!(message.contains("writable by others"), "{message}");
        fs::set_permissions(&fx.env.mount_root, fs::Permissions::from_mode(0o757)).unwrap();
        assert!(refused(fx.mount("sda1")).contains("writable by others"));
        assert_eq!(fx.calls(), Vec::<String>::new());
    }

    #[test]
    fn a_mount_root_or_point_owned_by_somebody_else_is_refused() {
        let mut fx = fixture(false);
        let actual = fx.env.owner_uid;
        // The root, made by the test's user, is somebody else's as far as the service knows.
        fx.env.owner_uid = actual + 1;
        fs::create_dir(&fx.env.mount_root).unwrap();
        fs::set_permissions(&fx.env.mount_root, fs::Permissions::from_mode(0o755)).unwrap();
        let message = refused(fx.mount("sda1"));
        assert!(message.contains("is owned by uid"), "{message}");
        assert_eq!(fx.calls(), Vec::<String>::new());

        // The same check on a mount point alone.
        let point = fx.point("sda1");
        fs::create_dir(&point).unwrap();
        assert!(check_owned_dir(&point, actual, false).is_ok());
        let message = check_owned_dir(&point, actual + 1, false).unwrap_err();
        assert!(message.contains("is owned by uid"), "{message}");
    }

    #[test]
    fn the_mount_root_is_created_only_one_level_deep() {
        let mut fx = fixture(false);
        fx.env.mount_root = fx.dir.path().join("missing/parent/mdma-usb");
        let message = refused(fx.mount("sda1"));
        assert!(message.contains("cannot create"), "{message}");
        assert!(!fx.dir.path().join("missing").exists());
    }

    #[test]
    fn mount_data_is_per_filesystem_read_only_for_the_group_and_wall_clock() {
        let ro = MountMode::ReadOnly;
        assert_eq!(
            mount_data(MountType::Exfat, 976, 977, ro).unwrap(),
            "uid=0,gid=977,fmask=0337,dmask=0227,iocharset=utf8,time_offset=0"
        );
        assert_eq!(
            mount_data(MountType::Vfat, 976, 977, ro).unwrap(),
            "uid=0,gid=977,fmask=0337,dmask=0227,utf8,time_offset=0"
        );
    }

    #[test]
    fn every_mount_follows_no_symlink_and_is_never_exec_suid_or_a_device() {
        for mode in [MountMode::ReadOnly, MountMode::ReadWrite] {
            let flags = mount_flags(mode);
            for flag in [
                libc::MS_NOSYMFOLLOW,
                libc::MS_NOSUID,
                libc::MS_NODEV,
                libc::MS_NOEXEC,
            ] {
                assert_eq!(flags & flag, flag, "{mode:?}");
            }
        }
        assert_ne!(mount_flags(MountMode::ReadOnly) & libc::MS_RDONLY, 0);
        assert_eq!(mount_flags(MountMode::ReadWrite) & libc::MS_RDONLY, 0);
    }

    #[test]
    fn nosymfollow_is_found_in_the_mount_table_for_that_mount_only() {
        let table = "41 29 8:1 / /run/mdma/usb/sda1 ro,nosuid,nodev,noexec,nosymfollow - ntfs3 /dev/sda1 ro\n\
                     42 29 8:17 / /run/mdma/usb/sdb1 ro,nosuid,nodev,noexec - exfat /dev/sdb1 ro\n";
        let at = |p: &str| mount_has_option(table, Path::new(p), "nosymfollow");
        assert!(at("/run/mdma/usb/sda1"));
        assert!(!at("/run/mdma/usb/sdb1"));
        assert!(!at("/run/mdma/usb/sdc1"), "no such mount");
        assert!(!mount_has_option("", Path::new("/x"), "nosymfollow"));
    }

    #[test]
    fn an_import_mount_the_kernel_does_not_keep_from_following_links_is_refused_and_given_back() {
        let fx = fixture(false);
        drive_with(&fx, "ntfs");
        fx.mounter.old_kernel.set(true);
        let message = refused(import(&fx, "sdg"));
        assert!(message.contains("nosymfollow"), "{message}");
        assert!(
            fx.calls().last().unwrap().starts_with("unmount"),
            "{:?}",
            fx.calls()
        );
        assert!(!fx.point("sdg").exists());
        // Another mount is not asked for it.
        assert!(matches!(fx.mount("sda1"), AdminResponse::Mounted { .. }));
    }

    #[test]
    fn ntfs3_and_hfsplus_get_only_the_options_their_drivers_know() {
        let ro = MountMode::ReadOnly;
        // ntfs3 has fmask and dmask but no time_offset; hfsplus has one umask and `nls`.
        assert_eq!(
            mount_data(MountType::Ntfs3, 976, 977, ro).unwrap(),
            "uid=0,gid=977,fmask=0337,dmask=0227,iocharset=utf8"
        );
        // HFS+ alone is owned by the mdma user, so a Mac's 0600 files are readable by it.
        assert_eq!(
            mount_data(MountType::Hfsplus, 976, 977, ro).unwrap(),
            "uid=976,gid=977,umask=0227,nls=utf8"
        );
    }

    /// An attached drive with filesystem `id` at `sdg`.
    fn drive_with(fx: &Fixture, id: &str) {
        let dev = fx.sys.usb_disk("sdg", "0781:5567", None, true, 1000);
        fx.sys.filesystem(&dev, id, None, None);
    }

    fn import(fx: &Fixture, device: &str) -> AdminResponse {
        fx.ask(AdminRequest::MountForImport {
            device: name(device),
        })
    }

    #[test]
    fn an_import_mounts_ntfs_and_hfs_plus_read_only_with_the_nodes_ids() {
        for (id, fs_type) in [("ntfs", "ntfs3"), ("hfsplus", "hfsplus")] {
            let fx = fixture(false);
            drive_with(&fx, id);
            assert_eq!(
                import(&fx, "sdg"),
                AdminResponse::Mounted {
                    path: fx.point("sdg")
                }
            );
            assert_eq!(
                fx.calls(),
                [format!(
                    "mount /dev/sdg {} {fs_type} uid=976 gid=977 ro",
                    fx.point("sdg").display()
                )]
            );
        }
    }

    #[test]
    fn an_import_refuses_apfs_without_mounting() {
        let fx = fixture(false);
        drive_with(&fx, "apfs");
        let message = refused(import(&fx, "sdg"));
        assert!(message.starts_with("sdg: APFS drives can't be read on the node"));
        assert!(fx.calls().is_empty());
    }

    #[test]
    fn a_plain_mount_and_the_marker_write_refuse_ntfs_and_hfs_plus_and_mount_nothing() {
        for id in ["ntfs", "hfsplus"] {
            let fx = fixture(false);
            drive_with(&fx, id);
            assert_eq!(
                refused(fx.mount("sdg")),
                format!("sdg has {id}; only vfat and exfat are mounted")
            );
            let marker = fx.ask(AdminRequest::WriteMarker {
                device: name("sdg"),
                device_id: "67e55044-10b1-426f-9247-bb680e5fe0c8".parse().unwrap(),
                diskseq: DiskSeq::new(1),
            });
            assert_eq!(
                refused(marker),
                format!("sdg has {id}; only vfat and exfat are mounted")
            );
            assert!(fx.calls().is_empty());
        }
    }

    #[test]
    fn a_plain_mount_of_an_imported_drive_is_refused_and_unmounts_nothing() {
        let fx = fixture(false);
        drive_with(&fx, "ntfs");
        import(&fx, "sdg");
        let message = refused(fx.mount("sdg"));
        assert_eq!(message, "sdg has ntfs; only vfat and exfat are mounted");
        assert_eq!(fx.calls().len(), 1, "{:?}", fx.calls());
    }

    #[test]
    fn importing_twice_mounts_once() {
        let fx = fixture(false);
        drive_with(&fx, "ntfs");
        let first = import(&fx, "sdg");
        assert_eq!(import(&fx, "sdg"), first);
        assert_eq!(fx.calls().len(), 1, "{:?}", fx.calls());
    }

    #[test]
    fn import_mount_failures_the_person_can_act_on_are_explained() {
        let cases = [
            (
                "ntfs",
                libc::ENODEV,
                "the node's kernel has no ntfs3 driver",
            ),
            (
                "hfsplus",
                libc::ENODEV,
                "the node's kernel has no hfsplus driver",
            ),
            (
                "ntfs",
                libc::EINVAL,
                "failed to mount sdg: Windows may not have shut this drive down cleanly (Fast \
                 Startup or hibernation): shut the PC down fully (Shift + Shut down) or use \
                 Safely Remove, then try again",
            ),
        ];
        for (id, errno, expected) in cases {
            let fx = fixture(false);
            drive_with(&fx, id);
            fx.mounter.fail_errno.set(Some(errno));
            assert_eq!(refused(import(&fx, "sdg")), expected);
        }
        // EINVAL on HFS+ says nothing about Windows.
        let fx = fixture(false);
        drive_with(&fx, "hfsplus");
        fx.mounter.fail_errno.set(Some(libc::EINVAL));
        assert!(refused(import(&fx, "sdg")).starts_with("failed to mount sdg: "));
        assert!(!refused(import(&fx, "sdg")).contains("Windows"));
    }

    #[test]
    fn a_writable_mount_is_root_only_whatever_group_was_asked_for() {
        let rw = MountMode::ReadWrite;
        assert_eq!(
            mount_data(MountType::Exfat, 976, 977, rw).unwrap(),
            "uid=0,gid=0,fmask=0177,dmask=0077,iocharset=utf8,time_offset=0"
        );
        assert_eq!(
            mount_data(MountType::Vfat, 976, 977, rw).unwrap(),
            "uid=0,gid=0,fmask=0177,dmask=0077,utf8,time_offset=0"
        );
    }

    #[test]
    fn a_writable_ntfs_or_hfs_plus_mount_is_refused() {
        for import_only in [MountType::Ntfs3, MountType::Hfsplus] {
            assert_eq!(
                mount_data(import_only, 976, 977, MountMode::ReadWrite),
                None
            );
        }
    }

    #[test]
    fn a_mount_point_swapped_for_a_symlink_is_not_followed_when_unmounting() {
        // Unmounting goes through umount2 with UMOUNT_NOFOLLOW; here the guard is that only
        // the device's own point in the mount table is ever unmounted.
        assert_eq!(libc::UMOUNT_NOFOLLOW, 8);
        let fx = fixture(false);
        fx.sys
            .system_mount("sda1", fx.dir.path().join("link").to_str().unwrap());
        let message = refused(fx.ask(AdminRequest::Unmount {
            device: name("sda1"),
        }));
        assert_eq!(message, "sda1 is not mounted by mdma");
    }

    #[test]
    fn a_failed_mount_says_why_and_leaves_no_directory_behind() {
        let fx = fixture(true);
        let message = refused(fx.mount("sda1"));
        assert_eq!(message, "failed to mount sda1: no such filesystem driver");
        assert!(!fx.point("sda1").exists());
    }

    #[test]
    fn a_device_mounted_elsewhere_is_not_mounted_again() {
        let fx = fixture(false);
        fx.sys.system_mount("sda1", "/mnt/elsewhere");
        let message = refused(fx.mount("sda1"));
        assert!(
            message.contains("already mounted at /mnt/elsewhere"),
            "{message}"
        );
        assert_eq!(fx.calls(), Vec::<String>::new());
    }

    #[test]
    fn a_mount_point_in_use_by_another_device_is_not_taken() {
        let fx = fixture(false);
        fx.sys.mount_dev(
            "8:250",
            "/dev/sdb9",
            fx.point("sda1").to_str().unwrap(),
            "ro",
        );
        let message = refused(fx.mount("sda1"));
        assert!(message.contains("in use by another mount"), "{message}");
    }

    #[test]
    fn unmount_unmounts_what_was_mounted_and_removes_its_directory() {
        let fx = fixture(false);
        fx.mount("sda1");
        assert_eq!(
            fx.ask(AdminRequest::Unmount {
                device: name("sda1")
            }),
            AdminResponse::Ok
        );
        assert_eq!(
            fx.calls()[1],
            format!("unmount {}", fx.point("sda1").display())
        );
        assert!(!fx.point("sda1").exists());
        // And it can be mounted again.
        assert!(matches!(fx.mount("sda1"), AdminResponse::Mounted { .. }));
    }

    #[test]
    fn unmount_refuses_what_it_did_not_mount() {
        let fx = fixture(false);
        fx.sys.system_mount("sda1", "/mnt/elsewhere");
        fx.sys.mount_dev("8:251", "/dev/sdz9", "/home", "rw");
        for device in ["sda1", "sdz9", "sdb"] {
            let message = refused(fx.ask(AdminRequest::Unmount {
                device: name(device),
            }));
            assert_eq!(message, format!("{device} is not mounted by mdma"));
        }
        assert_eq!(fx.calls(), Vec::<String>::new());
    }

    #[test]
    fn a_card_that_was_pulled_can_still_be_unmounted() {
        let fx = fixture(false);
        fx.mount("sda1");
        fx.sys.unplug("sda");
        assert_eq!(
            fx.ask(AdminRequest::Unmount {
                device: name("sda1")
            }),
            AdminResponse::Ok
        );
    }

    // The registration marker: the one write to a medium.

    const ID: &str = "67e55044-10b1-426f-9247-bb680e5fe0c8";

    /// The answer to a marker that was written and whose mount was given back.
    fn written() -> AdminResponse {
        AdminResponse::MarkerWritten {
            unmount_error: None,
        }
    }

    impl Fixture {
        /// The medium in `device` as a client that has just listed it knows it (a made-up one
        /// for a device that is not listed).
        fn listed_seq(&self, device: &str) -> DiskSeq {
            scan(&self.env.roots)
                .unwrap()
                .iter()
                .find(|d| d.device == name(device))
                .and_then(|d| d.diskseq)
                .unwrap_or(DiskSeq::new(1))
        }

        fn write_marker_of(&self, device: &str, diskseq: DiskSeq) -> AdminResponse {
            self.ask(AdminRequest::WriteMarker {
                device: name(device),
                device_id: ID.parse().unwrap(),
                diskseq,
            })
        }

        fn write_marker(&self, device: &str) -> AdminResponse {
            self.write_marker_of(device, self.listed_seq(device))
        }

        /// The root and the device's mount point, made as the service makes them, so that a
        /// test can put things in the "medium" (the fake mounter mounts nothing: the point is
        /// the medium).
        fn prepared_point(&self, device: &str) -> PathBuf {
            fs::create_dir(&self.env.mount_root).unwrap();
            fs::set_permissions(&self.env.mount_root, fs::Permissions::from_mode(0o755)).unwrap();
            let point = self.point(device);
            fs::create_dir(&point).unwrap();
            point
        }
    }

    #[test]
    fn the_marker_is_written_to_a_read_write_mount_that_is_given_back() {
        let fx = fixture(false);
        assert_eq!(fx.write_marker("sda1"), written());
        let point = fx.point("sda1");
        assert_eq!(
            fx.calls(),
            [
                format!(
                    "mount /dev/sda1 {} exfat uid=976 gid=977 rw",
                    point.display()
                ),
                format!("unmount {}", point.display()),
            ]
        );
        assert_eq!(
            fs::read_to_string(point.join(".mdma/device.json")).unwrap(),
            format!(r#"{{"version":1,"device_id":"{ID}"}}"#)
        );
        // Given back: nothing is pinned, and the device can be mounted again.
        assert_eq!(fx.pins.get(&name("sda1")), None);
        assert!(matches!(fx.mount("sda1"), AdminResponse::Mounted { .. }));
    }

    #[test]
    fn a_read_write_mount_is_still_refused_whatever_write_marker_can_do() {
        let fx = fixture(false);
        assert_eq!(fx.write_marker("sda1"), written());
        let before = fx.calls().len();
        let message = refused(fx.ask(AdminRequest::Mount {
            device: name("sda1"),
            mode: MountMode::ReadWrite,
        }));
        assert_eq!(message, "read-write mounts are not available");
        assert_eq!(fx.calls().len(), before);
    }

    #[test]
    fn the_marker_is_refused_for_what_mount_refuses_and_nothing_is_mounted() {
        let fx = fixture(false);
        for not_a_device in ["sdd", "nvme0n1", "sdz", "sda"] {
            assert_eq!(
                refused(fx.write_marker(not_a_device)),
                format!("{not_a_device} is not a USB media device")
            );
        }
        assert_eq!(refused(fx.write_marker("sde")), "sde has no medium");
        assert_eq!(
            refused(fx.write_marker("sdb")),
            "sdb has ext4; only vfat and exfat are mounted"
        );
        fx.sys.add_holder("sda1");
        assert_eq!(
            refused(fx.write_marker("sda1")),
            "sda1 has other block devices stacked on it"
        );
        assert_eq!(fx.calls(), Vec::<String>::new());
    }

    #[test]
    fn the_marker_is_refused_for_a_device_without_a_diskseq() {
        let fx = fixture(false);
        fx.sys.remove_diskseq("sda");
        assert_eq!(
            refused(fx.write_marker("sda1")),
            "sda1 reports no diskseq, so its medium cannot be pinned"
        );
        assert_eq!(fx.calls(), Vec::<String>::new());
        assert!(!fx.point("sda1").exists());
    }

    #[test]
    fn the_marker_is_not_written_to_a_card_swapped_while_the_mount_ran() {
        let fx = fixture(false);
        let sys = Rc::clone(&fx.sys);
        *fx.mounter.during_mount.borrow_mut() = Some(Box::new(move || {
            sys.set_diskseq("sda", 9_999);
        }));
        assert_eq!(
            refused(fx.write_marker("sda1")),
            "the medium in sda1 changed during the mount"
        );
        assert!(!fx.point("sda1").join(".mdma").exists());
    }

    #[test]
    fn the_marker_waits_for_a_read_only_mount_to_be_given_back() {
        let fx = fixture(false);
        fx.mount("sda1");
        let message = refused(fx.write_marker("sda1"));
        assert!(message.contains("already mounted at"), "{message}");
        assert!(message.contains("unmount it first"), "{message}");
        assert_eq!(fx.calls().len(), 1, "only the read-only mount was made");
    }

    #[test]
    fn a_symlinked_mdma_directory_on_the_medium_is_refused_and_the_mount_given_back() {
        let fx = fixture(false);
        let point = fx.prepared_point("sda1");
        let elsewhere = fx.dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, point.join(".mdma")).unwrap();
        let message = refused(fx.write_marker("sda1"));
        assert!(
            message.contains("failed to write the marker to sda1"),
            "{message}"
        );
        assert!(message.contains("a real directory"), "{message}");
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
        let calls = fx.calls();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(calls[1].starts_with("unmount "), "{calls:?}");
    }

    #[test]
    fn a_marker_that_is_written_but_whose_unmount_fails_is_reported_as_written() {
        let fx = fixture(false);
        fx.mounter.unmount_fails.set(true);
        let AdminResponse::MarkerWritten { unmount_error } = fx.write_marker("sda1") else {
            panic!("the marker was written");
        };
        let cause = unmount_error.expect("the unmount failed");
        assert!(cause.contains("failed to unmount sda1"), "{cause}");
        assert!(cause.contains("cannot unmount"), "{cause}");
        assert!(fx.point("sda1").join(".mdma/device.json").is_file());
    }

    #[test]
    fn a_busy_mount_is_detached_after_the_marker_is_written() {
        let fx = fixture(false);
        fx.mounter.unmount_busy.set(true);
        assert_eq!(fx.write_marker("sda1"), written());
        let calls = fx.calls();
        assert_eq!(calls.len(), 3, "{calls:?}");
        assert!(calls[1].starts_with("unmount "), "{calls:?}");
        assert!(calls[2].starts_with("detach "), "{calls:?}");
        assert_eq!(fx.pins.get(&name("sda1")), None);
    }

    #[test]
    fn a_failed_write_whose_unmount_fails_too_is_the_write_failure() {
        let fx = fixture(false);
        let point = fx.prepared_point("sda1");
        fs::write(point.join(".mdma"), "in the way").unwrap();
        fx.mounter.unmount_fails.set(true);
        let message = refused(fx.write_marker("sda1"));
        assert!(message.contains("failed to write the marker"), "{message}");
    }

    #[test]
    fn a_medium_that_is_not_the_one_listed_is_refused_before_anything_is_mounted() {
        let fx = fixture(false);
        let listed = fx.listed_seq("sda1");
        // Another card went into the reader after the client listed it.
        fx.sys.set_diskseq("sda", 500);
        let message = refused(fx.write_marker_of("sda1", listed));
        assert_eq!(
            message,
            "the medium in sda1 is not the one that was listed; list again"
        );
        assert_eq!(fx.calls(), Vec::<String>::new());
        assert!(!fx.point("sda1").exists());
        // The medium that is there now can be written once it has been listed.
        assert_eq!(fx.write_marker("sda1"), written());
    }

    #[test]
    fn only_a_write_marker_purpose_means_read_write() {
        assert_eq!(Purpose::Read.mode(), MountMode::ReadOnly);
        assert_eq!(Purpose::WriteMarker.mode(), MountMode::ReadWrite);
        assert_eq!(Purpose::Import.mode(), MountMode::ReadOnly);
        // Only an import widens the filesystems.
        assert_eq!(Purpose::Import.intent(), MountIntent::Import);
        assert_eq!(Purpose::Read.intent(), MountIntent::Standard);
        assert_eq!(Purpose::WriteMarker.intent(), MountIntent::Standard);
    }

    #[test]
    fn mounts_are_read_only_unless_read_write_was_asked_for() {
        let base = libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC | libc::MS_NOSYMFOLLOW;
        assert_eq!(mount_flags(MountMode::ReadOnly), base | libc::MS_RDONLY);
        assert_eq!(mount_flags(MountMode::ReadWrite), base);
        // Whatever the mode, nothing executes and no device or setuid file is honoured.
        for mode in [MountMode::ReadOnly, MountMode::ReadWrite] {
            let flags = mount_flags(mode);
            assert_ne!(flags & libc::MS_NOEXEC, 0);
            assert_ne!(flags & libc::MS_NODEV, 0);
            assert_ne!(flags & libc::MS_NOSUID, 0);
        }
    }

    // Power off, after an eject (ADR-048).

    impl Fixture {
        /// The disk's medium as it is now: what an eject of it just saw.
        fn disk_seq(&self, disk: &str) -> DiskSeq {
            // A machine that cannot be scanned has no medium to name: the request refuses it.
            scan(&self.env.roots)
                .ok()
                .and_then(|devices| {
                    devices
                        .iter()
                        .find(|d| d.disk == name(disk))
                        .and_then(|d| d.diskseq)
                })
                .unwrap_or(DiskSeq::new(1))
        }

        fn power_off(&self, disk: &str) -> AdminResponse {
            self.power_off_of(disk, self.disk_seq(disk))
        }

        fn power_off_of(&self, disk: &str, diskseq: DiskSeq) -> AdminResponse {
            self.ask(AdminRequest::PowerOff {
                disk: name(disk),
                diskseq,
            })
        }

        fn unmount(&self, device: &str) -> AdminResponse {
            self.ask(AdminRequest::Unmount {
                device: name(device),
            })
        }

        fn written(&self, file: PathBuf) -> String {
            fs::read_to_string(file).unwrap()
        }
    }

    #[test]
    fn an_unmounted_stick_is_detached_and_its_usb_device_removed() {
        let fx = fixture(false);
        fx.mount("sda1");
        assert_eq!(fx.unmount("sda1"), AdminResponse::Ok);
        assert_eq!(fx.power_off("sda"), AdminResponse::Ok);
        assert_eq!(fx.written(fx.sys.delete_file("sda")), "1");
        assert_eq!(fx.written(fx.sys.remove_file("sda")), "1");
        // Nothing else was touched.
        assert_eq!(fx.written(fx.sys.delete_file("sdb")), "");
        assert_eq!(fx.written(fx.sys.remove_file("sdb")), "");
    }

    #[test]
    fn a_disk_that_was_never_mounted_may_be_powered_off_too() {
        // An eject of a medium nothing mounted still ends in a dark light.
        let fx = fixture(false);
        assert_eq!(fx.power_off("sdb"), AdminResponse::Ok);
        assert_eq!(fx.written(fx.sys.remove_file("sdb")), "1");
    }

    #[test]
    fn a_disk_with_a_partition_still_mounted_is_not_powered_off() {
        let fx = fixture(false);
        fx.mount("sda1");
        let message = refused(fx.power_off("sda"));
        assert_eq!(message, "sda1 is still mounted");
        assert_eq!(fx.written(fx.sys.delete_file("sda")), "");
        assert_eq!(fx.written(fx.sys.remove_file("sda")), "");
    }

    #[test]
    fn a_disk_with_several_partitions_is_powered_off_only_after_all_are_unmounted() {
        let fx = fixture(false);
        let part = fx.sys.partition("sda", "sda2", 100);
        fx.sys.filesystem(&part, "exfat", Some("OTHER"), None);
        fx.sys
            .system_mount("sda1", fx.point("sda1").to_str().unwrap());
        fx.sys
            .system_mount("sda2", fx.point("sda2").to_str().unwrap());
        assert_eq!(refused(fx.power_off("sda")), "sda1 is still mounted");
        fx.mounter.drop_from_table(&fx.point("sda1"));
        assert_eq!(refused(fx.power_off("sda")), "sda2 is still mounted");
        assert_eq!(fx.written(fx.sys.remove_file("sda")), "");
        fx.mounter.drop_from_table(&fx.point("sda2"));
        assert_eq!(fx.power_off("sda"), AdminResponse::Ok);
        assert_eq!(fx.written(fx.sys.delete_file("sda")), "1");
        assert_eq!(fx.written(fx.sys.remove_file("sda")), "1");
    }

    #[test]
    fn the_nvme_the_sd_card_fixed_and_non_usb_disks_and_partitions_are_never_powered_off() {
        let fx = fixture(false);
        fx.sys.non_usb_disk("mmcblk0", true, 100);
        for not_usb_disk in ["nvme0n1", "mmcblk0", "sdd", "sdz", "sda1"] {
            assert_eq!(
                refused(fx.power_off(not_usb_disk)),
                format!("{not_usb_disk} is not a USB disk"),
                "{not_usb_disk}"
            );
        }
        for disk in ["nvme0n1", "mmcblk0", "sdd"] {
            assert_eq!(fx.written(fx.sys.delete_file(disk)), "", "{disk}");
        }
        assert_eq!(fx.written(fx.sys.remove_file("sda")), "");
    }

    #[test]
    fn a_reader_whose_other_slot_holds_a_card_is_not_powered_off() {
        let fx = fixture(false);
        fx.sys.reader_slot("sdf", "sda", 5000);
        let AdminResponse::PowerOffSkipped { reason } = fx.power_off("sda") else {
            panic!("expected a skip");
        };
        assert!(
            reason.contains("shares its USB device with sdf"),
            "{reason}"
        );
        assert_eq!(fx.written(fx.sys.remove_file("sda")), "");
    }

    #[test]
    fn a_card_reader_is_skipped_without_a_fault_and_stays_on_the_bus() {
        let fx = fixture(false);
        fx.sys.set_events("sda", "media_change eject_request");
        let AdminResponse::PowerOffSkipped { reason } = fx.power_off("sda") else {
            panic!("expected a skip");
        };
        assert!(reason.contains("card reader"), "{reason}");
        assert_eq!(fx.written(fx.sys.delete_file("sda")), "");
        assert_eq!(fx.written(fx.sys.remove_file("sda")), "");
    }

    #[test]
    fn another_medium_in_the_disk_than_the_one_that_was_ejected_is_refused() {
        let fx = fixture(false);
        let ejected = fx.disk_seq("sda");
        // Another stick took the name `sda` meanwhile.
        fx.sys.set_diskseq("sda", 900);
        assert_eq!(
            refused(fx.power_off_of("sda", ejected)),
            "sda does not hold the medium that was ejected"
        );
        assert_eq!(fx.written(fx.sys.remove_file("sda")), "");
        assert_eq!(fx.power_off("sda"), AdminResponse::Ok);
    }

    #[test]
    fn a_usb_device_that_is_more_than_storage_or_in_use_is_refused_not_skipped() {
        let fx = fixture(false);
        fx.sys.extra_interface("sda", "01");
        assert!(refused(fx.power_off("sda")).contains("not only a storage drive"));
        fx.sys.add_holder("sdb");
        assert_eq!(
            refused(fx.power_off("sdb")),
            "sdb is in use by another block device"
        );
        assert_eq!(fx.written(fx.sys.remove_file("sda")), "");
        assert_eq!(fx.written(fx.sys.remove_file("sdb")), "");
    }

    #[test]
    fn a_disk_without_the_kernels_switch_is_a_refusal_with_the_reason() {
        let fx = fixture(false);
        fs::remove_file(fx.sys.delete_file("sda")).unwrap();
        let message = refused(fx.power_off("sda"));
        assert!(message.contains("sda has no"), "{message}");
        assert_eq!(fx.written(fx.sys.remove_file("sda")), "");
    }

    fn listed(fx: &Fixture) -> Vec<RemovableDevice> {
        let AdminResponse::Removable { devices } = fx.ask(AdminRequest::ListRemovable) else {
            panic!("expected Removable");
        };
        devices
    }

    #[test]
    fn a_device_mounted_under_another_source_name_is_mounted_all_the_same() {
        let fx = fixture(false);
        // A desktop mounted the stick by its UUID alias: the source says nothing of sda1.
        fx.sys
            .mount_at("sda1", "/dev/disk/by-uuid/0123-4567", "/media/stick");
        let devices = listed(&fx);
        let card = devices.iter().find(|d| d.device == name("sda1")).unwrap();
        assert_eq!(
            card.mounted.as_ref().map(|m| m.path.clone()),
            Some(PathBuf::from("/media/stick"))
        );
        assert_eq!(refused(fx.power_off("sda")), "sda1 is still mounted");
        assert!(refused(fx.mount("sda1")).contains("already mounted at /media/stick"));
        assert_eq!(fx.written(fx.sys.delete_file("sda")), "");
        assert_eq!(fx.written(fx.sys.stop_file("sda")), "");
        assert_eq!(fx.calls(), Vec::<String>::new());
    }

    #[test]
    fn a_device_mounted_through_one_stacked_on_it_is_mounted_and_not_powered_off() {
        let fx = fixture(false);
        fx.sys.stack_on("dm0", "253:0", "sda1");
        fx.sys.mount_dev("253:0", "/dev/mapper/data", "/data", "rw");
        let devices = listed(&fx);
        let card = devices.iter().find(|d| d.device == name("sda1")).unwrap();
        assert_eq!(
            card.mounted.as_ref().map(|m| m.path.clone()),
            Some(PathBuf::from("/data"))
        );
        assert_eq!(refused(fx.power_off("sda")), "sda1 is still mounted");
        assert_eq!(fx.written(fx.sys.delete_file("sda")), "");
    }

    #[test]
    fn a_usb_ssd_the_system_runs_on_is_not_listed_mounted_or_powered_off() {
        let fx = fixture(false);
        // sdc is a USB SSD (it says it is not removable) holding /music, mounted by its UUID.
        fx.sys
            .mount_at("sdc", "/dev/disk/by-uuid/9999-0000", "/music");
        let names: Vec<_> = listed(&fx).iter().map(|d| d.device.to_string()).collect();
        assert_eq!(names, ["sda1", "sdb", "sde"]);
        assert_eq!(refused(fx.mount("sdc")), "sdc is not a USB media device");
        assert_eq!(
            refused(fx.write_marker("sdc")),
            "sdc is not a USB media device"
        );
        assert_eq!(refused(fx.power_off("sdc")), "sdc is not a USB disk");
        assert_eq!(fx.written(fx.sys.delete_file("sdc")), "");
        assert_eq!(fx.written(fx.sys.stop_file("sdc")), "");
        assert_eq!(fx.calls(), Vec::<String>::new());
    }

    #[test]
    fn when_the_mount_table_cannot_be_read_nothing_is_listed_mounted_or_powered_off() {
        let mut fx = fixture(false);
        fx.env.roots.mounts = fx.dir.path().to_path_buf();
        assert!(
            refused(fx.ask(AdminRequest::ListRemovable)).starts_with("failed to scan USB media")
        );
        assert!(refused(fx.mount("sda1")).starts_with("failed to scan USB media"));
        assert!(refused(fx.power_off("sda")).starts_with("failed to scan USB media"));
        assert_eq!(fx.written(fx.sys.delete_file("sda")), "");
        assert_eq!(fx.calls(), Vec::<String>::new());
    }

    #[test]
    fn a_root_that_cannot_be_traced_to_a_disk_refuses_every_request() {
        let fx = fixture(false);
        fx.sys.unmount("/");
        fx.sys.mount_dev("0:45", "overlay", "/", "rw");
        let message = refused(fx.ask(AdminRequest::ListRemovable));
        assert!(
            message.ends_with("cannot tell which disk / is on (source overlay)"),
            "{message}"
        );
        assert!(refused(fx.mount("sda1")).contains("cannot tell which disk /"));
        assert!(refused(fx.power_off("sda")).contains("cannot tell which disk /"));
        assert_eq!(fx.calls(), Vec::<String>::new());
    }

    #[test]
    fn other_requests_are_not_this_modules() {
        let fx = fixture(false);
        assert!(refused(fx.ask(AdminRequest::Ping)).contains("not a removable-media request"));
    }
}
