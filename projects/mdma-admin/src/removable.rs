//! Removable USB media: listing, and mounting read-only under a root-owned directory
//! (ADR-039 §3).
//!
//! mdma-admin is privileged and mdma-usb is not trusted: the only thing a request contributes is
//! a [`KernelName`], which cannot hold a separator or a dot. Everything else is decided here:
//!
//! - the device must be in a fresh sysfs scan (so removable, behind a USB bus, with a medium),
//!   carry vfat or exfat, have nothing stacked on it and have no part of its disk mounted
//!   elsewhere;
//! - the source is `/dev/<name>` and the mount point `<root>/<name>`, both built from the checked
//!   name;
//! - the mount root is `/run/mdma-usb`, **root-owned directly under root-owned `/run`**, so no
//!   unprivileged user can replace a directory in it with a symlink: it is checked on every mount
//!   (a real directory, owned by root, writable by nobody else) and so is each mount point;
//! - the medium is pinned by its `diskseq`, read again after the mount: a card swapped while the
//!   mount ran is unmounted and refused;
//! - the mount is `ro,nosuid,nodev,noexec`; read-write is refused in this slice.

use admin_ipc_protocol::{AdminRequest, AdminResponse};
use removable_media::{
    mount_point, parse_mounts, scan, validate_mountable, KernelName, MountEntry, MountMode,
    MountState, RemovableDevice, Roots,
};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The `diskseq` each mounted device had when this service mounted it. A mount is only ever
/// handed out again for the medium it was made for: a card swapped since (or a service that
/// restarted and so remembers nothing) gets the old mount torn down and a fresh one made.
#[derive(Default)]
pub struct Pins(Mutex<HashMap<KernelName, u64>>);

impl Pins {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<KernelName, u64>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn get(&self, name: &KernelName) -> Option<u64> {
        self.lock().get(name).copied()
    }

    fn pin(&self, name: &KernelName, diskseq: u64) {
        self.lock().insert(name.clone(), diskseq);
    }

    fn forget(&self, name: &KernelName) {
        self.lock().remove(name);
    }
}

/// Where everything is read from and mounted to.
pub struct RemovableEnv {
    pub roots: Roots,
    /// `/proc/mounts`.
    pub proc_mounts: PathBuf,
    /// `/dev`.
    pub dev_root: PathBuf,
    /// `/run/mdma-usb`: one directory per mounted device.
    pub mount_root: PathBuf,
    /// The user that must own the mount root and every mount point: root. Injected, so a test
    /// that is not root can say who it is, and refuse a directory that is somebody else's.
    pub owner_uid: u32,
    /// The group that can read what is mounted.
    pub gid: u32,
}

impl RemovableEnv {
    pub fn system(gid: u32) -> Self {
        Self {
            roots: Roots::system(),
            proc_mounts: PathBuf::from("/proc/mounts"),
            dev_root: PathBuf::from("/dev"),
            mount_root: PathBuf::from("/run/mdma-usb"),
            owner_uid: 0,
            gid,
        }
    }
}

/// The system calls that mount and unmount. A trait so tests mount nothing.
pub trait Mounter {
    /// Mount `source` at `target` as `fs_type`, read-only, `nosuid,nodev,noexec`, readable by
    /// `gid` and by nobody else.
    fn mount_read_only(
        &self,
        source: &Path,
        target: &Path,
        fs_type: &str,
        gid: u32,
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

/// The mount data for `fs_type`: owned by root, readable by `gid`, files `0440` and directories
/// `0550` (`fmask` and `dmask` are the bits taken away), and timestamps read as the wall clock
/// they were written as (`time_offset=0`), whatever the node's own time zone says, which is what
/// the recorder's readings need (ADR-039 §6.4).
pub fn mount_data(fs_type: &str, gid: u32) -> String {
    let charset = if fs_type == "vfat" {
        "utf8"
    } else {
        "iocharset=utf8"
    };
    format!("uid=0,gid={gid},fmask=0337,dmask=0227,{charset},time_offset=0")
}

impl Mounter for SystemMounter {
    fn mount_read_only(
        &self,
        source: &Path,
        target: &Path,
        fs_type: &str,
        gid: u32,
    ) -> io::Result<()> {
        let source = c_path(source)?;
        let target = c_path(target)?;
        let fs_type_c = std::ffi::CString::new(fs_type)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad filesystem type"))?;
        let data = std::ffi::CString::new(mount_data(fs_type, gid)).expect("no NUL in mount data");
        let flags = libc::MS_RDONLY | libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC;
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

fn read_mounts(env: &RemovableEnv) -> io::Result<Vec<MountEntry>> {
    fs::read_to_string(&env.proc_mounts).map(|text| parse_mounts(&text))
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
        AdminRequest::Mount { device, mode } => mount(env, mounter, pins, &device, mode),
        AdminRequest::Unmount { device } => unmount(env, mounter, pins, &device),
        other => error(format!("not a removable-media request: {other:?}")),
    }
}

/// The removable devices of a fresh scan, each with where it is mounted.
fn scan_with_mounts(env: &RemovableEnv) -> Result<Vec<RemovableDevice>, String> {
    let mut devices =
        scan(&env.roots).map_err(|e| format!("failed to scan removable media: {e}"))?;
    let mounts = read_mounts(env).map_err(|e| format!("failed to read the mount table: {e}"))?;
    for device in &mut devices {
        let source = source_of(env, &device.device);
        device.mounted = mounts
            .iter()
            .find(|entry| entry.source == source)
            .map(|entry| MountState {
                path: entry.target.clone(),
                mode: entry.mode(),
            });
    }
    Ok(devices)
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

fn mount(
    env: &RemovableEnv,
    mounter: &dyn Mounter,
    pins: &Pins,
    name: &KernelName,
    mode: MountMode,
) -> AdminResponse {
    if mode != MountMode::ReadOnly {
        return error("read-write mounts are not available");
    }
    let devices = match scan_with_mounts(env) {
        Ok(devices) => devices,
        Err(message) => return error(message),
    };
    let (device, fs_type) = match validate_mountable(&devices, name, &env.mount_root) {
        Ok(found) => found,
        Err(refusal) => return error(refusal.to_string()),
    };
    let point = mount_point(&env.mount_root, name);
    match &device.mounted {
        // Ours, read-only, and made for the medium that is in the device now: the same mount.
        Some(state)
            if state.path == point
                && state.mode == MountMode::ReadOnly
                && device.diskseq.is_some()
                && pins.get(name) == device.diskseq =>
        {
            return AdminResponse::Mounted { path: point };
        }
        // Ours and read-only, but for another medium, or for one this service no longer
        // remembers (it restarted): never hand it out. Tear it down and mount afresh.
        Some(state) if state.path == point && state.mode == MountMode::ReadOnly => {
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
    if let Err(e) = mounter.mount_read_only(&source_of(env, name), &point, fs_type, env.gid) {
        let _ = fs::remove_dir(&point);
        return error(format!("failed to mount {name}: {e}"));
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
    if let Some(diskseq) = pinned {
        pins.pin(name, diskseq);
    }
    tracing::info!(device = %name, path = %point.display(), fs_type, "mounted read-only");
    AdminResponse::Mounted { path: point }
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

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use removable_media::fake_sysfs::FakeSysfs;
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
        proc_mounts: PathBuf,
        calls: RefCell<Vec<String>>,
        fail_mount: bool,
        /// A plain unmount finds the mount busy (a detach still works).
        unmount_busy: Cell<bool>,
        /// Nothing unmounts it.
        unmount_fails: Cell<bool>,
        /// Run while a mount is in progress: what happens to the card meanwhile.
        during_mount: RefCell<Option<Box<dyn Fn()>>>,
    }

    impl Mounter for FakeMounter {
        fn mount_read_only(
            &self,
            source: &Path,
            target: &Path,
            fs_type: &str,
            gid: u32,
        ) -> io::Result<()> {
            self.calls.borrow_mut().push(format!(
                "mount {} {} {fs_type} gid={gid}",
                source.display(),
                target.display()
            ));
            if self.fail_mount {
                return Err(io::Error::other("no such filesystem driver"));
            }
            if let Some(during) = self.during_mount.borrow().as_ref() {
                during();
            }
            let mut table = fs::read_to_string(&self.proc_mounts).unwrap_or_default();
            table.push_str(&format!(
                "{} {} {fs_type} ro,nosuid,nodev,noexec 0 0\n",
                source.display(),
                target.display()
            ));
            fs::write(&self.proc_mounts, table).unwrap();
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
            let table = fs::read_to_string(&self.proc_mounts).unwrap_or_default();
            let kept: String = table
                .lines()
                .filter(|line| line.split_whitespace().nth(1) != target.to_str())
                .map(|line| format!("{line}\n"))
                .collect();
            fs::write(&self.proc_mounts, kept).unwrap();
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

        let dir = tempfile::tempdir().unwrap();
        let env = RemovableEnv {
            roots: sys.roots(),
            proc_mounts: dir.path().join("mounts"),
            dev_root: PathBuf::from("/dev"),
            mount_root: dir.path().join("mdma-usb"),
            // The tests are not root: they say who they are.
            owner_uid: fs::metadata(dir.path()).unwrap().uid(),
            gid: 977,
        };
        fs::write(&env.proc_mounts, "proc /proc proc rw 0 0\n").unwrap();
        let mounter = FakeMounter {
            proc_mounts: env.proc_mounts.clone(),
            calls: RefCell::new(Vec::new()),
            fail_mount,
            unmount_busy: Cell::new(false),
            unmount_fails: Cell::new(false),
            during_mount: RefCell::new(None),
        };
        Fixture {
            sys: Rc::new(sys),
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
        match response {
            AdminResponse::Error { message } => message,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn the_removable_usb_media_are_listed_with_their_filesystems_and_nothing_else() {
        let fx = fixture(false);
        let AdminResponse::Removable { devices } = fx.ask(AdminRequest::ListRemovable) else {
            panic!("expected Removable");
        };
        let names: Vec<_> = devices.iter().map(|d| d.device.as_str()).collect();
        assert_eq!(names, ["sda1", "sdb", "sde"]);
        let card = &devices[0];
        assert_eq!(card.label.as_ref().unwrap().as_str(), "DR-40X");
        assert_eq!(card.disk.as_str(), "sda");
        assert!(card.medium_present && card.mounted.is_none());
        assert!(!devices[2].medium_present);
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
                "mount /dev/sda1 {} exfat gid=977",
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
    fn only_removable_usb_exfat_and_vfat_with_a_medium_is_ever_mounted() {
        let fx = fixture(false);
        // Not removable, not USB, the NVMe, not there, a whole disk that has partitions.
        for not_a_device in ["sdc", "sdd", "nvme0n1", "sdz", "sda"] {
            assert_eq!(
                refused(fx.mount(not_a_device)),
                format!("{not_a_device} is not a removable USB device")
            );
        }
        assert_eq!(refused(fx.mount("sde")), "sde has no medium");
        assert_eq!(
            refused(fx.mount("sdb")),
            "sdb has ext4; only vfat and exfat are mounted"
        );
        assert_eq!(fx.calls(), Vec::<String>::new());
        assert!(!fx.env.mount_root.join("sdc").exists());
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
        fs::write(&fx.env.proc_mounts, "/dev/sda2 /media/other exfat rw 0 0\n").unwrap();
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
        assert_eq!(fx.pins.get(&name("sda1")), Some(9_999));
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
        assert_eq!(
            mount_data("exfat", 977),
            "uid=0,gid=977,fmask=0337,dmask=0227,iocharset=utf8,time_offset=0"
        );
        assert_eq!(
            mount_data("vfat", 977),
            "uid=0,gid=977,fmask=0337,dmask=0227,utf8,time_offset=0"
        );
    }

    #[test]
    fn a_mount_point_swapped_for_a_symlink_is_not_followed_when_unmounting() {
        // Unmounting goes through umount2 with UMOUNT_NOFOLLOW; here the guard is that only
        // the device's own point in the mount table is ever unmounted.
        assert_eq!(libc::UMOUNT_NOFOLLOW, 8);
        let fx = fixture(false);
        fs::write(
            &fx.env.proc_mounts,
            format!(
                "/dev/sda1 {} exfat ro 0 0\n",
                fx.dir.path().join("link").display()
            ),
        )
        .unwrap();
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
        fs::write(
            &fx.env.proc_mounts,
            "/dev/sda1 /mnt/elsewhere exfat rw 0 0\n",
        )
        .unwrap();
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
        fs::write(
            &fx.env.proc_mounts,
            format!("/dev/sdb9 {} vfat ro 0 0\n", fx.point("sda1").display()),
        )
        .unwrap();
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
        fs::write(
            &fx.env.proc_mounts,
            "/dev/sda1 /mnt/elsewhere exfat rw 0 0\n/dev/sdz9 /home ext4 rw 0 0\n",
        )
        .unwrap();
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

    #[test]
    fn other_requests_are_not_this_modules() {
        let fx = fixture(false);
        assert!(refused(fx.ask(AdminRequest::Ping)).contains("not a removable-media request"));
    }
}
