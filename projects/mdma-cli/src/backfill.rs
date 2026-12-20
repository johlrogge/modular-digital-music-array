//! Following the library's identity backfill: shared by `identity backfill` and
//! `dedup --deep`.

use crate::ctx::Ctx;
use crate::output::lost_contact;
use color_eyre::Result;
use library_ipc_client::{
    DedupScanReport, IdentityBackfillScope, IdentityBackfillStart, IdentityBackfillStatus,
};

const IDENTITY_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// Consecutive failed status polls before following stops.
const IDENTITY_POLL_MAX_FAILURES: u32 = 5;

/// The library requests that `identity backfill` and `dedup --deep` are made of.
/// The real client is [`mdma_client::LibraryBackend`]; tests bring a fake.
pub(crate) trait BackfillPort {
    type Error: std::fmt::Display;
    fn identity_backfill(
        &self,
        scope: IdentityBackfillScope,
    ) -> std::result::Result<IdentityBackfillStart, Self::Error>;
    fn identity_backfill_status(&self) -> std::result::Result<IdentityBackfillStatus, Self::Error>;
    fn dedup_scan(&self, apply: bool) -> std::result::Result<DedupScanReport, Self::Error>;
}

impl BackfillPort for mdma_client::LibraryBackend {
    type Error = library_ipc_client::ClientError;
    fn identity_backfill(
        &self,
        scope: IdentityBackfillScope,
    ) -> std::result::Result<IdentityBackfillStart, Self::Error> {
        mdma_client::LibraryBackend::identity_backfill(self, scope)
    }
    fn identity_backfill_status(&self) -> std::result::Result<IdentityBackfillStatus, Self::Error> {
        mdma_client::LibraryBackend::identity_backfill_status(self)
    }
    fn dedup_scan(&self, apply: bool) -> std::result::Result<DedupScanReport, Self::Error> {
        mdma_client::LibraryBackend::dedup_scan(self, apply)
    }
}

/// The wait between two status polls.
pub(crate) fn pause_between_polls() {
    std::thread::sleep(IDENTITY_POLL_INTERVAL);
}

pub(crate) fn format_identity_status(status: &IdentityBackfillStatus) -> String {
    use IdentityBackfillStatus as S;
    let (label, p) = match status {
        S::Idle => {
            return "No identity backfill has run since the library service started".to_string()
        }
        S::Running(p) => ("Running", p),
        S::Done(p) => ("Done", p),
        S::Cancelled(p) => ("Cancelled", p),
        S::Failed(p) => ("Failed", p),
        S::Unknown => {
            return "The library service reports a state this mdma does not know; \
                    upgrade mdma to read it"
                .to_string()
        }
    };
    let mut line = format!("{label} ({}): {}/{} tracks", p.scope, p.done, p.total);
    if p.failed > 0 {
        line.push_str(&format!(", {} failed", p.failed));
    }
    if p.skipped > 0 {
        line.push_str(&format!(", {} skipped", p.skipped));
    }
    if let Some(err) = &p.last_error {
        line.push_str(&format!(" (last error: {err})"));
    }
    line
}

/// The failure for a backfill whose status could not be polled any more.
fn lost_contact_with_library(ctx: &Ctx, cause: &dyn std::fmt::Display) -> color_eyre::Report {
    lost_contact(
        "the library service",
        cause,
        &ctx.command("library identity status"),
    )
}

/// Follow the running backfill to its end, printing each change of its progress to
/// `out`. Returns the status that ended it (anything but `Running`). Gives up with a
/// "lost contact" failure after [`IDENTITY_POLL_MAX_FAILURES`] failed polls in a row.
pub(crate) fn follow_backfill<P: BackfillPort>(
    port: &P,
    out: &mut dyn std::io::Write,
    pause: &dyn Fn(),
    ctx: &Ctx,
) -> Result<IdentityBackfillStatus> {
    let mut last_printed = String::new();
    let mut failures = 0;
    loop {
        match port.identity_backfill_status() {
            Ok(s) => {
                failures = 0;
                let line = format_identity_status(&s);
                if line != last_printed {
                    writeln!(out, "{line}")?;
                    last_printed = line;
                }
                if !matches!(s, IdentityBackfillStatus::Running(_)) {
                    return Ok(s);
                }
            }
            Err(e) => {
                failures += 1;
                if failures >= IDENTITY_POLL_MAX_FAILURES {
                    return Err(lost_contact_with_library(ctx, &e));
                }
            }
        }
        pause();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_support::{ctx_named, failure_text, progress, FakeLibrary};

    use pretty_assertions::assert_eq;

    fn running(done: usize) -> Result<IdentityBackfillStatus, String> {
        Ok(IdentityBackfillStatus::Running(progress(true, 3, done, 0)))
    }

    #[test]
    fn lost_contact_says_why_and_how_to_check() {
        assert_eq!(
            failure_text::<()>(Err(lost_contact_with_library(
                &ctx_named(None),
                &"timed out"
            ))),
            "Lost contact with the library service (timed out); \
             check later with 'mdma library identity status'"
        );
        let named = ctx_named(Some("mdma-stage2.local"));
        assert_eq!(
            failure_text::<()>(Err(lost_contact_with_library(&named, &"timed out"))),
            "Lost contact with the library service (timed out); check later with \
             'mdma --node mdma-stage2.local library identity status'"
        );
    }

    #[test]
    fn identity_status_formats_progress_failures_and_skips() {
        use library_ipc_client::IdentityBackfillProgress;
        let p = IdentityBackfillProgress {
            scope: IdentityBackfillScope::ALL,
            total: 10,
            done: 10,
            failed: 2,
            skipped: 1,
            last_error: Some("boom".into()),
        };
        assert_eq!(
            format_identity_status(&IdentityBackfillStatus::Done(p.clone())),
            "Done (AudioHash + PcmHash + DurationMs + Spectrum): 10/10 tracks, 2 failed, 1 skipped (last error: boom)"
        );
        assert!(
            format_identity_status(&IdentityBackfillStatus::Cancelled(p.clone()))
                .starts_with("Cancelled")
        );
        assert!(format_identity_status(&IdentityBackfillStatus::Failed(p)).starts_with("Failed"));
        assert!(format_identity_status(&IdentityBackfillStatus::Idle).starts_with("No identity"));
        assert!(format_identity_status(&IdentityBackfillStatus::Unknown).contains("upgrade mdma"));
    }

    #[test]
    fn following_prints_each_change_once_and_returns_the_ending_status() {
        let library = FakeLibrary::default();
        library.statuses.borrow_mut().extend([
            running(0),
            running(0),
            running(2),
            Ok(IdentityBackfillStatus::Done(progress(true, 3, 3, 0))),
        ]);
        let mut out = Vec::new();
        let pauses = std::cell::Cell::new(0);
        let ended = follow_backfill(
            &library,
            &mut out,
            &|| pauses.set(pauses.get() + 1),
            &ctx_named(None),
        )
        .unwrap();
        assert_eq!(ended, IdentityBackfillStatus::Done(progress(true, 3, 3, 0)));
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "Running (AudioHash + PcmHash): 0/3 tracks\n\
             Running (AudioHash + PcmHash): 2/3 tracks\n\
             Done (AudioHash + PcmHash): 3/3 tracks\n"
        );
        assert_eq!(pauses.get(), 3);
    }

    #[test]
    fn a_few_failed_polls_are_forgiven_but_five_in_a_row_lose_contact() {
        let library = FakeLibrary::default();
        library.statuses.borrow_mut().extend([
            Err("timeout".to_string()),
            Err("timeout".to_string()),
            running(1),
            Err("timeout".to_string()),
            Err("timeout".to_string()),
            Err("timeout".to_string()),
            Err("timeout".to_string()),
            Err("gone".to_string()),
        ]);
        let mut out = Vec::new();
        let failure = follow_backfill(&library, &mut out, &|| {}, &ctx_named(None));
        assert_eq!(
            failure_text(failure),
            "Lost contact with the library service (gone); \
             check later with 'mdma library identity status'"
        );
    }
}
