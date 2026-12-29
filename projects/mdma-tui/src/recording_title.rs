//! What the now-playing bar calls a recording held as a listen (#237 slice 4): its name by the
//! rule the CLI uses ([`recordings_view::recording_name`]) and its artist, read from the library
//! once per recording.

use library_ipc_protocol::{RecordingId, RecordingInfo};

/// The title and artist the bar shows for a recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub title: String,
    pub artist: Option<String>,
}

/// The last recording named, so the library is asked once per recording and not on every
/// re-read of the transport. A lookup that failed is not kept: the next re-read asks again.
#[derive(Debug, Default)]
pub struct RecordingTitles {
    last: Option<(RecordingId, Shown)>,
}

impl RecordingTitles {
    /// What to show for `id`, asking `lookup` only when `id` is not the recording last named.
    /// A failed lookup shows the id and why its title is not known, never a silent blank.
    pub fn shown(
        &mut self,
        id: &RecordingId,
        lookup: impl FnOnce(&RecordingId) -> Result<RecordingInfo, String>,
    ) -> Shown {
        if let Some((last, shown)) = &self.last {
            if last == id {
                return shown.clone();
            }
        }
        match lookup(id) {
            Ok(recording) => {
                let shown = Shown {
                    title: recordings_view::recording_name(&recording),
                    artist: recording.metadata.artist.as_ref().map(ToString::to_string),
                };
                self.last = Some((*id, shown.clone()));
                shown
            }
            Err(why) => Shown {
                title: format!("Recording {id} (title unavailable: {why})"),
                artist: None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const ID: &str = "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9";
    const OTHER: &str = "2c3d4e5f-6071-4829-93a4-b5c6d7e8f9a0";

    fn id(s: &str) -> RecordingId {
        s.parse().unwrap()
    }

    fn recording(id: &str, metadata: serde_json::Value) -> RecordingInfo {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "recorded": {"At": "2026-03-14T23:11:37"},
            "origin": null,
            "parts": [],
            "duration_ms": null,
            "continuation_missing": false,
            "metadata": metadata,
        }))
        .unwrap()
    }

    #[test]
    fn a_titled_recording_shows_its_title_and_artist() {
        let mut titles = RecordingTitles::default();
        let shown = titles.shown(&id(ID), |id| {
            Ok(recording(
                &id.to_string(),
                serde_json::json!({"title": "Friday night", "artist": "DJ Roger"}),
            ))
        });
        assert_eq!(
            shown,
            Shown {
                title: "Friday night".to_string(),
                artist: Some("DJ Roger".to_string()),
            }
        );
    }

    #[test]
    fn an_untitled_recording_shows_the_date_it_is_published_under() {
        let mut titles = RecordingTitles::default();
        let shown = titles.shown(&id(ID), |id| {
            Ok(recording(&id.to_string(), serde_json::json!({})))
        });
        assert_eq!(shown.title, "2026-03-14");
        assert_eq!(shown.artist, None);
    }

    #[test]
    fn a_failed_lookup_shows_the_id_and_why() {
        let mut titles = RecordingTitles::default();
        let shown = titles.shown(&id(ID), |_| Err("node unreachable".to_string()));
        assert_eq!(
            shown.title,
            format!("Recording {ID} (title unavailable: node unreachable)")
        );
    }

    #[test]
    fn the_library_is_asked_once_per_recording() {
        let mut titles = RecordingTitles::default();
        let asked = Cell::new(0);
        let lookup = |id: &RecordingId| {
            asked.set(asked.get() + 1);
            Ok(recording(
                &id.to_string(),
                serde_json::json!({"title": id.to_string()}),
            ))
        };

        titles.shown(&id(ID), lookup);
        titles.shown(&id(ID), lookup);
        assert_eq!(asked.get(), 1, "the same recording again is not asked");

        assert_eq!(titles.shown(&id(OTHER), lookup).title, OTHER);
        assert_eq!(asked.get(), 2, "another recording is");
    }

    #[test]
    fn a_failed_lookup_is_asked_again_next_time() {
        let mut titles = RecordingTitles::default();
        titles.shown(&id(ID), |_| Err("node unreachable".to_string()));
        let shown = titles.shown(&id(ID), |id| {
            Ok(recording(
                &id.to_string(),
                serde_json::json!({"title": "Friday night"}),
            ))
        });
        assert_eq!(shown.title, "Friday night");
    }
}
