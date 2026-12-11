//! What a [`Selection`] picks out of a collection, and in which order (ADR-057 amendment
//! 2026-12-10, "Selection"). Pure: indices and ids in, indices and ids out.

use rekordbox_import_report::{Orphaned, PlaylistId, PlaylistSelection, Selection};
use rekordbox_xml::RekordboxPlaylist;
use std::collections::HashSet;

/// The indices of the selected playlists, in selection order: the fast lane first, then the
/// rest (`All`), or the chosen ones in the order given (`Only`). An id that is no playlist of
/// `playlists` is ignored, and a playlist is selected once.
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
        .map(|id| id.0)
        .chain(everything)
        .filter(|&at| at < playlists.len() && seen.insert(at))
        .collect()
}

/// The rekordbox ids of the tracks to visit, in order, each once: the tracks of the selected
/// playlists in playlist order, then the chosen orphaned tracks (in no playlist at all) in
/// `collection` order. `collection` is every track id the import has, in collection order.
pub(crate) fn visit_order(
    selection: &Selection,
    playlists: &[RekordboxPlaylist],
    collection: impl IntoIterator<Item = u32>,
) -> Vec<u32> {
    let mut seen: HashSet<u32> = HashSet::new();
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

/// A playlist name that more than one playlist of the collection has: the host must be told
/// which one is meant.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("no playlist is called '{0}'")]
    Unknown(String),
    #[error(
        "'{name}' is the name of {} playlists (ids {}): pick one by id",
        candidates.len(),
        candidates.iter().map(|id| id.0.to_string()).collect::<Vec<_>>().join(", ")
    )]
    Ambiguous {
        name: String,
        candidates: Vec<PlaylistId>,
    },
}

/// The ids of the playlists called `names`, in that order. Rekordbox playlist names are not
/// unique across folders, so a name that two playlists share is refused with the candidates,
/// never guessed; so is a name no playlist has.
pub fn resolve_playlist_names(
    playlists: &[RekordboxPlaylist],
    names: &[String],
) -> Result<Vec<PlaylistId>, NameError> {
    names
        .iter()
        .map(|name| {
            let candidates: Vec<PlaylistId> = playlists
                .iter()
                .enumerate()
                .filter(|(_, p)| &p.name == name)
                .map(|(at, _)| PlaylistId(at))
                .collect();
            match candidates.as_slice() {
                [] => Err(NameError::Unknown(name.clone())),
                [one] => Ok(*one),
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
    use rekordbox_import_report::Kinds;

    fn playlist(name: &str, ids: &[u32]) -> RekordboxPlaylist {
        RekordboxPlaylist {
            name: name.to_string(),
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
            kinds: Kinds::default(),
        }
    }

    fn ids(at: &[usize]) -> Vec<PlaylistId> {
        at.iter().map(|at| PlaylistId(*at)).collect()
    }

    #[test]
    fn the_fast_lane_comes_first_then_the_rest_in_collection_order() {
        let lists = collection();
        let selection = PlaylistSelection::All {
            first: ids(&[2, 1]),
        };
        assert_eq!(selected_playlists(&selection, &lists), [2, 1, 0]);
        let order = visit_order(&with(selection, Orphaned::None), &lists, [1, 2, 3, 4]);
        assert_eq!(order, [4, 3, 2, 1], "each track once, at its first visit");
    }

    #[test]
    fn only_skips_the_unchosen_playlists_and_ignores_ids_that_are_none() {
        let lists = collection();
        let only = PlaylistSelection::Only(ids(&[1, 9, 1]));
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
                &with(PlaylistSelection::Only(ids(&[0])), orphaned),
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
    fn a_name_is_resolved_to_one_playlist_and_a_shared_name_is_refused_with_its_candidates() {
        let lists = vec![
            playlist("Warm", &[1]),
            playlist("Peak", &[2]),
            playlist("Warm", &[3]),
        ];
        assert_eq!(
            resolve_playlist_names(&lists, &["Peak".to_string()]),
            Ok(ids(&[1]))
        );
        let refused = resolve_playlist_names(&lists, &["Warm".to_string()]).unwrap_err();
        assert_eq!(
            refused,
            NameError::Ambiguous {
                name: "Warm".into(),
                candidates: ids(&[0, 2])
            }
        );
        assert_eq!(
            refused.to_string(),
            "'Warm' is the name of 2 playlists (ids 0, 2): pick one by id"
        );
        assert_eq!(
            resolve_playlist_names(&lists, &["Nope".to_string()]),
            Err(NameError::Unknown("Nope".into()))
        );
    }
}
