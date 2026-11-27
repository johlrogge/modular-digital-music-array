//! The Bandcamp account config on disk: the username in the shell-style conf
//! file and the cookie file.
//!
//! The one implementation of reading, validating and writing them. The
//! Bandcamp service owns the config (ADR-038 §6.5); the console reaches the
//! same functions until it stops handling the config itself.

use crate::ValidCookies;
use std::path::Path;
use std::str::FromStr;

/// Mode for `bandcamp.conf`: world-readable (the Bandcamp service reads it).
pub const CONF_FILE_MODE: u32 = 0o644;

/// Name of the shell variable that holds the username in the conf file.
const CONF_USERNAME_VAR: &str = "MDMA_BANDCAMP_USERNAME";

/// Why a Bandcamp username was rejected.
#[derive(Debug, PartialEq, Eq)]
pub enum UsernameError {
    Empty,
    InvalidChars,
}

impl std::fmt::Display for UsernameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => f.write_str("Username is required"),
            Self::InvalidChars => {
                f.write_str("Username may only contain letters, numbers, hyphens, and underscores")
            }
        }
    }
}

impl std::error::Error for UsernameError {}

/// A non-empty Bandcamp username restricted to `[A-Za-z0-9_-]`, safe to embed
/// in the shell-style conf file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BandcampUsername(String);

impl BandcampUsername {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for BandcampUsername {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for BandcampUsername {
    type Err = UsernameError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.is_empty() {
            return Err(UsernameError::Empty);
        }
        if !s
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(UsernameError::InvalidChars);
        }
        Ok(Self(s.to_string()))
    }
}

/// Read the username from the conf file (format: `MDMA_BANDCAMP_USERNAME="value"`).
///
/// `None` when the file is missing or unreadable, has no username line, or the
/// username is empty (as in the example conf). A value that is not a valid
/// username is logged and counts as absent.
pub fn read_username(conf_path: &Path) -> Option<BandcampUsername> {
    let value = std::fs::read_to_string(conf_path)
        .ok()?
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix(CONF_USERNAME_VAR)?
                .strip_prefix('=')
                .map(|value| value.trim_matches('"').to_string())
        })?;
    match value.parse() {
        Ok(username) => Some(username),
        Err(UsernameError::Empty) => None,
        Err(e) => {
            tracing::warn!(path = %conf_path.display(), error = %e, "Ignoring invalid username in the Bandcamp conf");
            None
        }
    }
}

/// Whether the file at `cookies_path` is readable and holds valid cookies.
pub fn cookies_valid(cookies_path: &Path) -> bool {
    std::fs::read(cookies_path)
        .map(|bytes| ValidCookies::parse(&bytes).is_ok())
        .unwrap_or(false)
}

/// Persist the username to the conf file.
///
/// Atomic: temp file + rename in the same directory (see `private_file`), so
/// only directory write permission is needed, not write access to an existing,
/// differently-owned file (#136). Creates the parent directory.
pub fn save_conf(path: &Path, username: &BandcampUsername) -> std::io::Result<()> {
    let conf_content = format!("{CONF_USERNAME_VAR}=\"{username}\"\n");
    create_parent(path)?;
    private_file::write_file_atomic(path, conf_content.as_bytes(), CONF_FILE_MODE)
}

/// Persist the cookie file, readable by its owner only. Atomic, like `save_conf`.
pub fn save_cookies(path: &Path, cookies: &ValidCookies) -> std::io::Result<()> {
    create_parent(path)?;
    private_file::write_private_file(path, cookies.as_bytes())
}

fn create_parent(path: &Path) -> std::io::Result<()> {
    match path.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => std::fs::create_dir_all(parent),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// What `write_private_file` gives: owner read/write only.
    const PRIVATE_MODE: u32 = 0o600;

    const COOKIES: &str = r#"[{"name":"identity","value":"abc123","domain":".bandcamp.com"}]"#;

    fn cookies(content: &str) -> ValidCookies {
        ValidCookies::parse(content.as_bytes()).unwrap()
    }

    fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn name(s: &str) -> BandcampUsername {
        s.parse().unwrap()
    }

    #[test]
    fn read_username_parses_conf() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bandcamp.conf");
        std::fs::write(&path, "MDMA_BANDCAMP_USERNAME=\"testuser\"\n").unwrap();
        assert_eq!(read_username(&path), Some(name("testuser")));
    }

    #[test]
    fn read_username_missing_file_is_none() {
        assert_eq!(read_username(Path::new("/nonexistent/bandcamp.conf")), None);
    }

    /// The example conf ships an empty username: that is not configured.
    #[test]
    fn read_username_empty_value_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bandcamp.conf");
        std::fs::write(&path, "MDMA_BANDCAMP_USERNAME=\"\"\n").unwrap();
        assert_eq!(read_username(&path), None);
    }

    #[test]
    fn read_username_invalid_value_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bandcamp.conf");
        std::fs::write(&path, "MDMA_BANDCAMP_USERNAME=\"bad name;\"\n").unwrap();
        assert_eq!(read_username(&path), None);
    }

    #[test]
    fn cookies_valid_with_valid_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cookies.json");
        std::fs::write(&path, COOKIES).unwrap();
        assert!(cookies_valid(&path));
    }

    #[test]
    fn cookies_valid_with_missing_file() {
        assert!(!cookies_valid(Path::new("/nonexistent/cookies.json")));
    }

    #[test]
    fn cookies_valid_rejects_an_empty_cookie_list() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cookies.json");
        std::fs::write(&path, "[]").unwrap();
        assert!(!cookies_valid(&path));
    }

    #[test]
    fn save_cookies_creates_owner_only_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("cookies.json");
        save_cookies(&path, &cookies(COOKIES)).unwrap();
        assert_eq!(mode_of(&path), PRIVATE_MODE);
        assert_eq!(std::fs::read(&path).unwrap(), COOKIES.as_bytes());
    }

    #[test]
    fn save_cookies_overwrite_tightens_existing_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cookies.json");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(CONF_FILE_MODE)).unwrap();
        save_cookies(&path, &cookies(COOKIES)).unwrap();
        assert_eq!(mode_of(&path), PRIVATE_MODE);
        assert_eq!(std::fs::read(&path).unwrap(), COOKIES.as_bytes());
    }

    /// #136: the conf is root-owned and not writable by the console user; it must
    /// be replaced via temp+rename (directory permission only), not truncated in place.
    /// Only reproduces #136 when run as non-root (root ignores the 0o444 mode).
    #[test]
    fn save_conf_replaces_read_only_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bandcamp.conf");
        std::fs::write(&path, "MDMA_BANDCAMP_USERNAME=\"\"\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();

        save_conf(&path, &name("johlyroger")).unwrap();

        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "MDMA_BANDCAMP_USERNAME=\"johlyroger\"\n"
        );
        assert_eq!(mode_of(&path), CONF_FILE_MODE);
    }

    #[test]
    fn saved_conf_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bandcamp.conf");
        save_conf(&path, &name("john-doe")).unwrap();
        assert_eq!(read_username(&path), Some(name("john-doe")));
    }

    #[test]
    fn username_valid_alphanumeric_hyphen_underscore() {
        for ok in ["johlyroger", "john-doe", "john_doe", "User123", "a-b_c-1"] {
            assert!(ok.parse::<BandcampUsername>().is_ok(), "{ok}");
        }
    }

    #[test]
    fn username_rejects_shell_metacharacters() {
        // Each of these would allow shell injection if embedded in the conf file
        let bad_inputs = [
            "user;rm -rf /",
            "user$(whoami)",
            "user`id`",
            "user|cat /etc/passwd",
            "user&&evil",
            "user\nMDMA_OTHER=injected",
            "user\"extra",
            "user'quoted",
            "user space",
            "user!bang",
        ];
        for bad in &bad_inputs {
            assert!(
                bad.parse::<BandcampUsername>().is_err(),
                "Expected '{bad}' to be rejected"
            );
        }
    }

    #[test]
    fn username_rejects_empty_string() {
        assert_eq!("".parse::<BandcampUsername>(), Err(UsernameError::Empty));
    }
}
