//! What is said of a plan: the words `mdma upload --dry-run` and the USB import share.

use crate::Summary;
use storage_primitives::ByteSize;

/// Who reads the words. A terminal reader can run commands and flags; a screen (the console) is
/// told what to press, so its words name no command, flag or code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    Terminal,
    Screen,
}

/// What is said of the plan to a terminal (a screen has [`screen_summary_lines`]).
pub fn summary_lines(summary: &Summary) -> Vec<String> {
    // (what could not be read and what cannot be held are one line)
    let skipped = summary.unreadable + summary.unsupported;
    let width = summary.total.files.max(skipped).to_string().len();
    let there = summary.by_content + summary.converted;
    let deleted_hint = "skipped; `mdma library track restore` brings one back";
    let mut lines = vec![
        format!(
            "{:>width$} new ({})",
            summary.new.files,
            ByteSize::new(summary.new.bytes)
        ),
        format!(
            "{there:>width$} already there ({} by content, {} converted from this original)",
            summary.by_content, summary.converted
        ),
        format!(
            "{:>width$} retagged (the audio is there under other tags; tags will be compared and sent as facts in a later version)",
            summary.retagged
        ),
        format!(
            "{:>width$} deleted on the node ({deleted_hint})",
            summary.deleted
        ),
        format!("{skipped:>width$} unreadable or unsupported (skipped)"),
    ];
    if summary.purged > 0 {
        lines.insert(
            4,
            format!(
                "{:>width$} purged on the node (skipped; re-adding this original does not restore a converted track yet)",
                summary.purged
            ),
        );
    }
    if summary.restored > 0 {
        lines.insert(
            4,
            format!(
                "{:>width$} purged on the node, sent again to bring them back (counted in new)",
                summary.restored
            ),
        );
    }
    if summary.twins > 0 {
        let twins_hint = "counted once; see --list";
        lines.insert(
            4,
            format!(
                "{:>width$} the same file as an earlier one here ({twins_hint})",
                summary.twins
            ),
        );
    }
    lines
}

/// `1 track`, `3 tracks`: what a screen calls the audio files that are counted.
pub fn tracks_text(count: usize) -> String {
    format!("{count} track{}", if count == 1 { "" } else { "s" })
}

/// What is said of the plan to a screen: what will happen first (the headline), then one short
/// line for each kind of answer there is something to say of. `place` is where the new tracks go
/// (`usb/MUSIC in the inbox`). Names no device, command, flag or code.
pub fn screen_summary_lines(summary: &Summary, place: &str) -> Vec<String> {
    let there = summary.by_content + summary.converted;
    let skipped = summary.unreadable + summary.unsupported;
    let mut lines = Vec::new();
    lines.push(if summary.new.files > 0 {
        format!(
            "{} to copy ({}) into {place}",
            new_tracks_text(summary.new.files),
            ByteSize::new(summary.new.bytes)
        )
    } else if there > 0 && there == summary.total.files {
        format!("Nothing new to copy: all {} are already there", there)
    } else {
        "Nothing new to copy".to_string()
    });
    if summary.twins > 0 {
        lines.push(format!(
            "{} on the drive, copied once",
            counted(summary.twins, "duplicate", "duplicates")
        ));
    }
    // (said as the headline when it is all there is)
    if there > 0 && there != summary.total.files {
        lines.push(format!("{there} already in the library"));
    }
    if summary.retagged > 0 {
        lines.push(format!(
            "{} retagged (tags compared later)",
            summary.retagged
        ));
    }
    if summary.deleted > 0 {
        lines.push(format!("{} deleted on the node, skipped", summary.deleted));
    }
    if summary.restored > 0 {
        lines.push(format!(
            "{} purged on the node, copied again to bring them back",
            summary.restored
        ));
    }
    if summary.purged > 0 {
        lines.push(format!("{} purged on the node, skipped", summary.purged));
    }
    if skipped > 0 {
        lines.push(format!("{skipped} unreadable or unsupported, skipped"));
    }
    lines
}

fn new_tracks_text(count: usize) -> String {
    format!("{count} new track{}", if count == 1 { "" } else { "s" })
}

fn counted(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Tally;
    use pretty_assertions::assert_eq;

    fn summary(twins: usize) -> Summary {
        Summary {
            total: Tally {
                files: 9,
                bytes: 1_500_000_061,
            },
            new: Tally {
                files: 2,
                bytes: 1_500_000_000,
            },
            by_content: 1,
            converted: 1,
            retagged: 2,
            deleted: 2,
            purged: 0,
            restored: 0,
            twins,
            // two that could not be read and one that cannot be held are one line
            unreadable: 2,
            unsupported: 1,
            cancelled: 0,
        }
    }

    #[test]
    fn the_summary_says_every_kind_of_answer() {
        assert_eq!(
            summary_lines(&summary(0)),
            vec![
                "2 new (1.5 GB)",
                "2 already there (1 by content, 1 converted from this original)",
                "2 retagged (the audio is there under other tags; tags will be compared and sent as facts in a later version)",
                "2 deleted on the node (skipped; `mdma library track restore` brings one back)",
                "3 unreadable or unsupported (skipped)",
            ]
        );
    }

    #[test]
    fn purged_and_restored_are_said_apart_from_deleted() {
        let mut s = summary(0);
        s.purged = 2;
        s.restored = 1;
        let lines = summary_lines(&s);
        assert!(lines
            .iter()
            .any(|l| l.contains("1 purged on the node, sent again")));
        assert!(lines
            .iter()
            .any(|l| l.contains("2 purged on the node (skipped")));
        assert!(lines.iter().any(|l| l.contains("2 deleted on the node")));
        let screen = screen_summary_lines(&s, "usb/MUSIC in the inbox");
        assert!(screen.iter().any(|l| l == "2 purged on the node, skipped"));
        assert!(screen
            .iter()
            .any(|l| l.starts_with("1 purged on the node, copied again")));
    }

    #[test]
    fn twins_are_said_before_the_skipped_line() {
        let lines = summary_lines(&summary(1));
        assert_eq!(
            lines[4],
            "1 the same file as an earlier one here (counted once; see --list)"
        );
        assert_eq!(lines[5], "3 unreadable or unsupported (skipped)");
    }

    #[test]
    fn a_screen_is_told_no_command_flag_or_device() {
        let lines = screen_summary_lines(&summary(1), "usb/MUSIC in the inbox");
        assert_eq!(
            lines,
            vec![
                "2 new tracks to copy (1.5 GB) into usb/MUSIC in the inbox",
                "1 duplicate on the drive, copied once",
                "2 already in the library",
                "2 retagged (tags compared later)",
                "2 deleted on the node, skipped",
                "3 unreadable or unsupported, skipped",
            ]
        );
        for line in &lines {
            assert!(
                !line.contains("--") && !line.contains('`') && !line.contains("command"),
                "{line}"
            );
        }
    }
}
