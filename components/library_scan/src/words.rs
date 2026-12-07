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

/// What is said of the plan.
pub fn summary_lines(summary: &Summary, audience: Audience) -> Vec<String> {
    // (what could not be read and what cannot be held are one line)
    let skipped = summary.unreadable + summary.unsupported;
    let width = summary.total.files.max(skipped).to_string().len();
    let there = summary.by_content + summary.converted;
    let deleted_hint = match audience {
        Audience::Terminal => "skipped; `mdma library track restore` brings one back",
        Audience::Screen => "skipped",
    };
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
    if summary.twins > 0 {
        let twins_hint = match audience {
            Audience::Terminal => "counted once; see --list",
            Audience::Screen => "counted once",
        };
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
            summary_lines(&summary(0), Audience::Terminal),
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
    fn twins_are_said_before_the_skipped_line() {
        let lines = summary_lines(&summary(1), Audience::Terminal);
        assert_eq!(
            lines[4],
            "1 the same file as an earlier one here (counted once; see --list)"
        );
        assert_eq!(lines[5], "3 unreadable or unsupported (skipped)");
    }

    #[test]
    fn a_screen_is_told_no_command_or_flag() {
        let lines = summary_lines(&summary(1), Audience::Screen);
        assert_eq!(lines[3], "2 deleted on the node (skipped)");
        assert_eq!(
            lines[4],
            "1 the same file as an earlier one here (counted once)"
        );
        for line in &lines {
            assert!(
                !line.contains("--") && !line.contains('`') && !line.contains("command"),
                "{line}"
            );
        }
    }
}
