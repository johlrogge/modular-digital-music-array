//! Console-specific newtypes for security validation

use thiserror::Error;

/// Error when constructing a PackageName
#[derive(Debug, Error)]
#[error(
    "not an MDMA package name (beacon, or mdma- followed by lowercase letters, digits and hyphens)"
)]
pub struct PackageNameError;

/// Validated MDMA package name, exactly `^(beacon|mdma-[a-z0-9-]+)$`: the same rule as the
/// `mdma-pkg` helper's.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(transparent)]
pub struct PackageName(String);

impl PackageName {
    /// Create a new PackageName after validation.
    pub fn new(name: &str) -> Result<Self, PackageNameError> {
        let valid = name == "beacon"
            || name.strip_prefix("mdma-").is_some_and(|rest| {
                !rest.is_empty()
                    && rest
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            });
        if valid {
            Ok(Self(name.to_string()))
        } else {
            Err(PackageNameError)
        }
    }
}

impl std::fmt::Display for PackageName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case("mdma-library")]
    #[case("mdma-console")]
    #[case("mdma-909")]
    #[case("beacon")]
    fn package_name_valid(#[case] name: &str) {
        assert!(PackageName::new(name).is_ok());
    }

    #[rstest]
    #[case("vim")]
    #[case("nginx")]
    #[case("some-package")]
    #[case("")]
    fn package_name_rejects_non_mdma(#[case] name: &str) {
        assert!(PackageName::new(name).is_err());
    }

    #[rstest]
    #[case("mdma-library; rm -rf /")]
    #[case("mdma-library$(whoami)")]
    #[case("mdma-library`id`")]
    #[case("MDMA-x")]
    #[case("mdma-X")]
    #[case("mdma-")]
    #[case("beacon-x")]
    #[case("mdma-a/b")]
    #[case("mdma-a;id")]
    #[case("mdma-a\n")]
    fn package_name_rejects_what_the_helper_refuses(#[case] name: &str) {
        assert!(PackageName::new(name).is_err());
    }

    #[test]
    fn the_error_says_which_characters_are_allowed() {
        let said = PackageName::new("MDMA-x").unwrap_err().to_string();
        assert!(
            said.contains("lowercase letters, digits and hyphens"),
            "{said}"
        );
    }
}
