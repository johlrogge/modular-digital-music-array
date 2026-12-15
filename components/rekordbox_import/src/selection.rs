//! What a [`Selection`] picks out of a collection, and in which order (ADR-057 amendment
//! 2026-12-10, "Selection"). Pure: indices and ids in, indices and ids out.

use rekordbox_import_report::{Orphaned, PlaylistId, PlaylistSelection, Selection};
use rekordbox_xml::RekordboxPlaylist;
use std::collections::HashSet;

/// The indices of the selected playlists, in selection order: the fast lane first, then the
/// rest (`All`), or the chosen ones in the order given (`Only`). An id that is no playlist of
/// `playlists` is ignored, and a playlist is selected once. (Two playlists with one path, which
/// the same folder can hold, are both selected by that path.)
pub(crate) fn selected_playlists(
    selection: &PlaylistSelection,
    playlists: &[RekordboxPlaylist],
) -> Vec<usize> {
    let (first, rest): (&[PlaylistId], bool) = match selection {
        PlaylistSelection::All { first } => (first, true),
        PlaylistSelection::Only(ids) => (ids, false),
    };
    let everything = if rest { 0..playlists.len() } else { 0..0 };
    let mut seen = HashSet::new();
    first
        .iter()
        .flat_map(|id| {
            playlists
                .iter()
                .enumerate()
                .filter(move |(_, p)| p.path == id.0)
                .map(|(at, _)| at)
        })
        .chain(everything)
        .filter(|&at| seen.insert(at))
        .collect()
}

/// The rekordbox ids of the tracks to visit, in order, each once: the tracks of the selected
/// playlists in playlist order, then the chosen orphaned tracks (in no playlist at all) in
/// `collection` order. `collection` is every track id the import has, in collection order.
///
/// An excluded track (`Selection::exclude`) is never visited, orphan or in a playlist: no audio
/// is copied for it and no fact written.
pub(crate) fn visit_order(
    selection: &Selection,
    playlists: &[RekordboxPlaylist],
    collection: impl IntoIterator<Item = u32>,
) -> Vec<u32> {
    // an excluded track counts as seen already: it is never visited
    let mut seen: HashSet<u32> = selection.exclude.iter().copied().collect();
    let mut order = Vec::new();
    for at in selected_playlists(&selection.playlists, playlists) {
        for &id in &playlists[at].track_ids {
            if seen.insert(id) {
                order.push(id);
            }
        }
    }
    let only: Option<HashSet<u32>> = match &selection.orphaned {
        Orphaned::Only(ids) => Some(ids.iter().copied().collect()),
        _ => None,
    };
    let chosen = |id: u32| match &selection.orphaned {
        Orphaned::All => true,
        Orphaned::None => false,
        Orphaned::Only(_) => only.as_ref().is_some_and(|ids| ids.contains(&id)),
    };
    let listed: HashSet<u32> = playlists
        .iter()
        .flat_map(|p| p.track_ids.iter().copied())
        .collect();
    for id in collection {
        if !listed.contains(&id) && chosen(id) && seen.insert(id) {
            order.push(id);
        }
    }
    order
}

/// A playlist name that does not pick exactly one playlist: the host must be told which one is
/// meant.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("no playlist is called '{0}'")]
    Unknown(String),
    #[error(
        "'{name}' is the name of {} playlists ({}): give the full path",
        candidates.len(),
        candidates.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ")
    )]
    Ambiguous {
        name: String,
        candidates: Vec<PlaylistId>,
    },
}

/// The ids of the playlists `names` pick, in that order. A name is a playlist's own name (the
/// last segment of its path) or its full path, `Sets/2026/Warm`. Rekordbox names are not unique
/// across folders, so a name that two playlists share is refused with their full paths, never
/// guessed; so is a name no playlist has.
pub fn resolve_playlist_names(
    playlists: &[RekordboxPlaylist],
    names: &[String],
) -> Result<Vec<PlaylistId>, NameError> {
    names
        .iter()
        .map(|name| {
            let mut candidates: Vec<PlaylistId> = Vec::new();
            for p in playlists {
                let id = PlaylistId(p.path.clone());
                if (&p.name == name || id.to_string() == *name) && !candidates.contains(&id) {
                    candidates.push(id);
                }
            }
            match candidates.len() {
                0 => Err(NameError::Unknown(name.clone())),
                1 => Ok(candidates.remove(0)),
                _ => Err(NameError::Ambiguous {
                    name: name.clone(),
                    candidates,
                }),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn playlist(name: &str, ids: &[u32]) -> RekordboxPlaylist {
        in_folders(&[name], ids)
    }

    /// A playlist at `path` (its own name last).
    fn in_folders(path: &[&str], ids: &[u32]) -> RekordboxPlaylist {
        RekordboxPlaylist {
            name: path.last().unwrap().to_string(),
            path: path.iter().map(|s| s.to_string()).collect(),
            track_ids: ids.to_vec(),
        }
    }

    fn collection() -> Vec<RekordboxPlaylist> {
        vec![
            playlist("A", &[1, 2]),
            playlist("B", &[3, 2]),
            playlist("C", &[4]),
        ]
    }

    fn with(playlists: PlaylistSelection, orphaned: Orphaned) -> Selection {
        Selection {
            playlists,
            orphaned,
            ..Selection::default()
        }
    }

    /// The top-level playlists called `names`.
    fn ids(names: &[&str]) -> Vec<PlaylistId> {
        names.iter().map(|name| PlaylistId::new([*name])).collect()
    }

    #[test]
    fn the_fast_lane_comes_first_then_the_rest_in_collection_order() {
        let lists = collection();
        let selection = PlaylistSelection::All {
            first: ids(&["C", "B"]),
        };
        assert_eq!(selected_playlists(&selection, &lists), [2, 1, 0]);
        let order = visit_order(&with(selection, Orphaned::None), &lists, [1, 2, 3, 4]);
        assert_eq!(order, [4, 3, 2, 1], "each track once, at its first visit");
    }

    #[test]
    fn only_skips_the_unchosen_playlists_and_ignores_ids_that_are_none() {
        let lists = collection();
        let only = PlaylistSelection::Only(ids(&["B", "Nope", "B"]));
        assert_eq!(selected_playlists(&only, &lists), [1]);
        let selection = with(only, Orphaned::None);
        assert_eq!(visit_order(&selection, &lists, [1, 2, 3, 4]), [3, 2]);
    }

    #[test]
    fn orphaned_tracks_follow_the_playlists_all_none_or_only_some() {
        let lists = collection();
        let all_ids = [1, 2, 3, 4, 7, 8];
        let only_a = |orphaned| {
            visit_order(
                &with(PlaylistSelection::Only(ids(&["A"])), orphaned),
                &lists,
                all_ids,
            )
        };
        assert_eq!(only_a(Orphaned::All), [1, 2, 7, 8]);
        assert_eq!(only_a(Orphaned::None), [1, 2]);
        assert_eq!(
            only_a(Orphaned::Only(vec![8, 3, 99])),
            [1, 2, 8],
            "3 is in a playlist and 99 is no track: both are ignored"
        );
    }

    #[test]
    fn an_excluded_track_is_not_visited_in_a_playlist_or_as_an_orphan() {
        let lists = collection();
        let selection = Selection {
            exclude: vec![2, 8],
            ..with(PlaylistSelection::default(), Orphaned::All)
        };
        assert_eq!(
            visit_order(&selection, &lists, [1, 2, 3, 4, 7, 8]),
            [1, 3, 4, 7],
            "2 is in playlists A and B, 8 is an orphan: neither is visited"
        );
    }

    #[test]
    fn a_name_or_full_path_is_resolved_and_a_shared_name_is_refused_with_full_paths() {
        let lists = vec![
            in_folders(&["Sets", "Warm"], &[1]),
            in_folders(&["Peak"], &[2]),
            in_folders(&["Sets", "2026", "Warm"], &[3]),
        ];
        let resolve = |name: &str| resolve_playlist_names(&lists, &[name.to_string()]);
        // The playlist's own name picks it when it is the only one with that name ...
        assert_eq!(resolve("Peak"), Ok(vec![PlaylistId::new(["Peak"])]));
        // ... and a full path always does.
        assert_eq!(
            resolve("Sets/2026/Warm"),
            Ok(vec![PlaylistId::new(["Sets", "2026", "Warm"])])
        );
        let refused = resolve("Warm").unwrap_err();
        assert_eq!(
            refused,
            NameError::Ambiguous {
                name: "Warm".into(),
                candidates: vec![
                    PlaylistId::new(["Sets", "Warm"]),
                    PlaylistId::new(["Sets", "2026", "Warm"])
                ]
            }
        );
        assert_eq!(
            refused.to_string(),
            "'Warm' is the name of 2 playlists (Sets/Warm, Sets/2026/Warm): give the full path"
        );
        assert_eq!(resolve("Nope"), Err(NameError::Unknown("Nope".into())));
    }

    #[test]
    fn a_path_selects_the_playlist_in_that_folder_only() {
        let lists = vec![
            in_folders(&["Sets", "Warm"], &[1]),
            in_folders(&["Warm"], &[2]),
        ];
        let only = PlaylistSelection::Only(vec![PlaylistId::new(["Warm"])]);
        assert_eq!(selected_playlists(&only, &lists), [1]);
    }
}
