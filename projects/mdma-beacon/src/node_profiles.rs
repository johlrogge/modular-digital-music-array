//! The installed node profiles (ADR-071): `/usr/share/beacon/profiles.d/<name>.toml`, shipped
//! by xbps packages (MDMA's `mdma.toml` by mdma-node-profile). Read at runtime, every time the
//! form is shown or posted, so a profile installed or updated while the beacon runs counts.

use crate::types::OsMount;
use node_profile::{
    merge, InvalidName, MergeError, NodeProfile, NotOffered, ParseError, Profile, ProfileName,
    Reserved, UserName,
};
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Where the profile packages put their files.
pub const PROFILES_DIR: &str = "/usr/share/beacon/profiles.d";

/// The beacon's own login account (SSH keys, console password, wheel sudo). No profile may
/// declare it.
pub const ADMIN_USER: &str = "admin";

/// MDMA's shipped profile, the fixture of every test that needs a real one.
#[cfg(test)]
pub(crate) const MDMA_TOML: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../void-packages/srcpkgs/mdma-node-profile/files/rootfs/usr/share/beacon/profiles.d/mdma.toml"
));

/// The shipped MDMA profile, merged as the beacon merges it.
#[cfg(test)]
pub(crate) fn mdma_node() -> NodeProfile {
    let profile = Profile::parse(ProfileName::new("mdma").unwrap(), MDMA_TOML).expect("parse");
    merge(vec![profile], &reserved()).expect("merge")
}

/// The shipped MDMA profile's data partitions.
#[cfg(test)]
pub(crate) fn mdma_partitions() -> Vec<node_profile::DataPartition> {
    mdma_node().partitions().to_vec()
}

/// The mount point of the MDMA profile's data partition with this label.
#[cfg(test)]
pub(crate) fn mdma_data(label: &str) -> crate::types::MountPoint {
    let partition = mdma_partitions()
        .into_iter()
        .find(|p| p.label.as_str() == label)
        .unwrap_or_else(|| panic!("mdma.toml has no partition {label}"));
    crate::types::MountPoint::Data(partition)
}

/// Why the beacon has no node profile to provision from. Nothing was changed.
#[derive(Debug, Error)]
pub enum ProfileError {
    #[error("cannot read the node profiles in {}: {source}", dir.display())]
    ReadDir {
        dir: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("cannot read node profile {}: {source}", path.display())]
    ReadFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{}: {source}", path.display())]
    FileName {
        path: PathBuf,
        #[source]
        source: InvalidName,
    },
    #[error(transparent)]
    Parse(#[from] ParseError),
    #[error("{source} (no *.toml in {})", dir.display())]
    None {
        dir: PathBuf,
        #[source]
        source: MergeError,
    },
    #[error(transparent)]
    Merge(MergeError),
    #[error(transparent)]
    NotOffered(#[from] NotOffered),
}

/// Read and merge every `*.toml` in `dir`. A missing directory is no profile at all.
pub fn load(dir: &Path) -> Result<NodeProfile, ProfileError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return merge_installed(dir, Vec::new());
        }
        Err(source) => {
            return Err(ProfileError::ReadDir {
                dir: dir.to_path_buf(),
                source,
            })
        }
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| ProfileError::ReadDir {
            dir: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "toml") && path.is_file() {
            paths.push(path);
        }
    }
    paths.sort();

    let mut profiles = Vec::new();
    for path in paths {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = ProfileName::new(stem).map_err(|source| ProfileError::FileName {
            path: path.clone(),
            source,
        })?;
        let text = std::fs::read_to_string(&path).map_err(|source| ProfileError::ReadFile {
            path: path.clone(),
            source,
        })?;
        profiles.push(Profile::parse(name, &text)?);
    }
    merge_installed(dir, profiles)
}

/// What the beacon sets up itself: its admin user and the OS partitions.
fn reserved() -> Reserved {
    Reserved {
        users: vec![UserName::new(ADMIN_USER).expect("a valid user name")],
        labels: OsMount::labels(),
    }
}

fn merge_installed(dir: &Path, profiles: Vec<Profile>) -> Result<NodeProfile, ProfileError> {
    merge(profiles, &reserved()).map_err(|e| match e {
        MergeError::NoProfiles => ProfileError::None {
            dir: dir.to_path_buf(),
            source: e,
        },
        other => ProfileError::Merge(other),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_profile_loads_from_the_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("mdma.toml"), MDMA_TOML).unwrap();
        // Not a profile: ignored.
        std::fs::write(dir.path().join("README"), "not toml").unwrap();
        std::fs::create_dir(dir.path().join("sub.toml")).unwrap();

        let node = load(dir.path()).expect("load");
        assert_eq!(
            node.profiles()
                .iter()
                .map(|p| p.as_str())
                .collect::<Vec<_>>(),
            ["mdma"]
        );
    }

    #[test]
    fn an_empty_or_missing_directory_is_no_profile() {
        let dir = tempfile::tempdir().expect("tempdir");
        for path in [dir.path().to_path_buf(), dir.path().join("missing")] {
            let err = load(&path).unwrap_err();
            assert!(
                matches!(
                    err,
                    ProfileError::None {
                        source: MergeError::NoProfiles,
                        ..
                    }
                ),
                "{err:?}"
            );
            let text = err.to_string();
            assert!(text.contains("no node profile is installed"), "{text}");
            assert!(text.contains(&path.display().to_string()), "{text}");
        }
    }

    #[test]
    fn a_broken_profile_is_refused_with_its_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("mdma.toml"), MDMA_TOML).unwrap();
        std::fs::write(dir.path().join("home.toml"), "packages = 3").unwrap();
        let err = load(dir.path()).unwrap_err();
        assert!(matches!(err, ProfileError::Parse(_)), "{err:?}");
        assert!(err.to_string().starts_with("node profile home: "), "{err}");
    }

    #[test]
    fn a_file_name_that_is_no_profile_name_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("My Profile.toml"), MDMA_TOML).unwrap();
        assert!(matches!(
            load(dir.path()),
            Err(ProfileError::FileName { .. })
        ));
    }

    #[test]
    fn a_profile_declaring_the_beacon_admin_is_refused_at_load() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("home.toml"),
            "packages = []\n[[user]]\nname = \"admin\"\nshell = \"/bin/sh\"\n",
        )
        .unwrap();
        let err = load(dir.path()).unwrap_err();
        assert!(
            matches!(err, ProfileError::Merge(MergeError::ReservedUser { .. })),
            "{err:?}"
        );
        assert!(err.to_string().contains("declares the user admin"), "{err}");
    }

    /// The data partitions of before profiles (0.67.1's stage 2): metadata 12 GB, then music
    /// with the rest and at least 200 GB.
    #[test]
    fn the_shipped_profile_declares_the_data_partitions_of_before() {
        use node_profile::DataSize;
        let partitions = mdma_partitions();
        let found: Vec<(&str, &str, DataSize)> = partitions
            .iter()
            .map(|p| (p.label.as_str(), p.mount.as_str(), p.size))
            .collect();
        assert_eq!(
            found,
            [
                ("metadata", "/metadata", DataSize::Fixed { gb: 12 }),
                ("music", "/music", DataSize::Rest { min_gb: 200 }),
            ]
        );
    }

    #[test]
    fn a_profile_claiming_an_os_partition_is_refused_at_load() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("home.toml"),
            "packages = []\n[[partition]]\nlabel = \"root\"\nmount = \"/data\"\nfixed_gb = 1\n",
        )
        .unwrap();
        let err = load(dir.path()).unwrap_err();
        assert!(
            matches!(err, ProfileError::Merge(MergeError::ReservedLabel { .. })),
            "{err:?}"
        );
    }

    #[test]
    fn conflicting_profiles_are_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("mdma.toml"), MDMA_TOML).unwrap();
        std::fs::write(
            dir.path().join("home.toml"),
            "packages = []\n[[user]]\nname = \"mdma\"\nshell = \"/bin/sh\"\n",
        )
        .unwrap();
        let err = load(dir.path()).unwrap_err();
        assert!(
            matches!(err, ProfileError::Merge(MergeError::UserConflict { .. })),
            "{err:?}"
        );
    }
}
