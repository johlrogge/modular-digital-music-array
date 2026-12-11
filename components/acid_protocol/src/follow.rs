//! Following a log: the one loop that brings a copy of an ACID log up to date.
//!
//! A copy (the file replica, a fold in memory) holds a [`LogPosition`] and a [`LogSink`] that
//! takes the lines. [`follow`] reads pages after the position, pinned to the last line held,
//! and hands them to the sink. A log that was replaced or rewritten (a new epoch, or the pinned
//! line gone) makes the sink start over, once; a second time means the log is not holding
//! still. Pure: the read is a closure and the sink a trait, so nothing here touches I/O.

use crate::{cursor_from_offset, line_digest, LinePin, PinnedRead};

/// Where a copy of a log stands: the log's identity and how much of it is held.
///
/// The one piece of state: the cursor and the pin are derived from it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogPosition {
    epoch: Option<String>,
    lines: usize,
    last_line_sha256: Option<String>,
}

impl LogPosition {
    /// Nothing held, and no log seen yet.
    pub fn empty() -> Self {
        Self::default()
    }

    /// A copy that holds `lines` lines of the log `epoch`, the last with digest
    /// `last_line_sha256` (`None` for no lines).
    pub fn held(epoch: Option<String>, lines: usize, last_line_sha256: Option<String>) -> Self {
        Self {
            epoch,
            lines,
            last_line_sha256: last_line_sha256.filter(|_| lines > 0),
        }
    }

    /// The identity of the log held, once it has answered.
    pub fn epoch(&self) -> Option<&str> {
        self.epoch.as_deref()
    }

    /// How many lines are held.
    pub fn lines(&self) -> usize {
        self.lines
    }

    /// Where the next page starts; `None` before any line is held.
    pub fn cursor(&self) -> Option<String> {
        (self.lines > 0).then(|| cursor_from_offset(self.lines))
    }

    /// The last line held, for the node to check it is still there.
    pub fn pin(&self) -> Option<LinePin> {
        let sha256 = self.last_line_sha256.clone()?;
        Some(LinePin {
            line: self.lines - 1,
            sha256,
        })
    }

    fn advance(&mut self, epoch: String, lines: &[String]) {
        if let Some(last) = lines.last() {
            self.last_line_sha256 = Some(line_digest(last));
        }
        self.lines += lines.len();
        self.epoch = Some(epoch);
    }
}

/// What a copy does with the lines of a log.
pub trait LogSink {
    type Error;

    /// Throw everything held away: the log was replaced or rewritten.
    fn reset(&mut self) -> Result<(), Self::Error>;

    /// Take the next lines of the log `epoch`, which follow the ones already held.
    fn append(&mut self, epoch: &str, lines: &[String]) -> Result<(), Self::Error>;

    /// The log answered and is empty: its identity is `epoch`. For a sink that keeps it.
    fn note_epoch(&mut self, _epoch: &str) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// What a completed [`follow`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FollowReport {
    /// Lines appended, since the last reset if there was one.
    pub added: usize,
    /// The sink was thrown away and refilled (divergence or a new epoch).
    pub reset: bool,
}

/// Why a [`follow`] did not complete. `R` is the read's error, `S` the sink's.
#[derive(Debug, PartialEq, Eq)]
pub enum FollowError<R, S> {
    /// The node sent no epoch (it predates versioned logs), so its lines cannot be verified.
    Unversioned,
    /// The log had to be started over twice in one follow: it is not holding still.
    Unstable,
    Read(R),
    Sink(S),
}

/// What a caller says of a follow that did not complete, whichever log it was.
impl<R: std::fmt::Display, S: std::fmt::Display> std::fmt::Display for FollowError<R, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unversioned => {
                f.write_str("the fact store is older than this library: upgrade mdma-acid")
            }
            Self::Unstable => f.write_str("the log kept changing while it was read; try again"),
            Self::Read(e) => e.fmt(f),
            Self::Sink(e) => e.fmt(f),
        }
    }
}

/// Bring the copy in `sink`, at `position`, up to date: read pages of `page_lines` lines after
/// the position, pinned to its last line, until the log's `total_lines` are held.
///
/// A new epoch or a diverged pin resets the sink and starts again from line 0, at most once
/// per call ([`FollowError::Unstable`] after that). A page that is short but is not the end of
/// the log is followed by another read.
pub fn follow<R, S: LogSink>(
    position: &mut LogPosition,
    page_lines: usize,
    mut read: impl FnMut(Option<String>, usize, Option<LinePin>) -> Result<PinnedRead, R>,
    sink: &mut S,
) -> Result<FollowReport, FollowError<R, S::Error>> {
    let mut report = FollowReport {
        added: 0,
        reset: false,
    };
    let restart = |position: &mut LogPosition, report: &mut FollowReport, sink: &mut S| {
        if report.reset {
            return Err(FollowError::Unstable);
        }
        sink.reset().map_err(FollowError::Sink)?;
        *position = LogPosition::empty();
        *report = FollowReport {
            added: 0,
            reset: true,
        };
        Ok(())
    };
    loop {
        let page =
            read(position.cursor(), page_lines, position.pin()).map_err(FollowError::Read)?;
        match page {
            PinnedRead::Unversioned => return Err(FollowError::Unversioned),
            PinnedRead::Diverged { .. } => restart(position, &mut report, sink)?,
            PinnedRead::Chunk {
                lines,
                epoch,
                total_lines,
                ..
            } => {
                if position.epoch().is_some_and(|held| held != epoch) {
                    restart(position, &mut report, sink)?;
                    continue;
                }
                if lines.is_empty() {
                    if position.epoch().is_none() {
                        sink.note_epoch(&epoch).map_err(FollowError::Sink)?;
                        position.epoch = Some(epoch);
                    }
                    return Ok(report);
                }
                sink.append(&epoch, &lines).map_err(FollowError::Sink)?;
                position.advance(epoch, &lines);
                report.added += lines.len();
                if position.lines >= total_lines {
                    return Ok(report);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::offset_from_cursor;
    use pretty_assertions::assert_eq;

    /// A log held by the test, answering pinned reads the way ACID does.
    struct FakeLog {
        epoch: String,
        lines: Vec<String>,
        /// Lines per page at most, whatever the caller asked for.
        page: usize,
        reads: usize,
    }

    impl FakeLog {
        fn new(epoch: &str, count: usize) -> Self {
            Self {
                epoch: epoch.to_string(),
                lines: (0..count).map(|i| format!("line {i}")).collect(),
                page: usize::MAX,
                reads: 0,
            }
        }

        fn read(
            &mut self,
            cursor: Option<String>,
            limit: usize,
            pin: Option<LinePin>,
        ) -> Result<PinnedRead, String> {
            self.reads += 1;
            let from = cursor
                .map(|c| offset_from_cursor(&c).ok_or("bad cursor".to_string()))
                .transpose()?
                .unwrap_or(0);
            if let Some(pin) = pin {
                let held = self.lines.get(pin.line).map(|l| line_digest(l));
                if held.as_deref() != Some(pin.sha256.as_str()) {
                    return Ok(PinnedRead::Diverged {
                        epoch: self.epoch.clone(),
                        total_lines: self.lines.len(),
                    });
                }
            }
            let to = self.lines.len().min(from + limit.min(self.page));
            Ok(PinnedRead::Chunk {
                lines: self.lines[from..to].to_vec(),
                cursor: cursor_from_offset(to),
                epoch: self.epoch.clone(),
                total_lines: self.lines.len(),
            })
        }
    }

    #[derive(Default)]
    struct Collect {
        lines: Vec<String>,
        resets: usize,
        epochs: Vec<String>,
        fail_append: bool,
    }

    impl LogSink for Collect {
        type Error = String;

        fn reset(&mut self) -> Result<(), String> {
            self.lines.clear();
            self.resets += 1;
            Ok(())
        }

        fn append(&mut self, _epoch: &str, lines: &[String]) -> Result<(), String> {
            if self.fail_append {
                return Err("disk full".to_string());
            }
            self.lines.extend_from_slice(lines);
            Ok(())
        }

        fn note_epoch(&mut self, epoch: &str) -> Result<(), String> {
            self.epochs.push(epoch.to_string());
            Ok(())
        }
    }

    fn run(
        log: &mut FakeLog,
        position: &mut LogPosition,
        sink: &mut Collect,
        page: usize,
    ) -> Result<FollowReport, FollowError<String, String>> {
        follow(position, page, |c, l, p| log.read(c, l, p), sink)
    }

    #[test]
    fn an_empty_position_follows_the_log_in_pages_to_its_end() {
        let mut log = FakeLog::new("e1", 25);
        let (mut position, mut sink) = (LogPosition::empty(), Collect::default());
        let report = run(&mut log, &mut position, &mut sink, 10).unwrap();
        assert_eq!(
            report,
            FollowReport {
                added: 25,
                reset: false
            }
        );
        assert_eq!(sink.lines, log.lines);
        assert_eq!(position.lines(), 25);
        assert_eq!(position.epoch(), Some("e1"));
        assert_eq!(position.cursor(), Some("line:25".to_string()));
        assert_eq!(
            position.pin(),
            Some(LinePin {
                line: 24,
                sha256: line_digest("line 24")
            })
        );
        assert_eq!(log.reads, 3, "no read past the total");
    }

    #[test]
    fn a_followed_log_that_grew_is_followed_from_where_it_was() {
        let mut log = FakeLog::new("e1", 5);
        let (mut position, mut sink) = (LogPosition::empty(), Collect::default());
        run(&mut log, &mut position, &mut sink, 10).unwrap();
        log.lines.push("line 5".to_string());
        let report = run(&mut log, &mut position, &mut sink, 10).unwrap();
        assert_eq!(report.added, 1);
        assert_eq!(sink.lines.len(), 6);
        // Nothing new: one read, nothing added.
        let report = run(&mut log, &mut position, &mut sink, 10).unwrap();
        assert_eq!(report.added, 0);
        assert!(!report.reset);
    }

    #[test]
    fn a_short_page_that_is_not_the_end_is_followed_by_another_read() {
        let mut log = FakeLog::new("e1", 10);
        log.page = 3;
        let (mut position, mut sink) = (LogPosition::empty(), Collect::default());
        let report = run(&mut log, &mut position, &mut sink, 100).unwrap();
        assert_eq!(report.added, 10);
        assert_eq!(sink.lines.len(), 10);
        assert_eq!(log.reads, 4);
    }

    #[test]
    fn an_empty_log_notes_its_epoch_once() {
        let mut log = FakeLog::new("e1", 0);
        let (mut position, mut sink) = (LogPosition::empty(), Collect::default());
        run(&mut log, &mut position, &mut sink, 10).unwrap();
        run(&mut log, &mut position, &mut sink, 10).unwrap();
        assert_eq!(sink.epochs, ["e1"]);
        assert_eq!(position.epoch(), Some("e1"));
        assert_eq!(position.pin(), None);
        assert_eq!(position.cursor(), None);
    }

    #[test]
    fn a_new_epoch_resets_the_sink_and_follows_from_the_start() {
        let mut log = FakeLog::new("e1", 4);
        let (mut position, mut sink) = (LogPosition::empty(), Collect::default());
        run(&mut log, &mut position, &mut sink, 10).unwrap();

        let mut replaced = FakeLog::new("e2", 6);
        replaced.lines[0] = "other".to_string();
        let report = run(&mut replaced, &mut position, &mut sink, 10).unwrap();
        assert_eq!(
            report,
            FollowReport {
                added: 6,
                reset: true
            }
        );
        assert_eq!(sink.resets, 1);
        assert_eq!(sink.lines, replaced.lines);
        assert_eq!(position.epoch(), Some("e2"));
    }

    #[test]
    fn a_diverged_pin_resets_the_sink_and_follows_from_the_start() {
        let mut log = FakeLog::new("e1", 4);
        let (mut position, mut sink) = (LogPosition::empty(), Collect::default());
        run(&mut log, &mut position, &mut sink, 10).unwrap();
        log.lines[3] = "rewritten".to_string();
        let report = run(&mut log, &mut position, &mut sink, 10).unwrap();
        assert!(report.reset);
        assert_eq!(report.added, 4);
        assert_eq!(sink.lines, log.lines);
        assert_eq!(sink.resets, 1);
    }

    #[test]
    fn a_log_that_changes_twice_in_one_follow_is_unstable() {
        let (mut position, mut sink) = (LogPosition::empty(), Collect::default());
        let mut calls = 0;
        let result = follow(
            &mut position,
            10,
            |_, _, _| -> Result<PinnedRead, String> {
                calls += 1;
                // Every answer is of a log with another epoch than the last.
                Ok(PinnedRead::Chunk {
                    lines: vec!["x".to_string()],
                    cursor: cursor_from_offset(1),
                    epoch: format!("e{calls}"),
                    total_lines: 5,
                })
            },
            &mut sink,
        );
        assert_eq!(result, Err(FollowError::Unstable));
        assert_eq!(sink.resets, 1, "started over once, not twice");
    }

    #[test]
    fn two_divergences_in_one_follow_are_unstable() {
        let (mut position, mut sink) = (LogPosition::empty(), Collect::default());
        let mut served = false;
        let result = follow(
            &mut position,
            10,
            |_, _, _| -> Result<PinnedRead, String> {
                let first = !std::mem::replace(&mut served, true);
                if first {
                    Ok(PinnedRead::Chunk {
                        lines: vec!["x".to_string()],
                        cursor: cursor_from_offset(1),
                        epoch: "e".to_string(),
                        total_lines: 5,
                    })
                } else {
                    Ok(PinnedRead::Diverged {
                        epoch: "e".to_string(),
                        total_lines: 5,
                    })
                }
            },
            &mut sink,
        );
        assert_eq!(result, Err(FollowError::Unstable));
    }

    #[test]
    fn a_node_that_sends_no_epoch_is_unversioned_and_nothing_is_appended() {
        let (mut position, mut sink) = (LogPosition::empty(), Collect::default());
        let result = follow(
            &mut position,
            10,
            |_, _, _| -> Result<PinnedRead, String> { Ok(PinnedRead::Unversioned) },
            &mut sink,
        );
        assert_eq!(result, Err(FollowError::Unversioned));
        assert!(sink.lines.is_empty());
    }

    #[test]
    fn a_failed_read_and_a_failed_sink_are_told_apart() {
        let (mut position, mut sink) = (LogPosition::empty(), Collect::default());
        let result = follow(
            &mut position,
            10,
            |_, _, _| -> Result<PinnedRead, String> { Err("timeout".to_string()) },
            &mut sink,
        );
        assert_eq!(result, Err(FollowError::Read("timeout".to_string())));

        let mut log = FakeLog::new("e1", 3);
        sink.fail_append = true;
        let result = run(&mut log, &mut position, &mut sink, 10);
        assert_eq!(result, Err(FollowError::Sink("disk full".to_string())));
        assert_eq!(
            position.lines(),
            0,
            "nothing counts as held that was not taken"
        );
    }

    #[test]
    fn a_follow_error_says_what_went_wrong() {
        type E = FollowError<String, String>;
        assert_eq!(E::Read("timeout".into()).to_string(), "timeout");
        assert_eq!(E::Sink("disk full".into()).to_string(), "disk full");
        assert!(E::Unversioned.to_string().contains("upgrade mdma-acid"));
        assert!(E::Unstable.to_string().contains("kept changing"));
    }

    #[test]
    fn a_held_position_derives_its_cursor_and_pin() {
        let held = LogPosition::held(Some("e".into()), 3, Some("abc".into()));
        assert_eq!(held.cursor(), Some("line:3".to_string()));
        assert_eq!(
            held.pin(),
            Some(LinePin {
                line: 2,
                sha256: "abc".to_string()
            })
        );
        let none = LogPosition::held(Some("e".into()), 0, Some("abc".into()));
        assert_eq!(none.pin(), None);
        assert_eq!(none.cursor(), None);
    }
}
