//! The config this service owns (ADR-038 §6.5): what it describes, how it
//! validates and stores a `SetConfig`, and what `GetConfig` says about it.
//!
//! Reading, validating and writing the files is `bandcamp_api::config`, shared
//! with the console until the console stops handling the config.

use bandcamp_api::config::{BandcampUsername, UsernameError};
use bandcamp_api::{CookieError, ValidCookies};
use source_protocol::{
    Capability, ConfigField, ConfigFieldKind, ConfigFieldState, ConfigKey, ConfigPage, ConfigValue,
    LayerName, SourceConfig, SourceDescription, SourceError, SourceName, DESCRIBE_PROTO,
    MAX_CONFIG_VALUE_BYTES,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use thiserror::Error;

/// Key of the username field.
const FIELD_USERNAME: &str = "username";

/// Key of the cookies field.
const FIELD_COOKIES: &str = "cookies";

fn key(name: &str) -> ConfigKey {
    ConfigKey::new(name).expect("the config keys of this service are valid")
}

/// The form the console shows for this service: what it needs to be configured.
fn config_page() -> ConfigPage {
    ConfigPage {
        title: "Bandcamp".to_string(),
        fields: vec![
            ConfigField {
                key: key(FIELD_USERNAME),
                label: "Bandcamp username".to_string(),
                kind: ConfigFieldKind::Text,
                required: true,
            },
            ConfigField {
                key: key(FIELD_COOKIES),
                label: "Cookie file".to_string(),
                kind: ConfigFieldKind::File,
                required: true,
            },
        ],
    }
}

/// What this service answers to `Describe`.
pub fn description() -> SourceDescription {
    SourceDescription {
        name: SourceName::new("bandcamp").expect("bandcamp is a valid source name"),
        version: env!("CARGO_PKG_VERSION").to_string(),
        proto: DESCRIBE_PROTO,
        capabilities: BTreeSet::from([
            Capability::Purchases,
            Capability::PlaylistImport,
            Capability::PlaylistSync,
            Capability::Config,
        ]),
        writes: BTreeSet::from([LayerName::Library]),
        config: Some(config_page()),
    }
}

/// Why a `SetConfig` was refused.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("unknown config key {0}")]
    UnknownKey(ConfigKey),
    #[error("{key} must be {expected}")]
    WrongKind {
        key: ConfigKey,
        expected: &'static str,
    },
    #[error("{key} is too large: {len} bytes, at most {MAX_CONFIG_VALUE_BYTES}")]
    TooLarge { key: ConfigKey, len: usize },
    #[error("{0}")]
    Username(#[from] UsernameError),
    /// Never quotes the cookie content (see `CookieError`).
    #[error("{0}")]
    Cookies(#[from] CookieError),
    /// The path stays on the server: it is logged where the write failed, not
    /// sent to the requester.
    #[error("could not save {what}: {source}")]
    Write {
        what: &'static str,
        source: std::io::Error,
    },
}

impl From<ConfigError> for SourceError {
    /// A value the requester got wrong is `InvalidRequest`; a disk that will
    /// not take the write is `Internal`.
    fn from(e: ConfigError) -> Self {
        let message = e.to_string();
        match e {
            ConfigError::Write { .. } => SourceError::Internal { message },
            _ => SourceError::InvalidRequest { message },
        }
    }
}

/// A `SetConfig` that passed validation: nothing in it can fail to parse.
/// `Debug` is derived: `ValidCookies` redacts its own, so no value is shown.
#[derive(Debug)]
struct Validated {
    username: Option<BandcampUsername>,
    cookies: Option<ValidCookies>,
}

/// Check every value before anything is written.
fn validate(values: &BTreeMap<ConfigKey, ConfigValue>) -> Result<Validated, ConfigError> {
    let mut validated = Validated {
        username: None,
        cookies: None,
    };
    for (k, value) in values {
        match (k.as_str(), value) {
            (FIELD_USERNAME, ConfigValue::Text(text)) => {
                check_size(k, text.len())?;
                validated.username = Some(text.trim().parse()?);
            }
            (FIELD_COOKIES, ConfigValue::File(bytes)) => {
                check_size(k, bytes.len())?;
                validated.cookies = Some(ValidCookies::parse(bytes)?);
            }
            (FIELD_USERNAME, _) => {
                return Err(ConfigError::WrongKind {
                    key: k.clone(),
                    expected: "text",
                })
            }
            (FIELD_COOKIES, _) => {
                return Err(ConfigError::WrongKind {
                    key: k.clone(),
                    expected: "a file",
                })
            }
            _ => return Err(ConfigError::UnknownKey(k.clone())),
        }
    }
    Ok(validated)
}

fn check_size(key: &ConfigKey, len: usize) -> Result<(), ConfigError> {
    if len > MAX_CONFIG_VALUE_BYTES {
        return Err(ConfigError::TooLarge {
            key: key.clone(),
            len,
        });
    }
    Ok(())
}

/// Where the config lives on disk.
#[derive(Debug, Clone)]
pub struct ConfigFiles {
    /// The shell-style conf with the username.
    pub conf: PathBuf,
    /// The cookie file.
    pub cookies: PathBuf,
}

impl ConfigFiles {
    /// Validate `values`, then store them. Values not in the request stay as
    /// they are. Returns the new username if the request carried one.
    ///
    /// Nothing is written when any value is invalid. Each file is replaced
    /// atomically. Not atomic across keys: if a write fails after the cookies
    /// are saved, the username stays as it was; that is reported as `Internal`.
    /// `SetConfig` is idempotent, so callers retry. Blocks on disk I/O.
    pub fn apply(
        &self,
        values: &BTreeMap<ConfigKey, ConfigValue>,
    ) -> Result<Option<BandcampUsername>, ConfigError> {
        let validated = validate(values)?;
        if let Some(cookies) = &validated.cookies {
            bandcamp_api::config::save_cookies(&self.cookies, cookies)
                .map_err(|source| write_failed("cookies", &self.cookies, source))?;
        }
        if let Some(username) = &validated.username {
            bandcamp_api::config::save_conf(&self.conf, username)
                .map_err(|source| write_failed("username", &self.conf, source))?;
        }
        Ok(validated.username)
    }

    /// What `GetConfig` says: the username as text, the cookies as set or not.
    /// The cookie bytes are never part of the answer.
    pub fn current(&self, username: Option<&BandcampUsername>) -> SourceConfig {
        let username = username.map_or(ConfigFieldState::Unset, |u| {
            ConfigFieldState::Text(u.to_string())
        });
        let cookies = if bandcamp_api::config::cookies_valid(&self.cookies) {
            ConfigFieldState::Set
        } else {
            ConfigFieldState::Unset
        };
        SourceConfig {
            values: BTreeMap::from([
                (key(FIELD_USERNAME), username),
                (key(FIELD_COOKIES), cookies),
            ]),
        }
    }
}

/// A failed write, logged with its path (which is not sent to the requester).
fn write_failed(what: &'static str, path: &std::path::Path, source: std::io::Error) -> ConfigError {
    tracing::error!(path = %path.display(), error = %source, "Could not save the Bandcamp {what}");
    ConfigError::Write { what, source }
}

/// The keys of a `SetConfig`, for logging: the values are never logged.
pub fn config_keys(values: &BTreeMap<ConfigKey, ConfigValue>) -> Vec<&str> {
    values.keys().map(ConfigKey::as_str).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bandcamp_api::config::CONF_FILE_MODE;
    use pretty_assertions::assert_eq;
    use std::os::unix::fs::PermissionsExt;

    /// What cookies are saved with: owner read/write only.
    const COOKIES_FILE_MODE: u32 = 0o600;

    const VALID_COOKIES: &str =
        r#"[{"name":"identity","value":"abc123","domain":".bandcamp.com"}]"#;

    const NO_IDENTITY: &str = r#"[{"name":"js_id","value":"v","domain":".bandcamp.com"}]"#;

    #[test]
    fn a_disk_that_refuses_the_write_is_an_internal_error_without_the_path() {
        let refused = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let err = write_failed(
            "cookies",
            std::path::Path::new("/secret/place/cookies.json"),
            refused,
        );
        assert!(matches!(
            err,
            ConfigError::Write {
                what: "cookies",
                ..
            }
        ));
        let SourceError::Internal { message } = SourceError::from(err) else {
            panic!("expected Internal");
        };
        assert!(message.contains("cookies"), "{message}");
        assert!(!message.contains("/secret/place"), "{message}");
    }

    #[test]
    fn identity_less_cookies_are_rejected_and_the_files_stay_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let files = files(dir.path());
        files
            .apply(&values([
                username("before"),
                cookies(VALID_COOKIES.as_bytes()),
            ]))
            .unwrap();
        let conf_before = std::fs::read(&files.conf).unwrap();
        let cookies_before = std::fs::read(&files.cookies).unwrap();

        let err = files
            .apply(&values([
                username("after"),
                cookies(NO_IDENTITY.as_bytes()),
            ]))
            .unwrap_err();

        let SourceError::InvalidRequest { message } = SourceError::from(err) else {
            panic!("expected InvalidRequest");
        };
        assert!(message.contains("identity"), "{message}");
        assert_eq!(std::fs::read(&files.conf).unwrap(), conf_before);
        assert_eq!(std::fs::read(&files.cookies).unwrap(), cookies_before);
    }

    #[test]
    fn get_config_reports_an_identity_less_file_as_unset() {
        let dir = tempfile::tempdir().unwrap();
        let files = files(dir.path());
        std::fs::write(&files.cookies, NO_IDENTITY).unwrap();

        let config = files.current(None);

        assert_eq!(
            config.values.get(&key(FIELD_COOKIES)),
            Some(&ConfigFieldState::Unset)
        );
    }

    fn files(dir: &std::path::Path) -> ConfigFiles {
        ConfigFiles {
            conf: dir.join("bandcamp.conf"),
            cookies: dir.join("bandcamp-cookies.json"),
        }
    }

    fn values(
        entries: impl IntoIterator<Item = (&'static str, ConfigValue)>,
    ) -> BTreeMap<ConfigKey, ConfigValue> {
        entries.into_iter().map(|(k, v)| (key(k), v)).collect()
    }

    fn username(name: &str) -> (&'static str, ConfigValue) {
        (FIELD_USERNAME, ConfigValue::Text(name.to_string()))
    }

    fn cookies(content: &[u8]) -> (&'static str, ConfigValue) {
        (FIELD_COOKIES, ConfigValue::File(content.to_vec()))
    }

    fn name(s: &str) -> BandcampUsername {
        s.parse().unwrap()
    }

    fn mode_of(path: &std::path::Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn description_names_the_service_and_its_capabilities() {
        let d = description();
        assert_eq!(d.name.as_str(), "bandcamp");
        assert_eq!(d.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(d.proto, DESCRIBE_PROTO);
        assert_eq!(d.writes, BTreeSet::from([LayerName::Library]));
        assert_eq!(
            d.capabilities,
            BTreeSet::from([
                Capability::Purchases,
                Capability::PlaylistImport,
                Capability::PlaylistSync,
                Capability::Config,
            ])
        );
    }

    #[test]
    fn description_config_page_has_username_text_and_cookies_file() {
        let page = description().config.expect("a config page");
        let fields: Vec<_> = page
            .fields
            .iter()
            .map(|f| (f.key.as_str(), f.kind, f.required))
            .collect();
        assert_eq!(
            fields,
            vec![
                ("username", ConfigFieldKind::Text, true),
                ("cookies", ConfigFieldKind::File, true),
            ]
        );
    }

    #[test]
    fn get_config_shows_username_and_never_the_cookies() {
        let dir = tempfile::tempdir().unwrap();
        let files = files(dir.path());
        files
            .apply(&values([
                username("johlyroger"),
                cookies(VALID_COOKIES.as_bytes()),
            ]))
            .unwrap();

        let config = files.current(Some(&name("johlyroger")));

        assert_eq!(
            config.values.get(&key(FIELD_USERNAME)),
            Some(&ConfigFieldState::Text("johlyroger".to_string()))
        );
        assert_eq!(
            config.values.get(&key(FIELD_COOKIES)),
            Some(&ConfigFieldState::Set)
        );
        let wire = serde_json::to_string(&config).unwrap();
        assert!(!wire.contains("abc123"), "cookie content leaked: {wire}");
    }

    #[test]
    fn get_config_without_files_is_unset() {
        let dir = tempfile::tempdir().unwrap();
        let config = files(dir.path()).current(None);
        assert_eq!(
            config.values.get(&key(FIELD_USERNAME)),
            Some(&ConfigFieldState::Unset)
        );
        assert_eq!(
            config.values.get(&key(FIELD_COOKIES)),
            Some(&ConfigFieldState::Unset)
        );
    }

    #[test]
    fn bad_username_is_rejected_and_the_files_stay_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let files = files(dir.path());
        files
            .apply(&values([
                username("before"),
                cookies(VALID_COOKIES.as_bytes()),
            ]))
            .unwrap();
        let conf_before = std::fs::read(&files.conf).unwrap();
        let cookies_before = std::fs::read(&files.cookies).unwrap();

        // Valid new cookies with a bad username: nothing may be written.
        let new_cookies = VALID_COOKIES.replace("abc123", "other");
        let err = files
            .apply(&values([
                username("bad;name"),
                cookies(new_cookies.as_bytes()),
            ]))
            .unwrap_err();

        assert!(matches!(err, ConfigError::Username(_)), "got {err:?}");
        assert_eq!(std::fs::read(&files.conf).unwrap(), conf_before);
        assert_eq!(std::fs::read(&files.cookies).unwrap(), cookies_before);
    }

    #[test]
    fn rejected_values_are_invalid_requests() {
        let dir = tempfile::tempdir().unwrap();
        let files = files(dir.path());
        let other_domain = r#"[{"name":"identity","value":"x","domain":".example.com"}]"#;
        let rejected = [
            values([username("")]),
            values([cookies(b"   ")]),
            values([cookies(b"not json at all")]),
            values([cookies(&[0xff, 0xfe])]),
            // No cookies at all, and no Bandcamp cookie in the export: the
            // service could not load either, so SetConfig must refuse them.
            values([cookies(b"[]")]),
            values([cookies(other_domain.as_bytes())]),
            // Bandcamp cookies, but not the login: every request would fail.
            values([cookies(NO_IDENTITY.as_bytes())]),
            values([(FIELD_USERNAME, ConfigValue::Secret("x".to_string()))]),
            values([(FIELD_COOKIES, ConfigValue::Text("x".to_string()))]),
            values([("other", ConfigValue::Text("x".to_string()))]),
        ];
        for request in rejected {
            let err = files.apply(&request).unwrap_err();
            assert!(
                matches!(SourceError::from(err), SourceError::InvalidRequest { .. }),
                "{request:?}"
            );
        }
        assert!(!files.conf.exists());
        assert!(!files.cookies.exists());
    }

    /// serde_json quotes what it cannot parse; that must not reach the wire.
    #[test]
    fn a_cookie_parse_error_does_not_quote_the_cookies() {
        let dir = tempfile::tempdir().unwrap();
        let bad = br#"[{"name":"identity","value":"v","domain":".bandcamp.com","secure":"s3cr3t-value"}]"#;
        let err = files(dir.path())
            .apply(&values([cookies(bad)]))
            .unwrap_err();
        let SourceError::InvalidRequest { message } = SourceError::from(err) else {
            panic!("expected InvalidRequest");
        };
        assert!(!message.contains("s3cr3t"), "leaked: {message}");
    }

    #[test]
    fn a_value_over_the_cap_is_rejected_and_one_at_the_cap_is_not_a_size_error() {
        let dir = tempfile::tempdir().unwrap();
        let files = files(dir.path());

        let over = vec![b' '; MAX_CONFIG_VALUE_BYTES + 1];
        let err = files.apply(&values([cookies(&over)])).unwrap_err();
        assert!(matches!(err, ConfigError::TooLarge { .. }), "got {err:?}");

        // At the cap the size check passes; blanks fail later, as empty.
        let at_cap = vec![b' '; MAX_CONFIG_VALUE_BYTES];
        let err = files.apply(&values([cookies(&at_cap)])).unwrap_err();
        assert!(
            matches!(err, ConfigError::Cookies(CookieError::Empty)),
            "got {err:?}"
        );

        let long_name = "a".repeat(MAX_CONFIG_VALUE_BYTES + 1);
        let err = files.apply(&values([username(&long_name)])).unwrap_err();
        assert!(matches!(err, ConfigError::TooLarge { .. }), "got {err:?}");
        assert!(!files.cookies.exists());
    }

    /// Keys missing from the request stay as they are.
    #[test]
    fn cookies_only_set_config_keeps_the_username() {
        let dir = tempfile::tempdir().unwrap();
        let files = files(dir.path());
        files.apply(&values([username("johlyroger")])).unwrap();

        let applied = files
            .apply(&values([cookies(VALID_COOKIES.as_bytes())]))
            .unwrap();

        assert_eq!(applied, None);
        assert_eq!(
            bandcamp_api::config::read_username(&files.conf),
            Some(name("johlyroger"))
        );
    }

    #[test]
    fn apply_writes_atomically_with_the_right_modes() {
        let dir = tempfile::tempdir().unwrap();
        let files = ConfigFiles {
            conf: dir.path().join("etc").join("bandcamp.conf"),
            cookies: dir.path().join("etc").join("bandcamp-cookies.json"),
        };
        std::fs::create_dir_all(files.conf.parent().unwrap()).unwrap();
        // A read-only file is replaced by rename, not truncated in place.
        std::fs::write(&files.conf, "MDMA_BANDCAMP_USERNAME=\"old\"\n").unwrap();
        std::fs::set_permissions(&files.conf, std::fs::Permissions::from_mode(0o444)).unwrap();

        let applied = files
            .apply(&values([
                username("johlyroger"),
                cookies(VALID_COOKIES.as_bytes()),
            ]))
            .unwrap();

        assert_eq!(applied, Some(name("johlyroger")));
        assert_eq!(
            std::fs::read_to_string(&files.conf).unwrap(),
            "MDMA_BANDCAMP_USERNAME=\"johlyroger\"\n"
        );
        assert_eq!(
            std::fs::read(&files.cookies).unwrap(),
            VALID_COOKIES.as_bytes()
        );
        assert_eq!(mode_of(&files.conf), CONF_FILE_MODE);
        assert_eq!(mode_of(&files.cookies), COOKIES_FILE_MODE);
        // No temp files are left beside them.
        let names: BTreeSet<_> = std::fs::read_dir(files.conf.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            BTreeSet::from([
                "bandcamp.conf".to_string(),
                "bandcamp-cookies.json".to_string()
            ])
        );
    }

    #[test]
    fn debug_of_a_validated_set_config_shows_no_cookie_value() {
        let request = values([cookies(
            VALID_COOKIES.replace("abc123", "s3cr3t-value").as_bytes(),
        )]);
        let shown = format!("{:?}", validate(&request).unwrap());
        assert!(!shown.contains("s3cr3t"), "leaked: {shown}");
    }

    #[test]
    fn config_keys_lists_keys_and_no_values() {
        let request = values([username("johlyroger"), cookies(VALID_COOKIES.as_bytes())]);
        assert_eq!(config_keys(&request), vec!["cookies", "username"]);
    }
}
