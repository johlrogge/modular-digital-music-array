//! Node profiles (ADR-071): what a provisioned node gets.
//!
//! A profile is a TOML data file shipped by an xbps package, one per project that a node runs
//! (MDMA ships `mdma.toml`). It names the packages to install (required, and optional ones the
//! provisioning form offers), the runit services to enable, the users to create and the xbps
//! repository the packages come from. A node has a list of profiles; [`merge`] joins them and
//! refuses conflicts, and [`NodeProfile::select`] turns the merged profile and the optional
//! packages chosen in the form into a [`NodeInstall`]: the exact list the beacon applies.
//!
//! Pure: no I/O. Reading the profile directory is the caller's.
//!
//! The format, one file:
//!
//! ```toml
//! packages = ["mdma-acid", "mdma-library"]          # required
//! services = ["mdma-acid", "mdma-library"]          # enabled on every node with this profile
//! repository = "https://example.org/aarch64"        # optional; written as 10-<profile>.conf
//!
//! [[optional_package]]                              # offered as a checkbox
//! name = "mdma-bandcamp"
//! checked = true                                    # pre-checked (default false)
//! services = ["mdma-bandcamp"]                      # enabled only when it is chosen
//!
//! [[user]]
//! name = "mdma"
//! groups = ["wheel", "audio", "video"]
//! shell = "/bin/bash"
//!
//! [[partition]]                                     # a data partition: ext4, mounted nofail
//! label = "metadata"                                # its GPT name and filesystem label
//! mount = "/metadata"
//! fixed_gb = 12                                     # a fixed size ...
//!
//! [[partition]]
//! label = "music"
//! mount = "/music"
//! rest = { min_gb = 200 }                           # ... or the rest of the disk
//! ```
//!
//! Unknown fields are refused, never ignored: a profile written for a newer beacon fails loudly
//! on an older one.
//!
//! The data partitions follow the OS partitions, which are the beacon's own: the fixed ones in
//! the order of the profiles (by name) and of their files, then the one "rest" partition, which
//! takes what is left of the disk (or a second drive, where the beacon puts it there).

use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use thiserror::Error;

// ============================================================================
// Names
// ============================================================================

/// A value that is not a valid name of its kind.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid {kind} {value:?}: {rule}")]
pub struct InvalidName {
    pub kind: &'static str,
    pub value: String,
    pub rule: &'static str,
}

macro_rules! name_type {
    ($(#[$doc:meta])* $name:ident, $kind:literal, $rule:literal, $valid:expr) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
        #[serde(try_from = "String")]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self, InvalidName> {
                let value = value.into();
                let valid: fn(&str) -> bool = $valid;
                if valid(&value) {
                    Ok(Self(value))
                } else {
                    Err(InvalidName {
                        kind: $kind,
                        value,
                        rule: $rule,
                    })
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = InvalidName;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

fn starts_alnum(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
}

name_type!(
    /// The name of a node profile: its file name without `.toml`.
    ProfileName,
    "profile name",
    "lowercase letters, digits and '-', starting with a letter or digit",
    |s| starts_alnum(s)
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
);

name_type!(
    /// An xbps package name.
    PackageName,
    "package name",
    "letters, digits and '._+-', starting with a letter or digit",
    |s| starts_alnum(s)
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
);

name_type!(
    /// A runit service: the directory `/etc/sv/<name>`.
    ServiceName,
    "service name",
    "letters, digits and '._-', starting with a letter or digit",
    |s| starts_alnum(s)
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
);

fn valid_account(s: &str) -> bool {
    s.len() <= 32
        && s.chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
}

name_type!(
    /// A login name.
    UserName,
    "user name",
    "at most 32 lowercase letters, digits, '_' and '-', starting with a letter or '_'",
    valid_account
);

name_type!(
    /// A group name.
    GroupName,
    "group name",
    "at most 32 lowercase letters, digits, '_' and '-', starting with a letter or '_'",
    valid_account
);

name_type!(
    /// A login shell: an absolute path.
    LoginShell,
    "login shell",
    "an absolute path of letters, digits and '/._-'",
    |s| s.starts_with('/')
        && s.len() > 1
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-'))
);

name_type!(
    /// An xbps repository URL, as written after `repository=` in an xbps.d file.
    RepositoryUrl,
    "repository URL",
    "http:// or https:// followed by a host, with no whitespace or control characters",
    |s| ["https://", "http://"]
        .iter()
        .any(|scheme| s.strip_prefix(scheme).is_some_and(|rest| !rest.is_empty()))
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
);

name_type!(
    /// A data partition's label: its GPT partition name and its filesystem label (ext4 allows
    /// 16 bytes).
    PartitionLabel,
    "partition label",
    "1 to 16 lowercase letters, digits and '-', starting with a letter",
    |s| s.len() <= 16
        && s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
);

/// Top-level directories of the root filesystem that a data partition is never mounted over.
const SYSTEM_DIRS: [&str; 18] = [
    "bin", "boot", "dev", "etc", "home", "lib", "lib32", "lib64", "libexec", "mnt", "proc", "root",
    "run", "sbin", "sys", "tmp", "usr", "var",
];

name_type!(
    /// Where a data partition is mounted: one directory at the top of the root filesystem, not
    /// one of the system's own (`/usr`, `/var`, `/boot`, ...).
    MountPath,
    "mount path",
    "'/' and a name of lowercase letters, digits, '_' and '-', not a system directory",
    |s| s.strip_prefix('/').is_some_and(|name| {
        starts_alnum(name)
            && name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
            && !SYSTEM_DIRS.contains(&name)
    })
);

// ============================================================================
// A profile
// ============================================================================

/// A user the node gets: `useradd -m -G <groups> -s <shell> <name>`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct User {
    pub name: UserName,
    #[serde(default)]
    pub groups: Vec<GroupName>,
    pub shell: LoginShell,
}

impl User {
    fn same_account(&self, other: &User) -> bool {
        let groups = |u: &User| u.groups.iter().cloned().collect::<BTreeSet<_>>();
        self.shell == other.shell && groups(self) == groups(other)
    }
}

/// A package the provisioning form offers as a checkbox.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OptionalPackage {
    pub name: PackageName,
    /// Pre-checked in the form.
    #[serde(default)]
    pub checked: bool,
    /// Enabled only when the package is chosen.
    #[serde(default)]
    pub services: Vec<ServiceName>,
}

/// How big a data partition is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataSize {
    /// `fixed_gb = N`: N gigabytes.
    Fixed { gb: u64 },
    /// `rest = { min_gb = N }`: what is left of the disk, at least N gigabytes.
    Rest { min_gb: u64 },
}

/// A data partition the node gets: user data, never reformatted once it holds a filesystem.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "PartitionFile")]
pub struct DataPartition {
    pub label: PartitionLabel,
    pub mount: MountPath,
    pub size: DataSize,
}

impl DataPartition {
    /// Whether it takes the rest of the disk.
    pub fn is_rest(&self) -> bool {
        matches!(self.size, DataSize::Rest { .. })
    }
}

/// `[[partition]]` as written: exactly one of `fixed_gb` and `rest`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PartitionFile {
    label: PartitionLabel,
    mount: MountPath,
    fixed_gb: Option<u64>,
    rest: Option<RestFile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RestFile {
    min_gb: u64,
}

impl TryFrom<PartitionFile> for DataPartition {
    type Error = String;
    fn try_from(file: PartitionFile) -> Result<Self, Self::Error> {
        let size = match (file.fixed_gb, file.rest) {
            (Some(0), None) => {
                return Err(format!(
                    "partition {}: fixed_gb must be at least 1",
                    file.label
                ))
            }
            (Some(gb), None) => DataSize::Fixed { gb },
            (None, Some(rest)) => DataSize::Rest {
                min_gb: rest.min_gb,
            },
            (Some(_), Some(_)) => {
                return Err(format!(
                    "partition {}: give either fixed_gb or rest, not both",
                    file.label
                ))
            }
            (None, None) => {
                return Err(format!(
                    "partition {}: no size, give fixed_gb or rest",
                    file.label
                ))
            }
        };
        Ok(DataPartition {
            label: file.label,
            mount: file.mount,
            size,
        })
    }
}

/// The file as written.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileFile {
    packages: Vec<PackageName>,
    #[serde(default)]
    services: Vec<ServiceName>,
    repository: Option<RepositoryUrl>,
    #[serde(default)]
    optional_package: Vec<OptionalPackage>,
    #[serde(default)]
    user: Vec<User>,
    #[serde(default)]
    partition: Vec<DataPartition>,
}

/// One parsed profile file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    name: ProfileName,
    packages: Vec<PackageName>,
    services: Vec<ServiceName>,
    repository: Option<RepositoryUrl>,
    optional_packages: Vec<OptionalPackage>,
    users: Vec<User>,
    partitions: Vec<DataPartition>,
}

/// A profile file that does not parse.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("node profile {profile}: {message}")]
pub struct ParseError {
    pub profile: ProfileName,
    pub message: String,
}

impl Profile {
    /// Parse the text of `<name>.toml`.
    pub fn parse(name: ProfileName, text: &str) -> Result<Profile, ParseError> {
        let file: ProfileFile = toml::from_str(text).map_err(|e| ParseError {
            profile: name.clone(),
            message: e.message().to_string(),
        })?;
        Ok(Profile {
            name,
            packages: file.packages,
            services: file.services,
            repository: file.repository,
            optional_packages: file.optional_package,
            users: file.user,
            partitions: file.partition,
        })
    }

    pub fn name(&self) -> &ProfileName {
        &self.name
    }
}

// ============================================================================
// Merging profiles
// ============================================================================

/// Why a list of profiles cannot be merged. Nothing is provisioned from it.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MergeError {
    #[error("no node profile is installed: the beacon does not know what to install")]
    NoProfiles,
    #[error("node profile {0} is listed twice")]
    DuplicateProfile(ProfileName),
    #[error(
        "node profile {profile} declares the user {user}, which the provisioning creates itself"
    )]
    ReservedUser {
        user: UserName,
        profile: ProfileName,
    },
    #[error("user {user} is declared differently by node profiles {first} and {second} (groups or shell)")]
    UserConflict {
        user: UserName,
        first: ProfileName,
        second: ProfileName,
    },
    #[error(
        "package {package} is required by node profile {required_in} but optional in {optional_in}"
    )]
    RequiredAndOptional {
        package: PackageName,
        required_in: ProfileName,
        optional_in: ProfileName,
    },
    #[error("optional package {package} is declared differently by node profiles {first} and {second} (checked or services)")]
    OptionalConflict {
        package: PackageName,
        first: ProfileName,
        second: ProfileName,
    },
    #[error(
        "node profile {profile} declares the partition {label}, which the provisioning creates itself"
    )]
    ReservedLabel {
        label: PartitionLabel,
        profile: ProfileName,
    },
    #[error(
        "the partition label {label} is declared by node profile {first} and again by {second}"
    )]
    LabelTwice {
        label: PartitionLabel,
        first: ProfileName,
        second: ProfileName,
    },
    #[error("the mount {mount} is declared by node profile {first} and again by {second}")]
    MountTwice {
        mount: MountPath,
        first: ProfileName,
        second: ProfileName,
    },
    #[error("partitions {first_label} (node profile {first}) and {second_label} (node profile {second}) both take the rest of the disk; only one may")]
    TwoRest {
        first_label: PartitionLabel,
        first: ProfileName,
        second_label: PartitionLabel,
        second: ProfileName,
    },
}

/// What the caller sets up itself, so no profile may declare it: the beacon's own user and its
/// OS partitions' labels.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reserved {
    pub users: Vec<UserName>,
    pub labels: Vec<PartitionLabel>,
}

/// An xbps.d drop-in: `/etc/xbps.d/10-<profile>.conf` holding `repository=<url>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub profile: ProfileName,
    pub url: RepositoryUrl,
}

impl Repository {
    /// The file name in `/etc/xbps.d/`.
    pub fn conf_file_name(&self) -> String {
        format!("10-{}.conf", self.profile)
    }

    /// The file's content.
    pub fn conf_text(&self) -> String {
        format!("repository={}\n", self.url)
    }
}

/// The installed profiles, merged. Independent of the order they were read in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeProfile {
    profiles: Vec<ProfileName>,
    packages: BTreeSet<PackageName>,
    services: BTreeSet<ServiceName>,
    optional: BTreeMap<PackageName, OptionalPackage>,
    users: BTreeMap<UserName, User>,
    repositories: Vec<Repository>,
    partitions: Vec<DataPartition>,
}

/// Merge the installed profiles: packages, services, users, repositories and data partitions
/// are joined.
///
/// Refused: no profile at all; one profile twice; a user in `reserved` (the caller creates it
/// itself); a user declared with other groups or another shell; a package required by one
/// profile and optional in another; an optional package declared differently (pre-checked or
/// its services); a partition label in `reserved`; one partition label or one mount declared
/// twice; two partitions taking the rest of the disk.
///
/// The partitions come in the order of the profiles (by name) and of their files, with the rest
/// partition last.
pub fn merge(profiles: Vec<Profile>, reserved: &Reserved) -> Result<NodeProfile, MergeError> {
    if profiles.is_empty() {
        return Err(MergeError::NoProfiles);
    }
    let mut profiles = profiles;
    profiles.sort_by(|a, b| a.name.cmp(&b.name));

    let mut names = Vec::new();
    let mut required: BTreeMap<PackageName, ProfileName> = BTreeMap::new();
    let mut optional: BTreeMap<PackageName, (ProfileName, OptionalPackage)> = BTreeMap::new();
    let mut services = BTreeSet::new();
    let mut users: BTreeMap<UserName, (ProfileName, User)> = BTreeMap::new();
    let mut repositories = Vec::new();
    let mut partitions = Partitions::default();

    for profile in profiles {
        if names.contains(&profile.name) {
            return Err(MergeError::DuplicateProfile(profile.name));
        }
        for partition in profile.partitions {
            partitions.add(&profile.name, partition, &reserved.labels)?;
        }
        for package in profile.packages {
            required
                .entry(package)
                .or_insert_with(|| profile.name.clone());
        }
        for package in profile.optional_packages {
            match optional.get(&package.name) {
                Some((first, known)) if *known != package => {
                    return Err(MergeError::OptionalConflict {
                        package: package.name,
                        first: first.clone(),
                        second: profile.name,
                    });
                }
                Some(_) => {}
                None => {
                    optional.insert(package.name.clone(), (profile.name.clone(), package));
                }
            }
        }
        services.extend(profile.services);
        for user in profile.users {
            if reserved.users.contains(&user.name) {
                return Err(MergeError::ReservedUser {
                    user: user.name,
                    profile: profile.name,
                });
            }
            match users.get(&user.name) {
                Some((first, known)) if !known.same_account(&user) => {
                    return Err(MergeError::UserConflict {
                        user: user.name,
                        first: first.clone(),
                        second: profile.name,
                    });
                }
                Some(_) => {}
                None => {
                    users.insert(user.name.clone(), (profile.name.clone(), user));
                }
            }
        }
        if let Some(url) = profile.repository {
            repositories.push(Repository {
                profile: profile.name.clone(),
                url,
            });
        }
        names.push(profile.name);
    }

    if let Some((package, (optional_in, _))) = optional
        .iter()
        .find(|(package, _)| required.contains_key(*package))
    {
        return Err(MergeError::RequiredAndOptional {
            package: package.clone(),
            required_in: required[package].clone(),
            optional_in: optional_in.clone(),
        });
    }

    Ok(NodeProfile {
        profiles: names,
        packages: required.into_keys().collect(),
        services,
        optional: optional
            .into_iter()
            .map(|(name, (_, package))| (name, package))
            .collect(),
        users: users
            .into_iter()
            .map(|(name, (_, user))| (name, user))
            .collect(),
        repositories,
        partitions: partitions.in_order(),
    })
}

/// The data partitions merged so far, each with the profile that declared it.
#[derive(Default)]
struct Partitions {
    fixed: Vec<(ProfileName, DataPartition)>,
    rest: Option<(ProfileName, DataPartition)>,
}

impl Partitions {
    fn add(
        &mut self,
        profile: &ProfileName,
        partition: DataPartition,
        reserved: &[PartitionLabel],
    ) -> Result<(), MergeError> {
        if reserved.contains(&partition.label) {
            return Err(MergeError::ReservedLabel {
                label: partition.label,
                profile: profile.clone(),
            });
        }
        let known = || self.fixed.iter().chain(self.rest.iter());
        if let Some((first, _)) = known().find(|(_, p)| p.label == partition.label) {
            return Err(MergeError::LabelTwice {
                label: partition.label,
                first: first.clone(),
                second: profile.clone(),
            });
        }
        if let Some((first, _)) = known().find(|(_, p)| p.mount == partition.mount) {
            return Err(MergeError::MountTwice {
                mount: partition.mount,
                first: first.clone(),
                second: profile.clone(),
            });
        }
        if !partition.is_rest() {
            self.fixed.push((profile.clone(), partition));
            return Ok(());
        }
        if let Some((first, known)) = &self.rest {
            return Err(MergeError::TwoRest {
                first_label: known.label.clone(),
                first: first.clone(),
                second_label: partition.label,
                second: profile.clone(),
            });
        }
        self.rest = Some((profile.clone(), partition));
        Ok(())
    }

    /// The fixed partitions as declared, then the rest partition.
    fn in_order(self) -> Vec<DataPartition> {
        self.fixed
            .into_iter()
            .chain(self.rest)
            .map(|(_, partition)| partition)
            .collect()
    }
}

/// A choice of optional packages that the merged profiles do not offer.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0} is not an optional package of the installed node profiles")]
pub struct NotOffered(pub PackageName);

impl NodeProfile {
    /// The merged profiles, by name.
    pub fn profiles(&self) -> &[ProfileName] {
        &self.profiles
    }

    /// The packages the form offers, by name.
    pub fn optional_packages(&self) -> impl Iterator<Item = &OptionalPackage> {
        self.optional.values()
    }

    /// The pre-checked optional packages: what an untouched form chooses.
    pub fn default_choice(&self) -> Vec<PackageName> {
        self.optional
            .values()
            .filter(|p| p.checked)
            .map(|p| p.name.clone())
            .collect()
    }

    /// What the node gets with these optional packages chosen.
    pub fn select(&self, chosen: &[PackageName]) -> Result<NodeInstall, NotOffered> {
        let mut packages = self.packages.clone();
        let mut services = self.services.clone();
        for name in chosen {
            let package = self
                .optional
                .get(name)
                .ok_or_else(|| NotOffered(name.clone()))?;
            packages.insert(package.name.clone());
            services.extend(package.services.iter().cloned());
        }
        Ok(NodeInstall {
            profiles: self.profiles.clone(),
            packages,
            services,
            users: self.users.values().cloned().collect(),
            repositories: self.repositories.clone(),
            partitions: self.partitions.clone(),
        })
    }

    /// The data partitions: the fixed ones, then the rest partition.
    pub fn partitions(&self) -> &[DataPartition] {
        &self.partitions
    }
}

/// What provisioning installs and sets up from the profiles: the required packages and the
/// chosen optional ones, their services, the users, the repository drop-ins and the data
/// partitions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeInstall {
    profiles: Vec<ProfileName>,
    packages: BTreeSet<PackageName>,
    services: BTreeSet<ServiceName>,
    users: Vec<User>,
    repositories: Vec<Repository>,
    partitions: Vec<DataPartition>,
}

impl NodeInstall {
    pub fn profiles(&self) -> &[ProfileName] {
        &self.profiles
    }

    /// Sorted by name.
    pub fn packages(&self) -> impl Iterator<Item = &PackageName> {
        self.packages.iter()
    }

    /// Sorted by name.
    pub fn services(&self) -> impl Iterator<Item = &ServiceName> {
        self.services.iter()
    }

    /// Sorted by name.
    pub fn users(&self) -> &[User] {
        &self.users
    }

    /// By profile name.
    pub fn repositories(&self) -> &[Repository] {
        &self.repositories
    }

    /// The data partitions: the fixed ones, then the rest partition.
    pub fn partitions(&self) -> &[DataPartition] {
        &self.partitions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn name(s: &str) -> ProfileName {
        ProfileName::new(s).expect("profile name")
    }

    fn pkg(s: &str) -> PackageName {
        PackageName::new(s).expect("package")
    }

    fn profile(n: &str, text: &str) -> Profile {
        Profile::parse(name(n), text).expect("parse")
    }

    fn strs<'a, T: 'a + fmt::Display>(items: impl IntoIterator<Item = &'a T>) -> Vec<String> {
        items.into_iter().map(|i| i.to_string()).collect()
    }

    const MUSIC: &str = r#"
packages = ["music-player", "shared-tool"]
services = ["music-player", "pipewire"]
repository = "https://music.example.org/aarch64"

[[optional_package]]
name = "music-shop"
checked = true
services = ["music-shop"]

[[optional_package]]
name = "music-share"

[[user]]
name = "music"
groups = ["audio", "video"]
shell = "/bin/bash"

# Declared first, placed last: it takes what the others leave.
[[partition]]
label = "library"
mount = "/library"
rest = { min_gb = 100 }

[[partition]]
label = "tags"
mount = "/tags"
fixed_gb = 2
"#;

    const HOME: &str = r#"
packages = ["home-hub", "shared-tool"]
services = ["home-hub"]
repository = "https://home.example.org/aarch64"

[[partition]]
label = "recordings"
mount = "/srv-recordings"
fixed_gb = 4

[[user]]
name = "hub"
groups = ["dialout"]
shell = "/bin/sh"

[[user]]
name = "music"
groups = ["video", "audio"]
shell = "/bin/bash"
"#;

    #[test]
    fn a_profile_parses_into_its_parts() {
        let p = profile("music", MUSIC);
        assert_eq!(p.name().as_str(), "music");
        assert_eq!(strs(&p.packages), ["music-player", "shared-tool"]);
        assert_eq!(strs(&p.services), ["music-player", "pipewire"]);
        assert_eq!(
            p.repository.as_ref().map(|r| r.as_str()),
            Some("https://music.example.org/aarch64")
        );
        assert_eq!(
            p.optional_packages,
            [
                OptionalPackage {
                    name: pkg("music-shop"),
                    checked: true,
                    services: vec![ServiceName::new("music-shop").unwrap()],
                },
                OptionalPackage {
                    name: pkg("music-share"),
                    checked: false,
                    services: vec![],
                },
            ]
        );
        assert_eq!(
            p.users,
            [User {
                name: UserName::new("music").unwrap(),
                groups: vec![
                    GroupName::new("audio").unwrap(),
                    GroupName::new("video").unwrap()
                ],
                shell: LoginShell::new("/bin/bash").unwrap(),
            }]
        );
    }

    #[test]
    fn only_packages_is_required() {
        let p = profile("tiny", r#"packages = ["one"]"#);
        assert!(p.services.is_empty() && p.users.is_empty() && p.optional_packages.is_empty());
        assert_eq!(p.repository, None);

        let err = Profile::parse(name("none"), "services = [\"x\"]").unwrap_err();
        assert!(err.message.contains("packages"), "{err}");
        assert!(err.to_string().starts_with("node profile none: "), "{err}");
    }

    #[test]
    fn unknown_fields_are_refused_not_ignored() {
        for text in [
            "packages = []\nhostname = \"x\"",
            "packages = []\n[[partition]]\nlabel = \"a\"\nmount = \"/a\"\nfixed_gb = 1\nfs = \"xfs\"",
            "packages = []\n[[partition]]\nlabel = \"a\"\nmount = \"/a\"\nrest = { min_gb = 1, max_gb = 2 }",
            "packages = []\n[[user]]\nname = \"a\"\nshell = \"/bin/sh\"\nhome = \"/x\"",
            "packages = []\n[[optional_package]]\nname = \"a\"\ndefault = true",
        ] {
            assert!(Profile::parse(name("p"), text).is_err(), "{text}");
        }
    }

    #[test]
    fn invalid_names_are_refused_at_parse() {
        for text in [
            r#"packages = ["bad name"]"#,
            r#"packages = ["-x"]"#,
            "packages = []\nservices = [\"../etc\"]",
            "packages = []\nrepository = \"ftp://x\"",
            "packages = []\nrepository = \"https://\"",
            "packages = []\nrepository = \"https://a b\"",
            "packages = []\n[[user]]\nname = \"Root\"\nshell = \"/bin/sh\"",
            "packages = []\n[[user]]\nname = \"a\"\ngroups = [\"a,b\"]\nshell = \"/bin/sh\"",
            "packages = []\n[[user]]\nname = \"a\"\nshell = \"bash\"",
        ] {
            assert!(Profile::parse(name("p"), text).is_err(), "{text}");
        }
        assert!(ProfileName::new("Mdma").is_err());
        assert!(ProfileName::new("").is_err());
        assert!(ProfileName::new("home-automation").is_ok());
    }

    #[test]
    fn two_profiles_are_joined() {
        let node = merge(
            vec![profile("music", MUSIC), profile("home", HOME)],
            &Reserved::default(),
        )
        .expect("merge");
        assert_eq!(strs(node.profiles()), ["home", "music"]);

        let install = node.select(&node.default_choice()).expect("select");
        assert_eq!(
            strs(install.packages()),
            ["home-hub", "music-player", "music-shop", "shared-tool"]
        );
        assert_eq!(
            strs(install.services()),
            ["home-hub", "music-player", "music-shop", "pipewire"]
        );
        // The same user in both profiles, with its groups in another order, is one user.
        assert_eq!(
            install
                .users()
                .iter()
                .map(|u| u.name.as_str())
                .collect::<Vec<_>>(),
            ["hub", "music"]
        );
        assert_eq!(
            install
                .repositories()
                .iter()
                .map(|r| (r.conf_file_name(), r.conf_text()))
                .collect::<Vec<_>>(),
            [
                (
                    "10-home.conf".to_string(),
                    "repository=https://home.example.org/aarch64\n".to_string()
                ),
                (
                    "10-music.conf".to_string(),
                    "repository=https://music.example.org/aarch64\n".to_string()
                ),
            ]
        );
    }

    #[test]
    fn merging_does_not_depend_on_the_order() {
        assert_eq!(
            merge(
                vec![profile("music", MUSIC), profile("home", HOME)],
                &Reserved::default()
            ),
            merge(
                vec![profile("home", HOME), profile("music", MUSIC)],
                &Reserved::default()
            )
        );
    }

    #[test]
    fn optional_services_come_only_with_their_package() {
        let node = merge(vec![profile("music", MUSIC)], &Reserved::default()).unwrap();
        assert_eq!(strs(&node.default_choice()), ["music-shop"]);

        let none = node.select(&[]).unwrap();
        assert_eq!(strs(none.packages()), ["music-player", "shared-tool"]);
        assert_eq!(strs(none.services()), ["music-player", "pipewire"]);

        let both = node
            .select(&[pkg("music-share"), pkg("music-shop")])
            .unwrap();
        assert_eq!(
            strs(both.packages()),
            ["music-player", "music-share", "music-shop", "shared-tool"]
        );
        assert_eq!(
            strs(both.services()),
            ["music-player", "music-shop", "pipewire"]
        );
    }

    #[test]
    fn a_choice_the_profiles_do_not_offer_is_refused() {
        let node = merge(vec![profile("music", MUSIC)], &Reserved::default()).unwrap();
        assert_eq!(node.select(&[pkg("vim")]), Err(NotOffered(pkg("vim"))));
        // A required package is not a choice either.
        assert_eq!(
            node.select(&[pkg("music-player")]),
            Err(NotOffered(pkg("music-player")))
        );
    }

    #[test]
    fn zero_profiles_are_refused() {
        assert_eq!(
            merge(vec![], &Reserved::default()),
            Err(MergeError::NoProfiles)
        );
    }

    #[test]
    fn a_user_the_caller_reserves_is_refused() {
        let admin = UserName::new("admin").unwrap();
        let other = "packages = []\n[[user]]\nname = \"admin\"\nshell = \"/bin/sh\"";
        let reserved = Reserved {
            users: vec![admin.clone()],
            ..Reserved::default()
        };
        assert_eq!(
            merge(
                vec![profile("music", MUSIC), profile("other", other)],
                &reserved
            ),
            Err(MergeError::ReservedUser {
                user: admin.clone(),
                profile: name("other"),
            })
        );
        assert!(merge(vec![profile("music", MUSIC)], &reserved).is_ok());
        assert_eq!(
            MergeError::ReservedUser {
                user: UserName::new("admin").unwrap(),
                profile: name("other"),
            }
            .to_string(),
            "node profile other declares the user admin, which the provisioning creates itself"
        );
    }

    #[test]
    fn one_profile_twice_is_refused() {
        assert_eq!(
            merge(
                vec![profile("music", MUSIC), profile("music", MUSIC)],
                &Reserved::default()
            ),
            Err(MergeError::DuplicateProfile(name("music")))
        );
    }

    #[test]
    fn one_user_with_other_groups_is_refused() {
        let other = "packages = []\n[[user]]\nname = \"music\"\ngroups = [\"audio\"]\nshell = \"/bin/bash\"";
        assert_eq!(
            merge(
                vec![profile("music", MUSIC), profile("other", other)],
                &Reserved::default()
            ),
            Err(MergeError::UserConflict {
                user: UserName::new("music").unwrap(),
                first: name("music"),
                second: name("other"),
            })
        );
    }

    #[test]
    fn one_user_with_another_shell_is_refused() {
        let other = "packages = []\n[[user]]\nname = \"music\"\ngroups = [\"audio\", \"video\"]\nshell = \"/bin/sh\"";
        assert!(matches!(
            merge(
                vec![profile("music", MUSIC), profile("other", other)],
                &Reserved::default()
            ),
            Err(MergeError::UserConflict { .. })
        ));
    }

    #[test]
    fn a_package_required_in_one_profile_and_optional_in_another_is_refused() {
        let other = "packages = [\"music-shop\"]";
        assert_eq!(
            merge(
                vec![profile("music", MUSIC), profile("other", other)],
                &Reserved::default()
            ),
            Err(MergeError::RequiredAndOptional {
                package: pkg("music-shop"),
                required_in: name("other"),
                optional_in: name("music"),
            })
        );
        // Within one profile too.
        let both = "packages = [\"a\"]\n[[optional_package]]\nname = \"a\"";
        assert!(matches!(
            merge(vec![profile("both", both)], &Reserved::default()),
            Err(MergeError::RequiredAndOptional { .. })
        ));
    }

    #[test]
    fn an_optional_package_declared_differently_is_refused() {
        let unchecked = "packages = []\n[[optional_package]]\nname = \"music-shop\"\nservices = [\"music-shop\"]";
        assert_eq!(
            merge(
                vec![profile("music", MUSIC), profile("other", unchecked)],
                &Reserved::default()
            ),
            Err(MergeError::OptionalConflict {
                package: pkg("music-shop"),
                first: name("music"),
                second: name("other"),
            })
        );
        let same = "packages = []\n[[optional_package]]\nname = \"music-shop\"\nchecked = true\nservices = [\"music-shop\"]";
        assert!(merge(
            vec![profile("music", MUSIC), profile("other", same)],
            &Reserved::default()
        )
        .is_ok());
    }

    #[test]
    fn errors_name_what_conflicts() {
        let err = MergeError::UserConflict {
            user: UserName::new("music").unwrap(),
            first: name("a"),
            second: name("b"),
        };
        assert_eq!(
            err.to_string(),
            "user music is declared differently by node profiles a and b (groups or shell)"
        );
        assert_eq!(
            InvalidName {
                kind: "package name",
                value: "a b".into(),
                rule: "x"
            }
            .to_string(),
            "invalid package name \"a b\": x"
        );
    }

    // ── data partitions ──────────────────────────────────────────────────────

    fn label(s: &str) -> PartitionLabel {
        PartitionLabel::new(s).expect("label")
    }

    fn part(l: &str, mount: &str, size: DataSize) -> DataPartition {
        DataPartition {
            label: label(l),
            mount: MountPath::new(mount).expect("mount"),
            size,
        }
    }

    fn with_partitions(text: &str) -> String {
        format!("packages = []\n{text}")
    }

    #[test]
    fn partitions_parse_into_label_mount_and_size() {
        let p = profile("music", MUSIC);
        assert_eq!(
            p.partitions,
            [
                part("library", "/library", DataSize::Rest { min_gb: 100 }),
                part("tags", "/tags", DataSize::Fixed { gb: 2 }),
            ]
        );
        assert!(p.partitions[0].is_rest() && !p.partitions[1].is_rest());
        assert!(profile("tiny", "packages = []").partitions.is_empty());
    }

    #[test]
    fn a_partition_has_exactly_one_size() {
        for (text, wanted) in [
            (
                "[[partition]]\nlabel = \"a\"\nmount = \"/a\"",
                "partition a: no size, give fixed_gb or rest",
            ),
            (
                "[[partition]]\nlabel = \"a\"\nmount = \"/a\"\nfixed_gb = 1\nrest = { min_gb = 1 }",
                "partition a: give either fixed_gb or rest, not both",
            ),
            (
                "[[partition]]\nlabel = \"a\"\nmount = \"/a\"\nfixed_gb = 0",
                "partition a: fixed_gb must be at least 1",
            ),
        ] {
            let err = Profile::parse(name("p"), &with_partitions(text)).unwrap_err();
            assert!(err.message.contains(wanted), "{text}: {err}");
        }
        // The rest partition names its minimum.
        let err = Profile::parse(
            name("p"),
            &with_partitions("[[partition]]\nlabel = \"a\"\nmount = \"/a\"\nrest = {}"),
        )
        .unwrap_err();
        assert!(err.message.contains("min_gb"), "{err}");
    }

    #[test]
    fn invalid_partition_labels_and_mounts_are_refused_at_parse() {
        for (l, mount) in [
            ("Music", "/music"),
            ("1music", "/music"),
            ("music_lib", "/music"),
            ("a-label-of-17-chr", "/music"),
            ("music", "music"),
            ("music", "/"),
            ("music", "/music/flac"),
            ("music", "/Music"),
            ("music", "/../music"),
            ("music", "/var"),
            ("music", "/boot"),
            ("music", "/usr"),
            ("music", "/etc"),
            ("music", "/home"),
        ] {
            let text = format!("[[partition]]\nlabel = \"{l}\"\nmount = \"{mount}\"\nfixed_gb = 1");
            assert!(
                Profile::parse(name("p"), &with_partitions(&text)).is_err(),
                "{l} {mount}"
            );
        }
        assert!(PartitionLabel::new("a-label-of-16-ch").is_ok());
        assert!(MountPath::new("/srv-recordings").is_ok());
        // A nofail data mount over /home could hide admin's ssh keys.
        assert!(MountPath::new("/home").is_err());
    }

    #[test]
    fn partitions_are_joined_fixed_ones_first_by_profile_then_the_rest() {
        let node = merge(
            vec![profile("music", MUSIC), profile("home", HOME)],
            &Reserved::default(),
        )
        .expect("merge");
        let wanted = [
            part("recordings", "/srv-recordings", DataSize::Fixed { gb: 4 }),
            part("tags", "/tags", DataSize::Fixed { gb: 2 }),
            part("library", "/library", DataSize::Rest { min_gb: 100 }),
        ];
        assert_eq!(node.partitions(), wanted);
        assert_eq!(node.select(&[]).unwrap().partitions(), wanted);
    }

    #[test]
    fn one_partition_label_twice_is_refused() {
        let other =
            with_partitions("[[partition]]\nlabel = \"tags\"\nmount = \"/other\"\nfixed_gb = 1");
        assert_eq!(
            merge(
                vec![profile("music", MUSIC), profile("other", &other)],
                &Reserved::default()
            ),
            Err(MergeError::LabelTwice {
                label: label("tags"),
                first: name("music"),
                second: name("other"),
            })
        );
        // Within one profile too.
        let twice = with_partitions(
            "[[partition]]\nlabel = \"a\"\nmount = \"/a\"\nfixed_gb = 1\n\
             [[partition]]\nlabel = \"a\"\nmount = \"/b\"\nfixed_gb = 1",
        );
        assert_eq!(
            merge(vec![profile("p", &twice)], &Reserved::default()),
            Err(MergeError::LabelTwice {
                label: label("a"),
                first: name("p"),
                second: name("p"),
            })
        );
    }

    #[test]
    fn one_mount_twice_is_refused() {
        let other =
            with_partitions("[[partition]]\nlabel = \"other\"\nmount = \"/library\"\nfixed_gb = 1");
        assert_eq!(
            merge(
                vec![profile("music", MUSIC), profile("other", &other)],
                &Reserved::default()
            ),
            Err(MergeError::MountTwice {
                mount: MountPath::new("/library").unwrap(),
                first: name("music"),
                second: name("other"),
            })
        );
    }

    #[test]
    fn two_rest_partitions_are_refused() {
        let other = with_partitions(
            "[[partition]]\nlabel = \"films\"\nmount = \"/films\"\nrest = { min_gb = 1 }",
        );
        let err = merge(
            vec![profile("music", MUSIC), profile("other", &other)],
            &Reserved::default(),
        )
        .unwrap_err();
        assert_eq!(
            err,
            MergeError::TwoRest {
                first_label: label("library"),
                first: name("music"),
                second_label: label("films"),
                second: name("other"),
            }
        );
        assert_eq!(
            err.to_string(),
            "partitions library (node profile music) and films (node profile other) both take \
             the rest of the disk; only one may"
        );
    }

    #[test]
    fn a_partition_label_the_caller_reserves_is_refused() {
        let reserved = Reserved {
            labels: vec![label("root"), label("var")],
            ..Reserved::default()
        };
        let other =
            with_partitions("[[partition]]\nlabel = \"var\"\nmount = \"/data\"\nfixed_gb = 1");
        assert_eq!(
            merge(vec![profile("other", &other)], &reserved),
            Err(MergeError::ReservedLabel {
                label: label("var"),
                profile: name("other"),
            })
        );
        assert!(merge(vec![profile("music", MUSIC)], &reserved).is_ok());
    }
}
