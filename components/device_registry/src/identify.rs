//! Identifying attached media (ADR-039 §2.3), as a pure function.
//!
//! What mdma-usb saw of each medium (mounted it read-only, read the marker, looked at the
//! layout) is a [`Reading`]. The state of each medium is a function of its reading, of the
//! registry and of what the other attached media carry: two media with one id are a `Conflict`
//! (ADR-039 §2.7), and neither is acted on.

use crate::registry::Registry;
use std::collections::HashMap;
use usb_protocol::{DeviceId, DeviceState, RoleSuggestion, UnreadableCause};

/// What was seen of one attached medium.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    /// It could not be looked at.
    Unreadable(UnreadableCause),
    /// It was looked at: the id its marker carries, if it carries a valid one, and what its
    /// label and layout suggest.
    Read {
        marker: Option<DeviceId>,
        suggestion: Option<RoleSuggestion>,
    },
}

/// The state of each of `attached`, in the same order.
pub fn identify(registry: &Registry, attached: &[Reading]) -> Vec<DeviceState> {
    let mut carried: HashMap<DeviceId, usize> = HashMap::new();
    for reading in attached {
        if let Reading::Read {
            marker: Some(id), ..
        } = reading
        {
            *carried.entry(*id).or_default() += 1;
        }
    }
    attached
        .iter()
        .map(|reading| match reading {
            Reading::Unreadable(cause) => DeviceState::Unreadable {
                cause: cause.clone(),
            },
            Reading::Read {
                marker: Some(id), ..
            } if carried[id] > 1 => DeviceState::Conflict { id: *id },
            Reading::Read { marker, suggestion } => match marker.and_then(|id| registry.get(&id)) {
                Some(registration) => DeviceState::Registered {
                    registration: registration.clone(),
                },
                None => DeviceState::Unregistered {
                    marker: *marker,
                    suggestion: *suggestion,
                },
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use usb_protocol::{Registration, Role};

    const KNOWN: &str = "67e55044-10b1-426f-9247-bb680e5fe0c8";
    const OTHER: &str = "5b1ce000-0000-4000-8000-000020261201";

    fn id(text: &str) -> DeviceId {
        text.parse().unwrap()
    }

    fn registration(text: &str) -> Registration {
        Registration {
            id: id(text),
            name: "DR-40X".parse().unwrap(),
            role: Role::recordings(usb_protocol::dr40x()),
            registered_at: "2026-12-01T10:30:00Z".parse().unwrap(),
        }
    }

    fn registry() -> Registry {
        Registry::default().with(registration(KNOWN))
    }

    fn marked(text: &str) -> Reading {
        Reading::Read {
            marker: Some(id(text)),
            suggestion: None,
        }
    }

    fn unmarked(suggestion: Option<RoleSuggestion>) -> Reading {
        Reading::Read {
            marker: None,
            suggestion,
        }
    }

    fn recorder() -> RoleSuggestion {
        RoleSuggestion::Recordings {
            profile: recorder_import::RecorderProfile::Dr40x,
        }
    }

    #[test]
    fn a_medium_whose_marker_is_in_the_registry_is_registered() {
        assert_eq!(
            identify(&registry(), &[marked(KNOWN)]),
            [DeviceState::Registered {
                registration: registration(KNOWN)
            }]
        );
    }

    #[test]
    fn a_medium_whose_marker_is_not_in_the_registry_is_unregistered_and_carries_it() {
        // A leftover marker, from a crash between the marker and the registry, or a spike.
        assert_eq!(
            identify(&registry(), &[marked(OTHER)]),
            [DeviceState::Unregistered {
                marker: Some(id(OTHER)),
                suggestion: None
            }]
        );
        // In an empty registry nothing is registered.
        assert_eq!(
            identify(&Registry::default(), &[marked(KNOWN)]),
            [DeviceState::Unregistered {
                marker: Some(id(KNOWN)),
                suggestion: None
            }]
        );
    }

    #[test]
    fn a_medium_with_no_marker_is_unregistered_with_its_suggestion() {
        assert_eq!(
            identify(&registry(), &[unmarked(Some(recorder())), unmarked(None)]),
            [
                DeviceState::Unregistered {
                    marker: None,
                    suggestion: Some(recorder())
                },
                DeviceState::Unregistered {
                    marker: None,
                    suggestion: None
                }
            ]
        );
    }

    #[test]
    fn a_marker_carried_by_two_attached_media_is_a_conflict_for_both() {
        // Registered or not: neither is acted on.
        for carried in [KNOWN, OTHER] {
            assert_eq!(
                identify(
                    &registry(),
                    &[marked(carried), unmarked(None), marked(carried)]
                ),
                [
                    DeviceState::Conflict { id: id(carried) },
                    DeviceState::Unregistered {
                        marker: None,
                        suggestion: None
                    },
                    DeviceState::Conflict { id: id(carried) },
                ]
            );
        }
    }

    #[test]
    fn two_media_with_different_ids_are_no_conflict() {
        let states = identify(&registry(), &[marked(KNOWN), marked(OTHER)]);
        assert!(matches!(states[0], DeviceState::Registered { .. }));
        assert!(matches!(states[1], DeviceState::Unregistered { .. }));
    }

    #[test]
    fn a_medium_that_could_not_be_read_is_unreadable_with_the_cause() {
        let cause = UnreadableCause::Failed {
            message: "no driver".into(),
        };
        assert_eq!(
            identify(&registry(), &[Reading::Unreadable(cause.clone())]),
            [DeviceState::Unreadable { cause }]
        );
    }

    #[test]
    fn nothing_attached_is_nothing_identified() {
        assert_eq!(identify(&registry(), &[]), []);
    }
}
