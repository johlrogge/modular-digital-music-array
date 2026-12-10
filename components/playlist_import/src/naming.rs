//! Playlist names derived from user input or a source playlist.

use library_ipc_client::{PlaylistName, PlaylistNameError};
use std::str::FromStr;

/// Sanitise a free-form name into a playlist name: every character outside
/// `[a-zA-Z0-9_-]` becomes `-`, then leading/trailing `-` are trimmed.
/// The result may be empty; callers decide how to handle that.
pub fn sanitize_playlist_name(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

/// Last non-empty path segment of a URL, or the input itself when it is a slug.
///
/// Deliberately duplicates `bandcamp_api::slug_from_url`: this component is
/// source-agnostic and must not depend on a source-specific crate.
pub fn slug_from_playlist_arg(arg: &str) -> &str {
    arg.split(['?', '#'])
        .next()
        .unwrap_or(arg)
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(arg)
}

/// Default MDMA playlist name: sanitised title, else sanitised slug.
pub fn default_import_name(title: &str, slug_or_url: &str) -> String {
    let from_title = sanitize_playlist_name(title);
    if from_title.is_empty() {
        sanitize_playlist_name(slug_from_playlist_arg(slug_or_url))
    } else {
        from_title
    }
}

/// Why `PlaylistName` refused a name, as a phrase.
pub fn playlist_name_reason(error: &PlaylistNameError) -> &'static str {
    match error {
        PlaylistNameError::Empty => "playlist name cannot be empty",
        PlaylistNameError::InvalidCharacters { .. } => {
            "playlist name contains invalid characters (only a-z, A-Z, 0-9, _, - allowed)"
        }
    }
}

/// A playlist name for an imported playlist: sanitised on parse. Keeps the
/// raw text so commands can note when it was changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedPlaylistName {
    raw: String,
    name: PlaylistName,
}

impl SanitizedPlaylistName {
    /// Sanitise `raw` into a playlist name. The error is the reason only
    /// (callers add context), so argv and XML names share this one path.
    pub fn new(raw: &str) -> Result<Self, &'static str> {
        let sanitized = sanitize_playlist_name(raw);
        if sanitized.is_empty() {
            return Err("name sanitizes to empty");
        }
        let name = PlaylistName::new(&sanitized).map_err(|e| playlist_name_reason(&e))?;
        Ok(Self {
            raw: raw.to_string(),
            name,
        })
    }

    /// The sanitised name.
    pub fn name(&self) -> &PlaylistName {
        &self.name
    }

    /// A note for the user when sanitising changed the text.
    pub fn change_note(&self) -> Option<String> {
        (self.name.as_str() != self.raw).then(|| {
            format!(
                "Note: playlist name sanitized from '{}' to '{}'",
                self.raw,
                self.name.as_str()
            )
        })
    }
}

impl FromStr for SanitizedPlaylistName {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn sanitize_playlist_name_replaces_and_trims() {
        assert_eq!(sanitize_playlist_name("Friday Set #1!"), "Friday-Set--1");
        assert_eq!(sanitize_playlist_name("ok_name-2"), "ok_name-2");
        assert_eq!(sanitize_playlist_name("  --x--  "), "x");
    }

    #[test]
    fn sanitize_playlist_name_can_be_empty() {
        assert_eq!(sanitize_playlist_name("!!! ???"), "");
        assert_eq!(sanitize_playlist_name("åäö"), "");
    }

    #[test]
    fn default_import_name_prefers_title_then_slug() {
        assert_eq!(default_import_name("Friday Set", "friday"), "Friday-Set");
        assert_eq!(default_import_name("!!!", "my-slug"), "my-slug");
        assert_eq!(
            default_import_name("???", "https://bandcamp.com/u/x/playlists/cool-set/?a=1"),
            "cool-set"
        );
    }

    #[test]
    fn sanitized_name_keeps_raw_and_sanitized() {
        let arg: SanitizedPlaylistName = "Good Name".parse().unwrap();
        assert_eq!(arg.name().as_str(), sanitize_playlist_name("Good Name"));
        assert_eq!(
            arg.change_note().as_deref(),
            Some(
                format!(
                    "Note: playlist name sanitized from 'Good Name' to '{}'",
                    arg.name().as_str()
                )
                .as_str()
            )
        );
        let plain: SanitizedPlaylistName = "plain".parse().unwrap();
        assert_eq!(plain.name().as_str(), "plain");
        assert_eq!(plain.change_note(), None);
    }

    #[test]
    fn sanitized_name_rejects_empty_result() {
        assert_eq!(
            "".parse::<SanitizedPlaylistName>(),
            Err("name sanitizes to empty")
        );
        let all_bad = "///";
        if sanitize_playlist_name(all_bad).is_empty() {
            assert!(all_bad.parse::<SanitizedPlaylistName>().is_err());
        }
    }
}
