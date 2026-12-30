//! The user's edit of a track's beat grid (ADR-059 §4, §5): shift it in milliseconds and keep
//! it, or revert to the grid beneath. The node does the maths (`music_primitives::BeatGrid::
//! nudged`) and the library writes the whole new grid as the user's claim; the browser only
//! says what it saw (`expect`) and what it wants.

use super::timeline::{ApiCue, ApiGrid, ApiSection};
use super::{lib, library_failed, reply_response, track_path_failed, Reply};
use crate::AppState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Response,
    Json,
};
use library_ipc_client::{
    same_lattice, BeatGridInfo, Bpm, ClientError, ContentHash, CueEdit, CueInfo, CueKind,
    DeleteTarget, FineLattice, GridStep, HotSlot, NanoBpm, Phrasing, ProtocolError, SectionEdit,
    SectionKind, Sections, ShownNow, TrackInfo,
};
use mdma_client::{LibraryBackend, UserGrid};
use serde::Deserialize;
use std::sync::Arc;

/// The grid the browser saw: what identifies its lattice, in the timeline's shape (`bpm_hundredths`
/// as `GET /api/tracks/{hash}/timeline` gives it; the other fields it carries are ignored). Absent
/// or null: the browser saw no grid.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct ExpectedGrid {
    first_beat_ms: i32,
    bpm_hundredths: u32,
    beats_per_bar: u8,
    /// The lattice index of beat 1; absent is 0 (a browser that predates it).
    #[serde(default)]
    beat_one: i32,
    /// The exact tempo and anchor (ADR-069) of a grid that states them; absent for a legacy
    /// grid, which converts exactly.
    #[serde(default)]
    nano_bpm: Option<NanoBpm>,
    #[serde(default)]
    first_beat_ns: Option<i64>,
}

impl ExpectedGrid {
    fn info(self) -> Result<BeatGridInfo, String> {
        let bpm = Bpm::try_from(self.bpm_hundredths).map_err(|e| {
            format!(
                "expect.bpm_hundredths {} is not a usable tempo: {e}",
                self.bpm_hundredths
            )
        })?;
        Ok(BeatGridInfo {
            first_beat_ms: self.first_beat_ms,
            bpm,
            beats_per_bar: self.beats_per_bar,
            beat_one: self.beat_one,
            method: None,
            // A page that predates the fine keys sends neither, and compares as legacy.
            fine: FineLattice::from_parts(
                self.nano_bpm,
                self.first_beat_ns,
                bpm,
                self.first_beat_ms,
            ),
        })
    }
}

/// The body of `POST /api/tracks/{hash}/grid`.
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum GridEdit {
    /// Shift the grid `ms` milliseconds later (earlier when negative) and keep it as the user's.
    Nudge {
        ms: i32,
        #[serde(default)]
        expect: Option<ExpectedGrid>,
    },
    /// Bar start here: the beat nearest `at_ms` becomes a bar's beat 1, moving beat 1 at most
    /// half a bar (no beat moves).
    Bar {
        at_ms: u64,
        #[serde(default)]
        expect: Option<ExpectedGrid>,
    },
    /// Bar 1 here: the cursor's beat (the one nearest `at_ms`) becomes beat 1 (no beat moves).
    Phrase {
        at_ms: u64,
        #[serde(default)]
        expect: Option<ExpectedGrid>,
    },
    /// Drop the user's grid: the grid beneath shows again.
    Revert {
        #[serde(default)]
        expect: Option<ExpectedGrid>,
    },
    /// Undo the last edit, grid or cue: the node reads the user's previous editor state from its
    /// one history (ADR-059 §6) and writes it forward, if the grid (`expect`) and the cues
    /// (`seen`) the browser shows are what shows now.
    Undo {
        #[serde(default)]
        expect: Option<ExpectedGrid>,
        #[serde(default)]
        seen: Vec<SeenCue>,
        /// The phrase starts the browser shows, as beats (#305); absent is none.
        #[serde(default, with = "library_ipc_client::sections_list")]
        sections: Option<Sections>,
    },
    /// Redo the edit undone last.
    Redo {
        #[serde(default)]
        expect: Option<ExpectedGrid>,
        #[serde(default)]
        seen: Vec<SeenCue>,
        #[serde(default, with = "library_ipc_client::sections_list")]
        sections: Option<Sections>,
    },
}

/// What an edit does to the grid shown (a revert does nothing to it).
#[derive(Debug, Clone, Copy)]
enum Shift {
    Nudge(i32),
    Bar(u64),
    Phrase(u64),
}

/// `POST /api/tracks/{hash}/grid` with `{"op": "nudge", "ms": 1, "expect": <grid|null>}`,
/// `{"op": "bar", "at_ms": 1234, "expect": ...}` (bar start here), `{"op": "phrase", "at_ms":
/// 1234, "expect": ...}` (bar 1 here: the cursor's beat becomes beat 1), `{"op": "revert", "expect": <grid|null>}` or `{"op": "undo"}` /
/// `{"op": "redo"}` (the node reads its own history, ADR-059 §6), `expect` being the grid as the
/// timeline gave it. An undo or a redo also says the cues the browser shows, `"seen": [<the cues
/// shown, as the timeline gives them>]`, and the phrase sections it shows, `"sections": [{beat,
/// kind}]` (`[]` for none)
/// (#305): it is computed from the grid, the cues and the starts, so all are compared with what
/// shows now (409 `sections_changed` for the starts).
///
/// Replies:
/// - 200 `{grid, cues}`: the grid the track shows now, as the timeline gives it (with `by`); null
///   when the track has none; and the cues as they show with it, as the timeline gives them (they
///   follow their beats; the library's answer carries them);
/// - 409 `{error, reason: "grid_changed", grid, cues}`: the grid is not the one `expect` names (it
///   changed meanwhile); `grid` and `cues` are what shows now and nothing was written;
/// - 409 `{error, reason: "cue_changed", grid, cues}`: for an undo or a redo, the grid is the one
///   `expect` names but the cues are not `seen` (the grid is checked first); nothing was written;
/// - 422 `{error, reason: "no_grid"}`: there is no grid to nudge or revert;
/// - 422 `{error, reason: "nothing_beneath"}`: a revert that would leave the track with no grid
///   (every grid it has is the user's);
/// - 422 `{error, reason: "nothing_to_undo"}` or `"nothing_to_redo"`: an end of the grid history;
/// - 422 for a body that is not one of the edits (or an `expect` with no usable tempo);
/// - 404 for a track the library does not know; otherwise the library failure's status.
pub async fn grid(
    State(state): State<Arc<AppState>>,
    Path(hash): Path<String>,
    Json(edit): Json<GridEdit>,
) -> Response {
    let hash = ContentHash::new(hash);
    match lib(&state, move |backend| edit_grid(backend, &hash, &edit)).await {
        Ok(reply) => reply_response(reply),
        Err(response) => response,
    }
}

/// A cue the browser shows, as the timeline gives it (`ApiCue`): a loop with its `end_ms`,
/// which the node compares too (#250).
#[derive(Debug, Clone, Deserialize)]
pub struct SeenCue {
    at_ms: u32,
    kind: SeenKind,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    index: Option<u8>,
    #[serde(default)]
    end_ms: Option<u32>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum SeenKind {
    Memory,
    Hot,
    Loop,
}

impl TryFrom<SeenCue> for CueInfo {
    type Error = String;

    /// The cue as the node compares it; a loop that does not say where it ends, or ends before
    /// it starts, is no cue the timeline gave.
    fn try_from(cue: SeenCue) -> Result<Self, String> {
        let kind = match cue.kind {
            SeenKind::Memory => CueKind::Memory,
            SeenKind::Hot => CueKind::Hot,
            SeenKind::Loop => {
                let length_ms = cue
                    .end_ms
                    .and_then(|end| end.checked_sub(cue.at_ms))
                    .ok_or_else(|| {
                        format!(
                            "seen: the loop at {} ms needs an end_ms at or after it",
                            cue.at_ms
                        )
                    })?;
                CueKind::Loop { length_ms }
            }
        };
        Ok(Self {
            position_ms: cue.at_ms,
            kind,
            label: cue.label,
            index: cue.index,
        })
    }
}

/// The cues the browser shows, as the node compares them; a 422 `stale_page` for one that is
/// not a cue the timeline gives (a loop without its end: a page opened before loops).
fn seen_cues(seen: Vec<SeenCue>) -> Result<Vec<CueInfo>, Reply> {
    seen.into_iter()
        .map(CueInfo::try_from)
        .collect::<Result<_, _>>()
        .map_err(|message| {
            let (status, mut body) = super::error_reply(StatusCode::UNPROCESSABLE_ENTITY, message);
            body["reason"] = "stale_page".into();
            (status, body)
        })
}

/// The body of `POST /api/tracks/{hash}/cue`. Each edit says where the cursor is (`at_ms`; the
/// node finds the beat nearest to it) and the cues the browser shows (`seen`; the node writes
/// only if they are what shows now).
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum CueBody {
    /// Hot cue 0 (A) to 7 (H) on the cursor's beat; a slot past H does not parse (422). With
    /// `to_ms`, a hot loop from `at_ms` to it (a selection's start and end, #250).
    Hot {
        slot: HotSlot,
        at_ms: u32,
        #[serde(default)]
        to_ms: Option<u32>,
        #[serde(default)]
        seen: Vec<SeenCue>,
    },
    /// A memory cue on the cursor's beat; with `to_ms`, a memory loop from `at_ms` to it.
    Memory {
        at_ms: u32,
        #[serde(default)]
        to_ms: Option<u32>,
        #[serde(default)]
        seen: Vec<SeenCue>,
    },
    /// Delete the user's cues: `target` is `"beat"` (the default: every cue of theirs on the
    /// cursor's beat), `"memory"` (their memory cue there) or `{"hot": 0..7}` (their hot cue in
    /// that slot, wherever it is).
    Delete {
        #[serde(default)]
        target: DeleteTarget,
        at_ms: u32,
        #[serde(default)]
        seen: Vec<SeenCue>,
    },
    /// Make the cues that show yours (#250 C4): they show as before, as yours.
    Adopt {
        #[serde(default)]
        seen: Vec<SeenCue>,
    },
    /// Back to the imported cues (#250 C4): drops your cue edits since the adoption.
    Revert {
        #[serde(default)]
        seen: Vec<SeenCue>,
    },
}

/// What a `POST …/cue` asks the node to write.
enum CueWrite {
    /// An edit on the beat nearest a position.
    Edit(CueEdit, u32),
    Adopt,
    Revert,
}

impl CueBody {
    /// What to write and the cues the browser showed (a 422 for a seen cue that is not one the
    /// timeline gave).
    fn parts(self) -> Result<(CueWrite, Vec<CueInfo>), Reply> {
        let set = |slot: Option<HotSlot>, to_ms: Option<u32>| match (slot, to_ms) {
            (slot, Some(to_ms)) => CueEdit::Loop { slot, to_ms },
            (Some(slot), None) => CueEdit::Hot(slot),
            (None, None) => CueEdit::Memory,
        };
        let (write, seen) = match self {
            Self::Hot {
                slot,
                at_ms,
                to_ms,
                seen,
            } => (CueWrite::Edit(set(Some(slot), to_ms), at_ms), seen),
            Self::Memory { at_ms, to_ms, seen } => (CueWrite::Edit(set(None, to_ms), at_ms), seen),
            Self::Delete {
                target,
                at_ms,
                seen,
            } => (CueWrite::Edit(CueEdit::Delete(target), at_ms), seen),
            Self::Adopt { seen } => (CueWrite::Adopt, seen),
            Self::Revert { seen } => (CueWrite::Revert, seen),
        };
        Ok((write, seen_cues(seen)?))
    }
}

/// `POST /api/tracks/{hash}/cue` with `{"op": "hot", "slot": 0, "at_ms": 3100, "seen": [<the cues
/// shown, as the timeline gives them>]}` (`ma`: hot cue A on the beat nearest the cursor),
/// `{"op": "memory", "at_ms": ..., "seen": ...}` (`mm`) or `{"op": "delete", "target": "beat" |
/// "memory" | {"hot": 0}, ...}` (`dd`, `dm`, `dA`: delete the user's cues on the beat, their
/// memory cue there, or their hot cue A wherever it is), ADR-059 §3. A hot or memory op with
/// `"to_ms"` saves a loop from `at_ms` to it (`mm` or `ma` on a selection, #250); a loop in
/// `seen` carries its `end_ms`, which is compared too. `{"op": "adopt", "seen": ...}` makes the
/// cues that show yours, and `{"op": "revert", "seen": ...}` goes back to the imported ones,
/// dropping your cue edits since the adoption (#250 C4).
///
/// Replies as the grid edit does: 200 `{grid, cues, cue_owner}` (what shows now, and whose the
/// cues are); 409 `{error, reason: "cue_changed", grid, cues, cue_owner}` when `seen` is not what
/// shows (nothing was written); 422 `{error, reason: "no_grid"}` for a track with no grid,
/// `"no_cue_here"` for a delete that names no cue of the user's, `"empty_loop"` for a loop whose
/// ends are one beat, `"nothing_to_adopt"` for an adoption of cues that are all yours already,
/// `"not_rekordbox"` for one of cues that are not all rekordbox's, `"not_adopted"` for a revert
/// of cues that were not adopted, and `"stale_page"` for a seen loop
/// without its end; 404 for a track the library does not know; otherwise the library
/// failure's status.
pub async fn cue(
    State(state): State<Arc<AppState>>,
    Path(hash): Path<String>,
    Json(body): Json<CueBody>,
) -> Response {
    let hash = ContentHash::new(hash);
    match lib(&state, move |backend| edit_cue(backend, &hash, body)).await {
        Ok(reply) => reply_response(reply),
        Err(response) => response,
    }
}

fn edit_cue(backend: &LibraryBackend, hash: &ContentHash, body: CueBody) -> Reply {
    let (write, seen) = match body.parts() {
        Ok(parts) => parts,
        Err(reply) => return reply,
    };
    let track = match backend.get_track(hash) {
        Ok(track) => track,
        Err(e) => return track_path_failed(&e),
    };
    let written = match write {
        CueWrite::Edit(edit, at_ms) => backend.edit_user_cue(hash, edit, at_ms, &seen),
        CueWrite::Adopt => backend.adopt_cues(hash, &seen),
        CueWrite::Revert => backend.revert_cues(hash, &seen),
    };
    grid_reply(&track, written)
}

/// The body of `POST /api/tracks/{hash}/sections` (#305).
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum SectionsBody {
    /// A phrase of `kind` starting on the first beat of the bar the cursor (`at_ms`) is in; a
    /// start there already takes the kind.
    Place {
        // newtype: the wire's at_ms, as every cue edit's
        at_ms: u32,
        kind: SectionKind,
        #[serde(default)]
        expect: Option<ExpectedGrid>,
        #[serde(default, with = "library_ipc_client::sections_list")]
        sections: Option<Sections>,
    },
    /// Remove the start of the phrase the cursor is in.
    Remove {
        // newtype: the wire's at_ms, as every cue edit's
        at_ms: u32,
        #[serde(default)]
        expect: Option<ExpectedGrid>,
        #[serde(default, with = "library_ipc_client::sections_list")]
        sections: Option<Sections>,
    },
    /// Move the next start after the cursor by `bars` (later when positive; 0 does not parse).
    Tail {
        // newtype: the wire's at_ms, as every cue edit's
        at_ms: u32,
        bars: std::num::NonZeroI32,
        #[serde(default)]
        expect: Option<ExpectedGrid>,
        #[serde(default, with = "library_ipc_client::sections_list")]
        sections: Option<Sections>,
    },
}

impl SectionsBody {
    /// The edit, the grid the browser saw and the starts (beats) it shows.
    fn parts(self) -> (SectionEdit, Option<ExpectedGrid>, Option<Sections>) {
        match self {
            Self::Place {
                at_ms,
                kind,
                expect,
                sections,
            } => (
                SectionEdit::Place {
                    position_ms: at_ms,
                    kind,
                },
                expect,
                sections,
            ),
            Self::Remove {
                at_ms,
                expect,
                sections,
            } => (SectionEdit::Remove { position_ms: at_ms }, expect, sections),
            Self::Tail {
                at_ms,
                bars,
                expect,
                sections,
            } => (
                SectionEdit::Tail {
                    position_ms: at_ms,
                    bars,
                },
                expect,
                sections,
            ),
        }
    }
}

/// `POST /api/tracks/{hash}/sections` (#305; Joakim, Ludwig 1854 and 1855), each with the grid
/// the browser shows (`"expect"`, as the timeline gives it) and the starts it shows
/// (`"sections": [{"beat": 272, "kind": "drop"}, …]`, `[]` for none; compared beats and kinds):
/// - `{"op": "place", "at_ms": 125538, "kind": "drop", ...}`: a phrase of that kind (`intro`,
///   `buildup`, `breakdown`, `drop`, `main`, `break`, `outro`) starts on the first beat of the
///   cursor's bar; one there already takes the kind;
/// - `{"op": "remove", "at_ms": ..., ...}`: the start of the cursor's phrase goes;
/// - `{"op": "tail", "at_ms": ..., "bars": 4, ...}` (`4>`; `-4` is `4<`): the next start after
///   the cursor moves by the bars.
///
/// Replies:
/// - 200 `{grid, cues, cue_owner, sections}`: what shows now, as the timeline gives it, with
///   `sections: [{beat, at_ms, kind}]` and the phrase guides that follow them;
/// - 409 `{error, reason: "grid_changed" | "sections_changed", grid, cues, cue_owner,
///   sections}`: the grid or the starts are not what the browser saw; what shows now, and
///   nothing was written;
/// - 422 `{error, reason}`: `"no_grid"` for a track with no grid, `"no_phrase"` for a remove
///   before the first start, `"no_next_start"` for a tail with no start after the cursor,
///   `"would_cross"` for a tail onto or past the start after it, onto or before the start before
///   it, or out of the track, `"no_length"` for a tail on a track of unknown length;
/// - 422 for a body that is not one of the edits (or an `expect` with no usable tempo);
/// - 404 for a track the library does not know; otherwise the library failure's status.
pub async fn sections(
    State(state): State<Arc<AppState>>,
    // newtype: the path's hash, parsed as ContentHash below as every route does
    Path(hash): Path<String>,
    Json(body): Json<SectionsBody>,
) -> Response {
    let hash = ContentHash::new(hash);
    match lib(&state, move |backend| edit_sections(backend, &hash, body)).await {
        Ok(reply) => reply_response(reply),
        Err(response) => response,
    }
}

fn edit_sections(backend: &LibraryBackend, hash: &ContentHash, body: SectionsBody) -> Reply {
    let (edit, expect, sections) = body.parts();
    let expect = match expect.map(ExpectedGrid::info).transpose() {
        Ok(expect) => expect,
        Err(message) => return super::error_reply(StatusCode::UNPROCESSABLE_ENTITY, message),
    };
    let track = match backend.get_track(hash) {
        Ok(track) => track,
        Err(e) => return track_path_failed(&e),
    };
    grid_reply(
        &track,
        backend.edit_sections(hash, edit, expect.as_ref(), sections.as_ref()),
    )
}

/// What the node is asked to write for an edit.
#[derive(Debug, Clone)]
enum Write {
    /// The grid shifted, computed here from the grid shown.
    Shift(Shift),
    /// Drop the user's grid.
    Revert,
    /// Undo or redo: the node reads its own history (ADR-059 §6), against the cues the browser
    /// shows as well as its grid.
    Step(GridStep, Vec<CueInfo>, Option<Sections>),
}

fn edit_grid(backend: &LibraryBackend, hash: &ContentHash, edit: &GridEdit) -> Reply {
    let step = |step, seen: &[SeenCue], sections: &Option<Sections>| {
        Ok(Write::Step(
            step,
            seen_cues(seen.to_vec())?,
            sections.clone(),
        ))
    };
    let (expect, write) = match edit {
        GridEdit::Nudge { ms, expect } => (expect, Ok(Write::Shift(Shift::Nudge(*ms)))),
        GridEdit::Bar { at_ms, expect } => (expect, Ok(Write::Shift(Shift::Bar(*at_ms)))),
        GridEdit::Phrase { at_ms, expect } => (expect, Ok(Write::Shift(Shift::Phrase(*at_ms)))),
        GridEdit::Revert { expect } => (expect, Ok(Write::Revert)),
        GridEdit::Undo {
            expect,
            seen,
            sections,
        } => (expect, step(GridStep::Undo, seen, sections)),
        GridEdit::Redo {
            expect,
            seen,
            sections,
        } => (expect, step(GridStep::Redo, seen, sections)),
    };
    let write: Write = match write {
        Ok(write) => write,
        Err(reply) => return reply,
    };
    let expect = match expect.map(ExpectedGrid::info).transpose() {
        Ok(expect) => expect,
        Err(message) => return super::error_reply(StatusCode::UNPROCESSABLE_ENTITY, message),
    };
    let track = match backend.get_track(hash) {
        Ok(track) => track,
        Err(e) => return track_path_failed(&e),
    };
    let shown = track.beat_grid;
    let (new, expect) = match write {
        // The node decides what an undo or a redo writes, against the grid and the cues the
        // browser saw.
        Write::Step(step, seen, sections) => {
            return grid_reply(
                &track,
                backend.step_user_grid(hash, step, expect.as_ref(), &seen, sections.as_ref()),
            );
        }
        Write::Revert => (None, expect),
        Write::Shift(shift) => {
            // A grid with no beats per bar is not a grid to shift.
            let Some((shown, grid)) = shown.and_then(|s| Some((s, s.grid()?))) else {
                return refused(&track, &ClientError::Protocol(ProtocolError::NoGrid));
            };
            // The base is the grid the browser saw, which must still be the one shown.
            if !same_lattice(expect.as_ref(), Some(&shown)) {
                let changed = ProtocolError::GridChanged(Box::new(library_ipc_client::ShownNow {
                    shown: Some(shown),
                    by: track.beat_grid_by,
                    cues: track.memory_cues.clone(),
                    cue_owner: track.cue_owner,
                    sections: track.sections.clone(),
                }));
                return refused(&track, &ClientError::Protocol(changed));
            }
            // The beat under the position is the node's to find: the nearest one in the track,
            // the beat the editor shows, as a cue's (#311). A beat before the track is never it.
            let edited = match shift {
                Shift::Nudge(ms) => grid.nudged(ms),
                Shift::Bar(at_ms) => grid.with_bar_start_at(grid.nearest_beat_on_track(at_ms)),
                Shift::Phrase(at_ms) => {
                    grid.with_phrase_start_at(grid.nearest_beat_on_track(at_ms))
                }
            };
            // An edit names the grid it was computed from, so a write between the read and
            // this one is refused by the library.
            (Some(shown.with_lattice_of(&edited)), Some(shown))
        }
    };
    grid_reply(
        &track,
        backend.set_user_grid(hash, new.as_ref(), expect.as_ref()),
    )
}

/// The reply to a grid write: what the library says now shows, with the lines of the track as
/// it was read, the cues as the library shows them with that grid (they follow their beats,
/// ADR-059 §3) and the user's phrase starts (#305, the phrase lines follow them); a refusal as
/// [`refused`] says it.
fn grid_reply(track: &TrackInfo, written: Result<UserGrid, ClientError>) -> Reply {
    match written {
        Ok(now) => (StatusCode::OK, shown_body(track, &now)),
        Err(e) => refused(track, &e),
    }
}

/// What shows, as every grid, cue and sections reply says it: `{grid, cues, cue_owner,
/// sections}`, the grid's lines within the track as it was read and its phrase lines by the
/// user's starts.
fn shown_body(track: &TrackInfo, now: &ShownNow) -> serde_json::Value {
    let phrasing = Phrasing::of_starts(now.starts());
    let grid = now
        .shown
        .as_ref()
        .and_then(|g| ApiGrid::of_grid(g, now.by, track.length_ms(), &phrasing));
    serde_json::json!({
        "grid": grid,
        "cues": ApiCue::of_cues(&now.cues),
        "cue_owner": now.cue_owner,
        "sections": ApiSection::of_sections(now.sections.as_ref(), now.shown.as_ref()),
    })
}

/// The reply for a failed edit: the typed grid refusals say why and, for a changed grid, what
/// shows now and by whom; any other failure is the library failure's.
fn refused(track: &TrackInfo, error: &ClientError) -> Reply {
    let with_reason = |reason: &str, grid: Option<serde_json::Value>| {
        let (status, mut body) = library_failed(error);
        body["reason"] = reason.into();
        if let Some(grid) = grid {
            body["grid"] = grid;
        }
        (status, body)
    };
    // A write refused because what the browser saw is not what shows: the reason, and what
    // shows now (the grid, the cues as they show with it, and the phrase starts).
    let changed = |reason: &str, now: &ShownNow| {
        let (status, mut body) = with_reason(reason, None);
        let now = shown_body(track, now);
        for key in ["grid", "cues", "cue_owner", "sections"] {
            body[key] = now[key].clone();
        }
        (status, body)
    };
    match error {
        ClientError::Protocol(ProtocolError::GridChanged(now)) => changed("grid_changed", now),
        ClientError::Protocol(ProtocolError::CueChanged(now)) => changed("cue_changed", now),
        ClientError::Protocol(ProtocolError::SectionsChanged(now)) => {
            changed("sections_changed", now)
        }
        ClientError::Protocol(ProtocolError::WouldCross) => with_reason("would_cross", None),
        ClientError::Protocol(ProtocolError::NoNextStart) => with_reason("no_next_start", None),
        ClientError::Protocol(ProtocolError::NoPhrase) => with_reason("no_phrase", None),
        ClientError::Protocol(ProtocolError::NoLength) => with_reason("no_length", None),
        ClientError::Protocol(ProtocolError::NoGrid) => with_reason("no_grid", None),
        ClientError::Protocol(ProtocolError::NoCueHere) => with_reason("no_cue_here", None),
        ClientError::Protocol(ProtocolError::EmptyLoop) => with_reason("empty_loop", None),
        ClientError::Protocol(ProtocolError::NothingBeneath) => {
            with_reason("nothing_beneath", None)
        }
        ClientError::Protocol(ProtocolError::NothingToUndo) => with_reason("nothing_to_undo", None),
        ClientError::Protocol(ProtocolError::NothingToRedo) => with_reason("nothing_to_redo", None),
        ClientError::Protocol(ProtocolError::NothingToAdopt) => {
            with_reason("nothing_to_adopt", None)
        }
        ClientError::Protocol(ProtocolError::NotAdopted) => with_reason("not_adopted", None),
        ClientError::Protocol(ProtocolError::NotRekordbox) => with_reason("not_rekordbox", None),
        _ => track_path_failed(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        bare_track, body_json, library_ok, send_post_json, test_app_with, FakeGateway,
    };
    use gateway_client::{GatewayRequest, GatewayResponse, LibraryRequest, LibraryResponse};
    use library_ipc_client::{
        CueEdit, CueInfo, CueKind, CueOwner, DurationSeconds, GridBy, TrackInfo,
    };
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    fn grid_at(first_beat_ms: i32) -> BeatGridInfo {
        BeatGridInfo::new(first_beat_ms, Bpm::from_u32(120).unwrap(), 4)
    }

    fn track_with(grid: Option<BeatGridInfo>, by: Option<GridBy>) -> TrackInfo {
        let mut t = bare_track("sha256:aa");
        t.duration = Some(DurationSeconds::new(5));
        t.beat_grid = grid;
        t.beat_grid_by = by;
        t.memory_cues = vec![CueInfo {
            position_ms: 1200,
            kind: CueKind::Hot,
            label: None,
            index: Some(0),
        }];
        t
    }

    /// The expected-grid JSON the browser sends back: the timeline's shape.
    fn seen(first_beat_ms: i32) -> serde_json::Value {
        json!({"first_beat_ms": first_beat_ms, "bpm_hundredths": 12000, "beats_per_bar": 4})
    }

    /// ADR-069: the browser sends the exact tempo and anchor back when the node stated them, and
    /// a legacy grid (no fine fields) is compared as its exact conversion.
    #[test]
    fn an_expected_grid_compares_in_fine_units() {
        let fine: ExpectedGrid = serde_json::from_value(json!({
            "first_beat_ms": 520, "bpm_hundredths": 8122, "beats_per_bar": 4,
            "nano_bpm": 81_216_600_000_u64, "first_beat_ns": 520_300_000_i64,
        }))
        .unwrap();
        let shown = fine.info().unwrap();
        assert!(same_lattice(Some(&shown), Some(&shown)));
        let legacy: ExpectedGrid = serde_json::from_value(seen(520)).unwrap();
        assert!(
            !same_lattice(Some(&legacy.info().unwrap()), Some(&shown)),
            "a legacy 520 ms / 81.22 is not the fine 520.3 ms / 81.2166 grid"
        );
        let on_ms: ExpectedGrid = serde_json::from_value(json!({
            "first_beat_ms": 100, "bpm_hundredths": 12000, "beats_per_bar": 4,
            "nano_bpm": 120_000_000_000_u64, "first_beat_ns": 100_000_000_i64,
        }))
        .unwrap();
        assert!(same_lattice(
            Some(&on_ms.info().unwrap()),
            Some(&grid_at(100))
        ));
    }

    /// A library holding one track, `sha256:aa`, with `shown` as its grid; `set` answers every
    /// `SetUserGrid` (and is told what was sent).
    fn library(
        shown: Option<BeatGridInfo>,
        set: LibraryResponse,
    ) -> (FakeGateway, Arc<Mutex<Vec<LibraryRequest>>>) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&sent);
        let gw = FakeGateway::start(move |req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::GetTrack { hash },
            } if hash.as_str() == "sha256:aa" => library_ok(LibraryResponse::Track(Box::new(
                track_with(shown, Some(GridBy::User)),
            ))),
            GatewayRequest::Library {
                request: LibraryRequest::GetTrack { hash },
            } => library_ok(LibraryResponse::Error(ProtocolError::TrackNotFound {
                hash: hash.as_str().to_owned(),
            })),
            GatewayRequest::Library {
                request:
                    request @ (LibraryRequest::SetUserGrid { .. }
                    | LibraryRequest::StepUserGrid { .. }
                    | LibraryRequest::EditUserCue { .. }
                    | LibraryRequest::AdoptCues { .. }
                    | LibraryRequest::RevertCues { .. }),
            } => {
                record.lock().unwrap().push(request.clone());
                library_ok(set.clone())
            }
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        (gw, sent)
    }

    fn set_ok() -> LibraryResponse {
        LibraryResponse::UserGridSet {
            shown: None,
            by: None,
            cues: vec![],
            cue_owner: Some(CueOwner::Imported),
            sections: Default::default(),
        }
    }

    /// The cue as the library shows it once the grid moved: not where the track was read.
    fn moved_cue() -> CueInfo {
        CueInfo {
            position_ms: 1250,
            kind: CueKind::Hot,
            label: None,
            index: Some(0),
        }
    }

    /// The library's answer to a write: this grid shows now, by this author, with the cue
    /// moved along.
    fn set_shown(first_beat_ms: i32, by: GridBy) -> LibraryResponse {
        LibraryResponse::UserGridSet {
            shown: Some(grid_at(first_beat_ms)),
            by: Some(by),
            cues: vec![moved_cue()],
            cue_owner: Some(CueOwner::Imported),
            sections: Default::default(),
        }
    }

    async fn post(gw: &FakeGateway, hash: &str, body: serde_json::Value) -> Response {
        let path = format!("/api/tracks/{hash}/grid");
        send_post_json(test_app_with(gw.addr()), &path, &body).await
    }

    async fn post_cue(gw: &FakeGateway, body: serde_json::Value) -> Response {
        send_post_json(test_app_with(gw.addr()), "/api/tracks/sha256:aa/cue", &body).await
    }

    fn user_cue_set() -> LibraryResponse {
        LibraryResponse::UserGridSet {
            shown: Some(grid_at(100)),
            by: Some(GridBy::Rekordbox),
            cues: vec![CueInfo {
                position_ms: 3100,
                kind: CueKind::Hot,
                label: None,
                index: Some(0),
            }],
            cue_owner: Some(CueOwner::Yours { adopted: None }),
            sections: Default::default(),
        }
    }

    /// The cues the browser shows, as the timeline gives them (what every cue edit echoes): a
    /// loop with its end.
    fn shown_json() -> serde_json::Value {
        json!([
            {"at_ms": 3100, "kind": "memory", "label": null, "index": null},
            {"at_ms": 1100, "kind": "hot", "label": "Drop", "index": 0},
            {"at_ms": 900, "kind": "loop", "label": null, "index": null, "end_ms": 1400},
        ])
    }

    /// `mm` and `ma`-`mh` on a selection (#250): with `to_ms` the edit is a loop to it, a hot one
    /// in the slot; the answer's loops carry their end, a hot loop its index.
    #[tokio::test]
    async fn a_cue_edit_with_an_end_is_a_loop_and_loops_answer_their_end() {
        let answer = LibraryResponse::UserGridSet {
            shown: Some(grid_at(100)),
            by: Some(GridBy::User),
            cues: vec![
                CueInfo {
                    position_ms: 3100,
                    kind: CueKind::Loop { length_ms: 2000 },
                    label: None,
                    index: Some(2),
                },
                CueInfo {
                    position_ms: 600,
                    kind: CueKind::Loop { length_ms: 500 },
                    label: None,
                    index: None,
                },
            ],
            cue_owner: Some(CueOwner::Yours { adopted: None }),
            sections: Default::default(),
        };
        let (gw, sent) = library(Some(grid_at(100)), answer);
        for (body, edit) in [
            (
                json!({"op": "hot", "slot": 2, "to_ms": 5100}),
                CueEdit::Loop {
                    slot: Some(HotSlot::new(2).unwrap()),
                    to_ms: 5100,
                },
            ),
            (
                json!({"op": "memory", "to_ms": 5100}),
                CueEdit::Loop {
                    slot: None,
                    to_ms: 5100,
                },
            ),
        ] {
            let mut body = body;
            body["at_ms"] = json!(3100);
            body["seen"] = shown_json();
            let res = post_cue(&gw, body.clone()).await;
            assert_eq!(res.status(), StatusCode::OK, "{body}");
            let reply = body_json(res).await;
            assert_eq!(
                reply["cues"],
                json!([
                    {"at_ms": 3100, "kind": "loop", "label": null, "index": 2, "end_ms": 5100},
                    {"at_ms": 600, "kind": "loop", "label": null, "index": null, "end_ms": 1100},
                ]),
                "{body}"
            );
            let sent = sent.lock().unwrap();
            let Some(LibraryRequest::EditUserCue {
                edit: sent_edit,
                position_ms,
                ..
            }) = sent.last()
            else {
                panic!("an EditUserCue, got {sent:?}");
            };
            assert_eq!((*sent_edit, *position_ms), (edit, 3100), "{body}");
        }
    }

    /// A selection of no beats: the node's refusal is a 422 the page words by its reason.
    #[tokio::test]
    async fn an_empty_loop_is_a_422_empty_loop() {
        let (gw, _) = library(
            Some(grid_at(100)),
            LibraryResponse::Error(ProtocolError::EmptyLoop),
        );
        let res = post_cue(&gw, json!({"op": "memory", "at_ms": 3100, "to_ms": 3200})).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let reply = body_json(res).await;
        assert_eq!(reply["reason"], "empty_loop");
        assert_eq!(
            reply["error"],
            "Protocol error: a loop needs at least one beat"
        );
    }

    /// A loop the browser shows must say where it ends (the node compares it); one that does not
    /// (a page opened before loops), or ends before it starts, is a 422 `stale_page` the page
    /// words, and nothing reaches the node, for a cue edit and an undo.
    #[tokio::test]
    async fn a_seen_loop_without_its_end_is_a_422() {
        let (gw, sent) = library(Some(grid_at(100)), user_cue_set());
        for seen in [
            json!([{"at_ms": 900, "kind": "loop", "label": null, "index": null}]),
            json!([{"at_ms": 900, "kind": "loop", "label": null, "index": null, "end_ms": 800}]),
        ] {
            for res in [
                post_cue(&gw, json!({"op": "memory", "at_ms": 3100, "seen": seen})).await,
                post(&gw, "sha256:aa", json!({"op": "undo", "seen": seen})).await,
            ] {
                assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{seen}");
                let reply = body_json(res).await;
                assert_eq!(reply["reason"], "stale_page", "{seen}");
                assert!(reply["error"].is_string(), "{seen}");
            }
        }
        assert!(sent.lock().unwrap().is_empty());
    }

    /// `ma`, `mm` and `d`: the browser says what it wants, where the cursor is and the cues it
    /// shows; the node finds the beat and answers the grid and the cues as they show, like a
    /// grid edit. A loop's end goes as its length.
    #[tokio::test]
    async fn a_cue_edit_says_the_cursor_and_the_cues_the_browser_shows() {
        let (gw, sent) = library(Some(grid_at(100)), user_cue_set());
        for (body, edit) in [
            (
                json!({"op": "hot", "slot": 2}),
                CueEdit::Hot(HotSlot::new(2).unwrap()),
            ),
            (json!({"op": "memory"}), CueEdit::Memory),
            // The target may be left out: the beat (`dd`).
            (
                json!({"op": "delete"}),
                CueEdit::Delete(DeleteTarget::OnBeat),
            ),
            (
                json!({"op": "delete", "target": "beat"}),
                CueEdit::Delete(DeleteTarget::OnBeat),
            ),
            (
                json!({"op": "delete", "target": "memory"}),
                CueEdit::Delete(DeleteTarget::Memory),
            ),
            (
                json!({"op": "delete", "target": {"hot": 3}}),
                CueEdit::Delete(DeleteTarget::Hot(HotSlot::new(3).unwrap())),
            ),
        ] {
            let mut body = body;
            body["at_ms"] = json!(3100);
            body["seen"] = shown_json();
            let res = post_cue(&gw, body.clone()).await;
            assert_eq!(res.status(), StatusCode::OK, "{body}");
            let reply = body_json(res).await;
            assert_eq!(reply["grid"]["first_beat_ms"], 100, "{body}");
            assert_eq!(reply["cues"][0]["at_ms"], 3100, "{body}");
            assert_eq!(reply["cues"][0]["index"], 0, "{body}");
            let sent = sent.lock().unwrap();
            let Some(LibraryRequest::EditUserCue {
                edit: sent_edit,
                position_ms,
                seen,
                ..
            }) = sent.last()
            else {
                panic!("an EditUserCue, got {sent:?}");
            };
            assert_eq!((*sent_edit, *position_ms), (edit, 3100), "{body}");
            assert_eq!(seen.len(), 3, "{body}");
            assert_eq!(seen[1].label.as_deref(), Some("Drop"));
            assert_eq!(seen[1].kind, CueKind::Hot);
            assert_eq!(seen[2].kind, CueKind::Loop { length_ms: 500 });
        }
    }

    /// The cues the browser shows may be left out (none shown); a body that is not an edit is a
    /// 422, and nothing reaches the node. There is no slot past H.
    #[tokio::test]
    async fn the_cues_shown_may_be_left_out_and_a_bad_edit_is_a_422() {
        let (gw, sent) = library(Some(grid_at(100)), user_cue_set());
        let res = post_cue(&gw, json!({"op": "memory", "at_ms": 3100})).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(matches!(
            sent.lock().unwrap().as_slice(),
            [LibraryRequest::EditUserCue { seen, .. }] if seen.is_empty()
        ));
        let mut bad = vec![
            json!({"op": "shrug", "at_ms": 3100}),
            json!({"op": "memory"}),
            json!({"op": "hot", "at_ms": 3100}),
            json!({"slot": 0, "at_ms": 3100}), // the old shape: no op
            json!({"op": "delete", "at_ms": 1, "seen": [{"at_ms": 1, "kind": "wild"}]}),
            json!({"op": "delete", "at_ms": 1, "target": "everything"}),
            json!({"op": "delete", "at_ms": 1, "target": {"hot": 8}}),
        ];
        for slot in [json!(8), json!(-1), json!("A"), json!(256)] {
            bad.push(json!({"op": "hot", "slot": slot, "at_ms": 3100}));
        }
        for body in bad {
            let res = post_cue(&gw, body.clone()).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        }
        assert_eq!(sent.lock().unwrap().len(), 1);
    }

    /// Cues that changed under the edit are a 409 with what shows now, a delete of nothing a
    /// 422, never a 200.
    #[tokio::test]
    async fn changed_cues_are_a_409_and_nothing_to_delete_a_422_never_a_200() {
        let changed = LibraryResponse::Error(ProtocolError::CueChanged(Box::new(
            library_ipc_client::ShownNow {
                shown: Some(grid_at(100)),
                by: Some(GridBy::User),
                cues: vec![moved_cue()],
                cue_owner: Some(CueOwner::Imported),
                sections: Default::default(),
            },
        )));
        let (gw, _) = library(Some(grid_at(100)), changed);
        for body in [
            json!({"op": "hot", "slot": 0, "at_ms": 3100}),
            json!({"op": "delete", "at_ms": 3100}),
        ] {
            let res = post_cue(&gw, body).await;
            assert_eq!(res.status(), StatusCode::CONFLICT);
            let reply = body_json(res).await;
            assert_eq!(reply["reason"], "cue_changed");
            assert_eq!(reply["grid"]["first_beat_ms"], 100);
            assert_eq!(reply["cues"][0]["at_ms"], 1250);
            assert!(reply["error"].is_string());
        }
        let (gw, _) = library(
            Some(grid_at(100)),
            LibraryResponse::Error(ProtocolError::NoCueHere),
        );
        let res = post_cue(&gw, json!({"op": "delete", "at_ms": 3100})).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body_json(res).await["reason"], "no_cue_here");
        let (gw, _) = library(None, LibraryResponse::Error(ProtocolError::NoGrid));
        let res = post_cue(&gw, json!({"op": "memory", "at_ms": 3100})).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body_json(res).await["reason"], "no_grid");
    }

    /// #250 C4: `{"op": "adopt"}` and `{"op": "revert"}` send what the browser shows, and answer
    /// `{grid, cues, cue_owner}`, the adopted owner in the contract's shape (`at_ms`: Unix epoch
    /// milliseconds, UTC).
    #[tokio::test]
    async fn adopt_and_revert_send_the_cues_shown_and_answer_whose_they_are() {
        // 2026-12-28 10:00 UTC, as the library sends it over IPC.
        let owner: CueOwner = serde_json::from_value(
            json!({"by": "user", "from": "rekordbox", "at_ms": 1_798_452_000_000_i64}),
        )
        .unwrap();
        assert!(matches!(owner, CueOwner::Yours { adopted: Some(_) }));
        let adopted = LibraryResponse::UserGridSet {
            shown: Some(grid_at(100)),
            by: Some(GridBy::Rekordbox),
            cues: vec![moved_cue()],
            cue_owner: Some(owner),
            sections: Default::default(),
        };
        let (gw, sent) = library(Some(grid_at(100)), adopted);
        let res = post_cue(&gw, json!({"op": "adopt", "seen": shown_json()})).await;
        assert_eq!(res.status(), StatusCode::OK);
        let reply = body_json(res).await;
        assert_eq!(
            reply["cue_owner"],
            json!({"by": "user", "from": "rekordbox", "at_ms": 1_798_452_000_000_i64})
        );
        assert_eq!(reply["cues"][0]["at_ms"], 1250);
        assert_eq!(reply["grid"]["first_beat_ms"], 100);
        let res = post_cue(&gw, json!({"op": "revert", "seen": shown_json()})).await;
        assert_eq!(res.status(), StatusCode::OK);
        let sent = sent.lock().unwrap().clone();
        match sent.as_slice() {
            [LibraryRequest::AdoptCues { hash, seen }, LibraryRequest::RevertCues { seen: again, .. }] =>
            {
                assert_eq!(hash.as_str(), "sha256:aa");
                assert_eq!(seen.len(), 3);
                assert_eq!(seen[2].kind, CueKind::Loop { length_ms: 500 });
                assert_eq!(again, seen);
            }
            other => panic!("one AdoptCues and one RevertCues, got {other:?}"),
        }
    }

    /// The other two owners in the contract's shape, in a grid edit's answer too.
    #[tokio::test]
    async fn every_grid_and_cue_answer_says_whose_the_cues_are() {
        for (owner, wire) in [
            (CueOwner::Imported, json!({"by": "imported"})),
            (CueOwner::Yours { adopted: None }, json!({"by": "user"})),
        ] {
            let answer = LibraryResponse::UserGridSet {
                shown: Some(grid_at(100)),
                by: Some(GridBy::User),
                cues: vec![],
                cue_owner: Some(owner),
                sections: Default::default(),
            };
            let (gw, _) = library(Some(grid_at(100)), answer);
            let res = post(&gw, "sha256:aa", json!({"op": "undo", "expect": seen(100)})).await;
            assert_eq!(body_json(res).await["cue_owner"], wire);
            let res = post_cue(&gw, json!({"op": "memory", "at_ms": 3100})).await;
            assert_eq!(body_json(res).await["cue_owner"], wire);
        }
    }

    /// A stale adoption or revert is a 409 with what shows and whose it is; nothing to adopt or
    /// revert is a 422, never a 200.
    #[tokio::test]
    async fn a_stale_adopt_is_a_409_and_nothing_to_adopt_or_revert_a_422() {
        let changed = LibraryResponse::Error(ProtocolError::CueChanged(Box::new(
            library_ipc_client::ShownNow {
                shown: Some(grid_at(100)),
                by: Some(GridBy::Rekordbox),
                cues: vec![moved_cue()],
                cue_owner: Some(CueOwner::Imported),
                sections: Default::default(),
            },
        )));
        let (gw, _) = library(Some(grid_at(100)), changed);
        for op in ["adopt", "revert"] {
            let res = post_cue(&gw, json!({"op": op, "seen": []})).await;
            assert_eq!(res.status(), StatusCode::CONFLICT, "{op}");
            let reply = body_json(res).await;
            assert_eq!(reply["reason"], "cue_changed");
            assert_eq!(reply["cue_owner"], json!({"by": "imported"}));
            assert_eq!(reply["cues"][0]["at_ms"], 1250);
        }
        for (refusal, op, reason) in [
            (ProtocolError::NothingToAdopt, "adopt", "nothing_to_adopt"),
            (ProtocolError::NotRekordbox, "adopt", "not_rekordbox"),
            (ProtocolError::NoGrid, "adopt", "no_grid"),
            (ProtocolError::NotAdopted, "revert", "not_adopted"),
        ] {
            let (gw, _) = library(Some(grid_at(100)), LibraryResponse::Error(refusal));
            let res = post_cue(&gw, json!({"op": op})).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{op}");
            let reply = body_json(res).await;
            assert_eq!(reply["reason"], reason);
            assert!(reply["error"].is_string());
        }
    }

    #[tokio::test]
    async fn a_nudge_sends_the_shifted_grid_expecting_the_one_shown() {
        let (gw, sent) = library(Some(grid_at(100)), set_shown(-150, GridBy::User));
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "nudge", "ms": -250, "expect": seen(100)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        // The grid the library says shows now, as the timeline gives it: its lines inside the
        // 5 s track, `by` included.
        assert_eq!(body["grid"]["first_beat_ms"], -150);
        assert_eq!(body["grid"]["by"], "user");
        assert_eq!(body["grid"]["bpm_hundredths"], 12000);
        assert_eq!(body["grid"]["beats_ms"][0], 350);
        // The cues follow their beats (ADR-059 §3): the library's answer carries them as they
        // show with the new grid (not where the track was read), as the timeline gives them.
        assert_eq!(body["cues"][0]["at_ms"], 1250);
        assert_eq!(body["cues"][0]["kind"], "hot");
        // One read of the track, before the write; none after it.
        assert_eq!(
            gw.requests()
                .iter()
                .filter(|r| matches!(
                    r,
                    GatewayRequest::Library {
                        request: LibraryRequest::GetTrack { .. }
                    }
                ))
                .count(),
            1
        );
        let sent = sent.lock().unwrap();
        let [LibraryRequest::SetUserGrid { grid, expect, .. }] = sent.as_slice() else {
            panic!("one SetUserGrid, got {sent:?}");
        };
        // Beat 0 now lies before the track: a negative anchor is a grid.
        assert_eq!(grid.map(|g| g.first_beat_ms), Some(-150));
        assert_eq!(expect.map(|g| g.first_beat_ms), Some(100));
    }

    /// The grid the library was asked to write, and the one it was told to expect.
    fn written(sent: &Arc<Mutex<Vec<LibraryRequest>>>) -> (BeatGridInfo, Option<BeatGridInfo>) {
        let sent = sent.lock().unwrap();
        let [LibraryRequest::SetUserGrid {
            grid: Some(grid),
            expect,
            ..
        }] = sent.as_slice()
        else {
            panic!("one SetUserGrid with a grid, got {sent:?}");
        };
        (*grid, *expect)
    }

    #[tokio::test]
    async fn a_refused_edit_carries_the_cues_as_they_show_now() {
        let (gw, _) = library(Some(grid_at(100)), set_ok());
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "nudge", "ms": 1, "expect": seen(99)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(res).await["cues"][0]["at_ms"], 1200);
    }

    /// ADR-069: a page that sends only the legacy fields has not seen a fine grid's sub-ms
    /// anchor. Its edit is refused with 409 (and sends nothing), until it echoes the fine keys.
    #[tokio::test]
    async fn a_legacy_only_expect_against_a_fine_shown_grid_is_refused_and_sends_nothing() {
        let fine = BeatGridInfo::from_lattice(
            &grid_at(100).grid().unwrap().with_first_beat_ns(100_300_000),
        );
        let (gw, sent) = library(Some(fine), set_shown(100, GridBy::User));
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "nudge", "ms": 1, "expect": seen(100)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(res).await["grid"]["first_beat_ns"], 100_300_000);
        assert!(sent.lock().unwrap().is_empty(), "nothing is written");
        // The same edit with the fine keys echoed is the grid shown.
        let mut saw = seen(100);
        saw["nano_bpm"] = json!(120_000_000_000_u64);
        saw["first_beat_ns"] = json!(100_300_000);
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "nudge", "ms": 1, "expect": saw}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(sent.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_bar_start_snaps_to_the_beat_and_moves_beat_one_at_most_half_a_bar() {
        // Beats every 500 ms from 100: 1 620 ms is nearest beat 3 (1 600 ms), a beat before
        // the bar start at beat 4, so beat 1 moves back one beat; no beat moves.
        let (gw, sent) = library(Some(grid_at(100)), set_shown(100, GridBy::User));
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "bar", "at_ms": 1620, "expect": seen(100)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let (grid, expect) = written(&sent);
        assert_eq!((grid.first_beat_ms, grid.beat_one), (100, -1));
        assert_eq!(expect, Some(grid_at(100)));
    }

    #[tokio::test]
    async fn a_phrase_start_makes_the_beat_under_the_cursor_beat_one() {
        let (gw, sent) = library(Some(grid_at(100)), set_shown(100, GridBy::User));
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "phrase", "at_ms": 1620, "expect": seen(100)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let (grid, _) = written(&sent);
        assert_eq!((grid.first_beat_ms, grid.beat_one), (100, 3));
        assert_eq!(grid.bpm, grid_at(100).bpm);
    }

    /// #311, Gloria-like: 130 BPM, 4/4, beat 0 at 460.385 ms, so the lattice's beat -1 falls at
    /// -1.153 ms, more than `BEAT_TOLERANCE_NS` before the track: the editor doesn't show it.
    /// Beat 1 is on beat `beat_one`.
    fn hidden_beat_grid(beat_one: i32) -> BeatGridInfo {
        let grid = BeatGridInfo::new(460, Bpm::from_u32(130).unwrap(), 4)
            .grid()
            .unwrap()
            .with_first_beat_ns(460_385_000);
        assert_eq!(
            grid.first_beat_in_track(),
            0,
            "beat -1 is outside the track"
        );
        assert_eq!(grid.nearest_beat_number(0), -1, "beat -1 is nearest 0 ms");
        BeatGridInfo {
            beat_one,
            ..BeatGridInfo::from_lattice(&grid)
        }
    }

    /// The grid that `op` at 0:00 on [`hidden_beat_grid`] with beat 1 on `beat_one` asks the
    /// library to write.
    async fn edit_at_zero_on_the_hidden_beat_grid(op: &str, beat_one: i32) -> BeatGridInfo {
        let (gw, sent) = library(
            Some(hidden_beat_grid(beat_one)),
            set_shown(460, GridBy::User),
        );
        let saw = json!({
            "first_beat_ms": 460, "bpm_hundredths": 13000, "beats_per_bar": 4,
            "nano_bpm": 130_000_000_000_u64, "first_beat_ns": 460_385_000_i64,
            "beat_one": beat_one,
        });
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": op, "at_ms": 0, "expect": saw}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        written(&sent).0
    }

    #[tokio::test]
    async fn a_bar_start_at_0_with_a_hidden_beat_before_the_track_starts_on_the_beat_shown() {
        // Beat 1 on beat 1: a bar start on beat 0 moves it back one beat; on the hidden beat -1
        // it would move two beats on, to beat 3.
        let grid = edit_at_zero_on_the_hidden_beat_grid("bar", 1).await;
        // The bar starts on beat 0 at 460 ms, the first the editor shows, not on beat -1.
        assert_eq!((grid.first_beat_ms, grid.beat_one), (460, 0));
    }

    #[tokio::test]
    async fn a_phrase_start_at_0_with_a_hidden_beat_before_the_track_is_the_beat_shown() {
        let grid = edit_at_zero_on_the_hidden_beat_grid("phrase", 2).await;
        // Beat 1 is the beat at 460 ms, not the hidden one at -1.15 ms.
        assert_eq!((grid.first_beat_ms, grid.beat_one), (460, 0));
    }

    #[tokio::test]
    async fn an_edit_expects_beat_one_too_and_a_nudge_keeps_it() {
        let shown = BeatGridInfo {
            beat_one: 3,
            ..grid_at(100)
        };
        let (gw, sent) = library(Some(shown), set_shown(100, GridBy::User));
        // Beat 1 was not where the browser saw it.
        let stale = json!({"op": "phrase", "at_ms": 0, "expect": seen(100)});
        let res = post(&gw, "sha256:aa", stale).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        assert_eq!(body_json(res).await["grid"]["beat_one"], 3);
        assert!(sent.lock().unwrap().is_empty());
        let mut saw = seen(100);
        saw["beat_one"] = json!(3);
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "nudge", "ms": 5, "expect": saw}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let (grid, _) = written(&sent);
        assert_eq!((grid.first_beat_ms, grid.beat_one), (105, 3));
    }

    #[tokio::test]
    async fn a_bar_or_phrase_edit_of_a_changed_or_missing_grid_is_refused_and_writes_nothing() {
        let (gw, sent) = library(Some(grid_at(100)), set_ok());
        for op in ["bar", "phrase"] {
            let res = post(
                &gw,
                "sha256:aa",
                json!({"op": op, "at_ms": 600, "expect": seen(99)}),
            )
            .await;
            assert_eq!(res.status(), StatusCode::CONFLICT, "{op}");
            assert_eq!(body_json(res).await["reason"], "grid_changed");
            // No position is no edit.
            let res = post(&gw, "sha256:aa", json!({"op": op, "expect": seen(100)})).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{op}");
        }
        let (gw2, sent2) = library(None, set_ok());
        for op in ["bar", "phrase"] {
            let res = post(
                &gw2,
                "sha256:aa",
                json!({"op": op, "at_ms": 600, "expect": null}),
            )
            .await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{op}");
            assert_eq!(body_json(res).await["reason"], "no_grid");
        }
        assert!(sent.lock().unwrap().is_empty() && sent2.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_revert_sends_no_grid_and_names_what_the_browser_saw() {
        let (gw, sent) = library(Some(grid_at(100)), set_shown(40, GridBy::Rekordbox));
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "revert", "expect": seen(100)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(body["grid"]["first_beat_ms"], 40);
        assert_eq!(body["grid"]["by"], "rekordbox");
        let sent = sent.lock().unwrap();
        let [LibraryRequest::SetUserGrid {
            grid: None,
            expect: Some(e),
            ..
        }] = sent.as_slice()
        else {
            panic!("a revert, got {sent:?}");
        };
        assert_eq!(e.first_beat_ms, 100);
    }

    #[tokio::test]
    async fn a_nudge_of_a_grid_that_changed_is_409_with_the_grid_shown_and_writes_nothing() {
        let (gw, sent) = library(Some(grid_at(100)), set_ok());
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "nudge", "ms": 1, "expect": seen(99)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        let body = body_json(res).await;
        assert_eq!(body["reason"], "grid_changed");
        assert_eq!(body["grid"]["first_beat_ms"], 100);
        assert!(sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_librarys_refusal_of_a_stale_revert_is_409_with_the_grid_shown() {
        let changed = LibraryResponse::Error(ProtocolError::GridChanged(Box::new(
            library_ipc_client::ShownNow {
                shown: Some(grid_at(100)),
                by: Some(GridBy::Rekordbox),
                cues: vec![moved_cue()],
                cue_owner: Some(CueOwner::Imported),
                sections: Default::default(),
            },
        )));
        let (gw, _) = library(Some(grid_at(100)), changed);
        let res = post(&gw, "sha256:aa", json!({"op": "revert", "expect": seen(7)})).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        let body = body_json(res).await;
        assert_eq!(body["reason"], "grid_changed");
        assert_eq!(body["grid"]["by"], "rekordbox", "by comes from the refusal");
        assert_eq!(body["grid"]["first_beat_ms"], 100);
        assert_eq!(
            body["cues"][0]["at_ms"], 1250,
            "the cues come from the refusal"
        );
    }

    #[tokio::test]
    async fn a_nudge_with_no_grid_is_422_no_grid() {
        let (gw, sent) = library(None, set_ok());
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "nudge", "ms": 1, "expect": null}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body_json(res).await["reason"], "no_grid");
        assert!(sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_revert_the_library_refuses_as_no_grid_is_422() {
        let refused = LibraryResponse::Error(ProtocolError::NoGrid);
        let (gw, _) = library(None, refused);
        let res = post(&gw, "sha256:aa", json!({"op": "revert", "expect": null})).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body_json(res).await["reason"], "no_grid");
    }

    #[tokio::test]
    async fn a_revert_that_would_leave_no_grid_is_422_nothing_beneath() {
        let refused = LibraryResponse::Error(ProtocolError::NothingBeneath);
        let (gw, _) = library(Some(grid_at(100)), refused);
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "revert", "expect": seen(100)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body_json(res).await["reason"], "nothing_beneath");
    }

    #[tokio::test]
    async fn undo_and_redo_ask_the_node_for_the_step_naming_the_grid_seen() {
        for (op, step) in [("undo", GridStep::Undo), ("redo", GridStep::Redo)] {
            let (gw, sent) = library(Some(grid_at(100)), set_shown(40, GridBy::Rekordbox));
            let cues = json!([{"at_ms": 1100, "kind": "hot", "index": 0}]);
            let body = json!({"op": op, "expect": seen(100), "seen": cues});
            let res = post(&gw, "sha256:aa", body).await;
            assert_eq!(res.status(), StatusCode::OK, "{op}");
            let body = body_json(res).await;
            // What the node says shows now, with its cues, as for any edit.
            assert_eq!(body["grid"]["first_beat_ms"], 40, "{op}");
            assert_eq!(body["grid"]["by"], "rekordbox", "{op}");
            assert_eq!(body["cues"][0]["at_ms"], 1250, "{op}");
            let sent = sent.lock().unwrap();
            let [LibraryRequest::StepUserGrid {
                step: sent_step,
                expect: Some(e),
                seen: sent_seen,
                ..
            }] = sent.as_slice()
            else {
                panic!("one StepUserGrid, got {sent:?}");
            };
            assert_eq!((*sent_step, e.first_beat_ms), (step, 100), "{op}");
            // The cues the browser shows travel with the step, to be compared with the node's.
            assert_eq!(sent_seen.len(), 1, "{op}");
            assert_eq!(sent_seen[0].position_ms, 1100, "{op}");
        }
    }

    #[tokio::test]
    async fn the_ends_of_the_history_are_422_with_their_reason() {
        for (op, error, reason) in [
            ("undo", ProtocolError::NothingToUndo, "nothing_to_undo"),
            ("redo", ProtocolError::NothingToRedo, "nothing_to_redo"),
        ] {
            let (gw, _) = library(Some(grid_at(100)), LibraryResponse::Error(error));
            let res = post(&gw, "sha256:aa", json!({"op": op, "expect": seen(100)})).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{op}");
            assert_eq!(body_json(res).await["reason"], reason, "{op}");
        }
    }

    #[tokio::test]
    async fn an_undo_of_a_grid_that_changed_is_409_with_the_grid_shown() {
        let changed = LibraryResponse::Error(ProtocolError::GridChanged(Box::new(
            library_ipc_client::ShownNow {
                shown: Some(grid_at(100)),
                by: Some(GridBy::User),
                cues: vec![moved_cue()],
                cue_owner: Some(CueOwner::Imported),
                sections: Default::default(),
            },
        )));
        let (gw, _) = library(Some(grid_at(100)), changed);
        let res = post(&gw, "sha256:aa", json!({"op": "undo", "expect": seen(7)})).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        let body = body_json(res).await;
        assert_eq!(body["reason"], "grid_changed");
        assert_eq!(body["grid"]["first_beat_ms"], 100);
        assert_eq!(body["cues"][0]["at_ms"], 1250);
    }

    #[tokio::test]
    async fn an_undo_against_cues_that_changed_is_409_with_the_cues_shown() {
        let changed = LibraryResponse::Error(ProtocolError::CueChanged(Box::new(
            library_ipc_client::ShownNow {
                shown: Some(grid_at(100)),
                by: Some(GridBy::User),
                cues: vec![moved_cue()],
                cue_owner: Some(CueOwner::Imported),
                sections: Default::default(),
            },
        )));
        let (gw, _) = library(Some(grid_at(100)), changed);
        let body = json!({"op": "undo", "expect": seen(100), "seen": []});
        let res = post(&gw, "sha256:aa", body).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
        let body = body_json(res).await;
        assert_eq!(body["reason"], "cue_changed");
        assert_eq!(body["cues"][0]["at_ms"], 1250);
    }

    #[tokio::test]
    async fn an_unknown_track_is_404() {
        let (gw, _) = library(Some(grid_at(100)), set_ok());
        let res = post(
            &gw,
            "sha256:nope",
            json!({"op": "revert", "expect": seen(100)}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_body_that_is_not_an_edit_is_422_and_writes_nothing() {
        let (gw, sent) = library(Some(grid_at(100)), set_ok());
        for body in [
            json!({"op": "shrug"}),
            json!({"op": "nudge"}),
            json!({"op": "nudge", "ms": "a lot"}),
            json!({"op": "nudge", "ms": 1, "expect": {"first_beat_ms": 1}}),
            json!({"op": "half_beat", "dir": 1}), // gone: the editor nudges in ms
        ] {
            let res = post(&gw, "sha256:aa", body.clone()).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        }
        // A tempo that is no tempo is as bad a body.
        let res = post(
            &gw,
            "sha256:aa",
            json!({"op": "revert", "expect": {"first_beat_ms": 1, "bpm_hundredths": 0, "beats_per_bar": 4}}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(sent.lock().unwrap().is_empty());
    }

    // ---- #305: your own phrases ------------------------------------------------------------

    /// Gloria-like: 130 BPM, bar 1 on beat 0 at 0 ms, 185 s long.
    fn gloria_grid() -> BeatGridInfo {
        BeatGridInfo::new(0, Bpm::from_u32(130).unwrap(), 4)
    }

    fn gloria_seen() -> serde_json::Value {
        json!({"first_beat_ms": 0, "bpm_hundredths": 13000, "beats_per_bar": 4})
    }

    /// Drops on `beats` as the browser sends them back: `[{beat, kind}]`.
    fn seen_drops(beats: &[i32]) -> serde_json::Value {
        json!(beats
            .iter()
            .map(|b| json!({"beat": b, "kind": "drop"}))
            .collect::<Vec<_>>())
    }

    /// Drops on `beats`, as the library holds them; none for none.
    fn drops(beats: &[i32]) -> Option<library_ipc_client::Sections> {
        let list: Vec<serde_json::Value> = beats
            .iter()
            .map(|b| json!({"beat": b, "kind": "drop"}))
            .collect();
        (!beats.is_empty()).then(|| serde_json::from_value(json!(list)).unwrap())
    }

    /// A library holding Gloria with Drops on `shown`; `answer` answers every `EditSections`
    /// and `StepUserGrid` (and is told what was sent).
    fn gloria_library(
        shown: &[i32],
        answer: LibraryResponse,
    ) -> (FakeGateway, Arc<Mutex<Vec<LibraryRequest>>>) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&sent);
        let mut track = track_with(Some(gloria_grid()), Some(GridBy::Rekordbox));
        track.duration = Some(DurationSeconds::new(185));
        track.sections = drops(shown);
        let gw = FakeGateway::start(move |req| match req {
            GatewayRequest::Library {
                request: LibraryRequest::GetTrack { .. },
            } => library_ok(LibraryResponse::Track(Box::new(track.clone()))),
            GatewayRequest::Library {
                request:
                    request
                    @ (LibraryRequest::EditSections { .. } | LibraryRequest::StepUserGrid { .. }),
            } => {
                record.lock().unwrap().push(request.clone());
                library_ok(answer.clone())
            }
            other => GatewayResponse::Error {
                message: format!("unexpected {other:?}"),
            },
        });
        (gw, sent)
    }

    fn gloria_shown(beats: &[i32]) -> LibraryResponse {
        LibraryResponse::UserGridSet {
            shown: Some(gloria_grid()),
            by: Some(GridBy::Rekordbox),
            cues: vec![],
            cue_owner: Some(CueOwner::Imported),
            sections: drops(beats),
        }
    }

    async fn post_sections(gw: &FakeGateway, body: serde_json::Value) -> Response {
        send_post_json(
            test_app_with(gw.addr()),
            "/api/tracks/sha256:aa/sections",
            &body,
        )
        .await
    }

    /// The done-check on Gloria: place a Drop at beat 272, then one at 336. Each place sends
    /// the cursor, the kind and what the browser shows; the answer's guides reset at each start,
    /// and bar 1's guide at 256 (118 154 ms) stays: nothing is forced away.
    #[tokio::test]
    async fn placing_drops_at_272_and_336_on_gloria_sets_the_guides_by_hand() {
        let (gw, sent) = gloria_library(&[], gloria_shown(&[272]));
        let res = post_sections(
            &gw,
            json!({"op": "place", "at_ms": 125_600, "kind": "drop", "expect": gloria_seen(), "sections": []}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(
            body["sections"],
            json!([{"beat": 272, "at_ms": 125_538, "kind": "drop"}])
        );
        assert_eq!(
            body["grid"]["phrases_ms"],
            json!([0, 29_538, 59_077, 88_615, 118_154, 125_538, 155_077, 184_615])
        );
        assert_eq!(body["cue_owner"], json!({"by": "imported"}));
        assert!(matches!(
            sent.lock().unwrap().as_slice(),
            [LibraryRequest::EditSections {
                edit: SectionEdit::Place { position_ms: 125_600, kind: SectionKind::Drop },
                expect: Some(_),
                sections,
                ..
            }] if sections.is_none()
        ));

        let (gw, sent) = gloria_library(&[272], gloria_shown(&[272, 336]));
        let res = post_sections(
            &gw,
            json!({"op": "place", "at_ms": 155_100, "kind": "drop", "expect": gloria_seen(), "sections": seen_drops(&[272])}),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = body_json(res).await;
        assert_eq!(
            body["sections"],
            json!([
                {"beat": 272, "at_ms": 125_538, "kind": "drop"},
                {"beat": 336, "at_ms": 155_077, "kind": "drop"},
            ])
        );
        // Bar 1's every 16 bars up to 272, then 272 and 336 and every 16 bars from 336.
        assert_eq!(
            body["grid"]["phrases_ms"],
            json!([0, 29_538, 59_077, 88_615, 118_154, 125_538, 155_077, 184_615])
        );
        assert!(matches!(
            sent.lock().unwrap().as_slice(),
            [LibraryRequest::EditSections { sections, .. }] if *sections == drops(&[272])
        ));
    }

    /// Remove and tail travel with the cursor, and a pull is a negative count.
    #[tokio::test]
    async fn remove_and_tail_send_the_cursor_and_the_starts_shown() {
        let (gw, sent) = gloria_library(&[272, 336], gloria_shown(&[272]));
        for body in [
            json!({"op": "remove", "at_ms": 160_000, "expect": gloria_seen(), "sections": seen_drops(&[272, 336])}),
            json!({"op": "tail", "at_ms": 100_000, "bars": -1, "expect": gloria_seen(), "sections": seen_drops(&[272, 336])}),
        ] {
            let res = post_sections(&gw, body.clone()).await;
            assert_eq!(res.status(), StatusCode::OK, "{body}");
        }
        let sent = sent.lock().unwrap();
        assert!(matches!(
            sent.as_slice(),
            [
                LibraryRequest::EditSections { edit: SectionEdit::Remove { position_ms: 160_000 }, sections: a, .. },
                LibraryRequest::EditSections { edit: SectionEdit::Tail { position_ms: 100_000, bars }, sections: b, .. },
            ] if bars.get() == -1 && *a == drops(&[272, 336]) && *b == drops(&[272, 336])
        ));
    }

    /// Every refusal has its status and its code in `reason`, never a 200; a change says what
    /// shows now, its sections with it.
    #[tokio::test]
    async fn every_refusal_of_a_sections_edit_has_its_status_and_reason() {
        let now = |by| {
            Box::new(library_ipc_client::ShownNow {
                shown: Some(gloria_grid()),
                by: Some(by),
                cues: vec![],
                cue_owner: Some(CueOwner::Imported),
                sections: drops(&[272]),
            })
        };
        for (error, status, reason) in [
            (
                ProtocolError::SectionsChanged(now(GridBy::Rekordbox)),
                StatusCode::CONFLICT,
                "sections_changed",
            ),
            (
                ProtocolError::GridChanged(now(GridBy::User)),
                StatusCode::CONFLICT,
                "grid_changed",
            ),
            (
                ProtocolError::NoGrid,
                StatusCode::UNPROCESSABLE_ENTITY,
                "no_grid",
            ),
            (
                ProtocolError::WouldCross,
                StatusCode::UNPROCESSABLE_ENTITY,
                "would_cross",
            ),
            (
                ProtocolError::NoNextStart,
                StatusCode::UNPROCESSABLE_ENTITY,
                "no_next_start",
            ),
            (
                ProtocolError::NoPhrase,
                StatusCode::UNPROCESSABLE_ENTITY,
                "no_phrase",
            ),
            (
                ProtocolError::NoLength,
                StatusCode::UNPROCESSABLE_ENTITY,
                "no_length",
            ),
        ] {
            let (gw, _) = gloria_library(&[], LibraryResponse::Error(error));
            let res = post_sections(
                &gw,
                json!({"op": "tail", "at_ms": 88_600, "bars": 4, "expect": gloria_seen()}),
            )
            .await;
            assert_eq!(res.status(), status, "{reason}");
            let body = body_json(res).await;
            assert_eq!(body["reason"], reason);
            assert!(body["error"].is_string(), "{body}");
            if status == StatusCode::CONFLICT {
                assert_eq!(
                    body["sections"],
                    json!([{"beat": 272, "at_ms": 125_538, "kind": "drop"}]),
                    "{reason}"
                );
                assert_eq!(
                    body["grid"]["phrases_ms"],
                    json!([0, 29_538, 59_077, 88_615, 118_154, 125_538, 155_077, 184_615]),
                    "{reason}"
                );
            }
        }
    }

    /// The browser says the kinds it shows, so the node can tell a kind changed under the edit.
    #[tokio::test]
    async fn the_sections_shown_travel_with_their_kinds() {
        let (gw, sent) = gloria_library(&[272], gloria_shown(&[272]));
        let body = json!({
            "op": "tail", "at_ms": 100_000, "bars": 1, "expect": gloria_seen(),
            "sections": [{"beat": 272, "kind": "breakdown"}],
        });
        let res = post_sections(&gw, body).await;
        assert_eq!(res.status(), StatusCode::OK);
        let want: Option<library_ipc_client::Sections> =
            Some(serde_json::from_value(json!([{"beat": 272, "kind": "breakdown"}])).unwrap());
        assert!(matches!(
            sent.lock().unwrap().as_slice(),
            [LibraryRequest::EditSections { sections, .. }] if *sections == want
        ));
    }

    #[tokio::test]
    async fn a_sections_body_that_is_not_an_edit_is_422_and_sends_nothing() {
        let (gw, sent) = gloria_library(&[], gloria_shown(&[]));
        for body in [
            json!({"op": "tail", "at_ms": 88_600, "bars": 0}),
            json!({"op": "tail", "at_ms": 88_600}),
            json!({"op": "place", "at_ms": 88_600}),
            json!({"op": "place", "at_ms": 88_600, "kind": "verse"}),
            json!({"op": "remove"}),
            json!({"op": "remove", "at_ms": 1, "sections": [272]}),
            json!({"op": "name", "at_ms": 88_600}),
        ] {
            let res = post_sections(&gw, body.clone()).await;
            assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        }
        assert!(sent.lock().unwrap().is_empty());
    }

    /// `u` and `U` are computed from the starts too: the browser's travel with the step.
    #[tokio::test]
    async fn undo_sends_the_starts_shown() {
        let (gw, sent) = gloria_library(&[272, 336], gloria_shown(&[]));
        let body = json!({"op": "undo", "expect": gloria_seen(), "seen": [], "sections": seen_drops(&[272, 336])});
        let res = post(&gw, "sha256:aa", body).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_json(res).await["sections"], json!([]));
        assert!(matches!(
            sent.lock().unwrap().as_slice(),
            [LibraryRequest::StepUserGrid { sections, .. }] if *sections == drops(&[272, 336])
        ));
    }
}
