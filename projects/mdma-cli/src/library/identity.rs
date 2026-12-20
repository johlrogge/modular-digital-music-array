use crate::args::NoWait;
use crate::backfill::{follow_backfill, format_identity_status, pause_between_polls};
use crate::ctx::Ctx;
use crate::output::display_error;
use color_eyre::Result;
use hicli::Arg;
use library_ipc_client::IdentityBackfillScope;

/// Also compute PcmHash (decodes every lossless track; slow)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "pcm")]
pub(crate) struct Pcm(pub bool);

/// Also add the exact duration (DurationMs, read from the tags) to tracks that lack it
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "duration")]
pub(crate) struct WithDuration(pub bool);

/// Also compute the fine spectrum (the waveform data) of tracks that lack it (decodes every such track; slow)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "spectrum")]
pub(crate) struct WithSpectrum(pub bool);

#[derive(Debug, PartialEq, Arg)]
pub(crate) struct BackfillArgs {
    pcm: Pcm,
    duration: WithDuration,
    spectrum: WithSpectrum,
    /// Start the job and return immediately
    no_wait: NoWait,
}

/// What to tell the user when a backfill is already running. The running job keeps
/// its own mode, so say so when it differs from what was just asked for.
fn identity_already_running_message(
    running: IdentityBackfillScope,
    requested: IdentityBackfillScope,
) -> String {
    let mut msg = "An identity backfill is already running; not starting another.".to_string();
    if running != requested {
        msg.push_str(&format!(
            " The running job computes {running}, not the requested {requested}."
        ));
    }
    msg
}

/// A node that predates `flag` ignores it and answers with a scope without it. The job it
/// started is still useful, but the user asked for more: fail loudly. `asked` and `honoured`
/// say whether the request and the started job have the flag.
fn check_honoured(
    flag: &str,
    asked: bool,
    honoured: bool,
    started: IdentityBackfillScope,
) -> Result<()> {
    if asked && !honoured {
        return Err(color_eyre::eyre::eyre!(
            "this node's library service predates {flag}; only {started} is being \
             backfilled — upgrade mdma-library"
        ));
    }
    Ok(())
}

/// Every flag of the scope, in the order the command lists them: what a run of that scope is
/// asked for with.
fn scope_flags(scope: IdentityBackfillScope) -> String {
    [
        (scope.include_pcm, "--pcm"),
        (scope.include_duration, "--duration"),
        (scope.include_spectrum, "--spectrum"),
    ]
    .into_iter()
    .filter_map(|(on, flag)| on.then_some(flag))
    .collect::<Vec<_>>()
    .join(" ")
}

/// The command that runs `scope` again: `base` with the scope's flags.
fn resume_command(base: &str, scope: IdentityBackfillScope) -> String {
    match scope_flags(scope) {
        flags if flags.is_empty() => base.to_owned(),
        flags => format!("{base} {flags}"),
    }
}

/// A run that stopped on an error the rest of its tracks would meet too (the disk is full):
/// the command fails, saying how to resume.
fn failed_run_error(
    progress: &library_ipc_client::IdentityBackfillProgress,
    resume_with: &str,
) -> color_eyre::Report {
    color_eyre::eyre::eyre!(
        "The backfill stopped after {}/{} tracks: {}. Its progress is kept; free some space \
         (or fix the error) and run '{resume_with}' again to resume.",
        progress.done,
        progress.total,
        progress.last_error.as_deref().unwrap_or("unknown error")
    )
}

/// Compute identity hashes (and with --duration the exact length, with --spectrum the waveform data) for tracks that lack them
///
/// New tracks get an AudioHash and their exact duration when they are ingested;
/// this covers the tracks already in the library. It runs as a low-priority
/// background job in the library service and can be re-run: tracks that already
/// have the facts are skipped. By default the command follows the job until it
/// finishes.
///
/// --spectrum decodes every track that has no waveform data yet (about 1.6 MB
/// per six minutes of music); the node refuses to start when its disk lacks the room.
#[hicli::command]
pub(crate) fn backfill(args: BackfillArgs, ctx: &Ctx) -> Result<()> {
    use library_ipc_client::IdentityBackfillStart;
    let BackfillArgs {
        pcm: Pcm(pcm),
        duration: WithDuration(duration),
        spectrum: WithSpectrum(spectrum),
        no_wait: NoWait(no_wait),
    } = args;
    let library = ctx.node().library()?;
    let requested = IdentityBackfillScope {
        include_pcm: pcm,
        include_duration: duration,
        include_spectrum: spectrum,
    };
    match library
        .identity_backfill(requested)
        .map_err(display_error)?
    {
        IdentityBackfillStart::Started(p) => {
            println!("Identity backfill started: {} tracks to process", p.total);
            check_honoured(
                "--duration",
                requested.include_duration,
                p.scope.include_duration,
                p.scope,
            )?;
            check_honoured(
                "--spectrum",
                requested.include_spectrum,
                p.scope.include_spectrum,
                p.scope,
            )?;
        }
        IdentityBackfillStart::AlreadyRunning(p) => {
            println!("{}", identity_already_running_message(p.scope, requested))
        }
    }
    if no_wait {
        println!(
            "Check progress with '{}'",
            ctx.command("library identity status")
        );
        return Ok(());
    }

    let ended = follow_backfill(&library, &mut std::io::stdout(), &pause_between_polls, ctx)?;
    backfill_outcome(
        ended,
        &ctx.command("library identity backfill"),
        &ctx.command("library identity status"),
    )
}

/// What the command's exit says about the status that ended following. Only `Done` and
/// `Cancelled` (the user's own doing) succeed: a run that failed, that the node no longer
/// reports, or that is in a state this mdma does not know is an error, so a script notices.
fn backfill_outcome(
    ended: library_ipc_client::IdentityBackfillStatus,
    backfill_command: &str,
    status_command: &str,
) -> Result<()> {
    use library_ipc_client::IdentityBackfillStatus as S;
    match ended {
        S::Done(_) | S::Cancelled(_) => Ok(()),
        S::Failed(p) => Err(failed_run_error(
            &p,
            &resume_command(backfill_command, p.scope),
        )),
        S::Idle | S::Running(_) => Err(color_eyre::eyre::eyre!(
            "The library service no longer reports the run (restarted?); \
             check with '{status_command}'"
        )),
        S::Unknown => Err(color_eyre::eyre::eyre!(
            "The library service reports a backfill state this mdma does not know; \
             upgrade mdma, and check with '{status_command}'"
        )),
    }
}

/// Show progress of the identity-hash backfill
#[hicli::command]
pub(crate) fn status(ctx: &Ctx) -> Result<()> {
    let library = ctx.node().library()?;
    let status = library.identity_backfill_status().map_err(display_error)?;
    println!("{}", format_identity_status(&status));
    Ok(())
}

/// Stop a running identity-hash backfill (progress is kept; run backfill again to resume)
#[hicli::command]
pub(crate) fn cancel(ctx: &Ctx) -> Result<()> {
    use library_ipc_client::IdentityBackfillStatus;
    let library = ctx.node().library()?;
    match library.identity_backfill_cancel().map_err(display_error)? {
        IdentityBackfillStatus::Running(_) => println!(
            "Cancelling after the current track; progress is kept. Run '{}' again to resume.",
            ctx.command("library identity backfill")
        ),
        s => println!("Nothing to cancel. {}", format_identity_status(&s)),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_support::{failure_text, parses, run_arg};

    use pretty_assertions::assert_eq;

    // ── identity parsing ──────────────────────────────────────────────────────

    #[test]
    fn identity_backfill_parses_flags() {
        for (args, pcm, duration, spectrum, no_wait) in [
            (vec![], false, false, false, false),
            (vec!["--pcm"], true, false, false, false),
            (vec!["--duration"], false, true, false, false),
            (vec!["--spectrum"], false, false, true, false),
            (vec!["--spectrum", "--no-wait"], false, false, true, true),
            (
                vec!["--pcm", "--duration", "--spectrum", "--no-wait"],
                true,
                true,
                true,
                true,
            ),
        ] {
            assert_eq!(
                run_arg::<BackfillArgs>(&args),
                Ok(BackfillArgs {
                    pcm: Pcm(pcm),
                    duration: WithDuration(duration),
                    spectrum: WithSpectrum(spectrum),
                    no_wait: NoWait(no_wait)
                }),
                "{args:?}"
            );
            let mut argv = vec!["library", "identity", "backfill"];
            argv.extend(&args);
            assert_eq!(parses(&argv), ["library", "identity", "backfill"]);
        }
    }

    #[test]
    fn identity_status_parses() {
        assert_eq!(
            parses(&["library", "identity", "status"]),
            ["library", "identity", "status"]
        );
    }

    #[test]
    fn already_running_message_names_the_mode_only_when_it_differs() {
        let scope = |include_pcm, include_duration| IdentityBackfillScope {
            include_pcm,
            include_duration,
            include_spectrum: false,
        };
        let same = identity_already_running_message(scope(true, false), scope(true, false));
        assert!(!same.contains("requested"), "{same}");
        let differs = identity_already_running_message(scope(false, false), scope(true, false));
        assert!(
            differs.contains("computes AudioHash, not the requested AudioHash + PcmHash"),
            "{differs}"
        );
        let duration = identity_already_running_message(scope(false, false), scope(false, true));
        assert!(
            duration.contains("computes AudioHash, not the requested AudioHash + DurationMs"),
            "{duration}"
        );
    }

    #[test]
    fn an_older_node_that_ignores_a_flag_is_a_loud_failure() {
        let plain = IdentityBackfillScope::default();
        for flag in ["--duration", "--spectrum"] {
            assert_eq!(
                failure_text::<()>(check_honoured(flag, true, false, plain)),
                format!(
                    "this node's library service predates {flag}; only AudioHash is being \
                     backfilled — upgrade mdma-library"
                )
            );
            assert!(check_honoured(flag, true, true, plain).is_ok());
            assert!(check_honoured(flag, false, false, plain).is_ok());
        }
    }

    #[test]
    fn only_a_run_that_ended_well_or_was_cancelled_is_a_success() {
        use library_ipc_client::IdentityBackfillStatus as S;
        let p = || crate::test_support::progress(false, 3, 3, 0);
        let run = |ended| backfill_outcome(ended, "mdma library identity backfill", "STATUS");
        assert!(run(S::Done(p())).is_ok());
        assert!(run(S::Cancelled(p())).is_ok());
        let failed = failure_text::<()>(run(S::Failed(p())));
        assert!(failed.starts_with("The backfill stopped after 3/3 tracks"));
        for ended in [S::Idle, S::Running(p())] {
            assert_eq!(
                failure_text::<()>(run(ended)),
                "The library service no longer reports the run (restarted?); check with 'STATUS'"
            );
        }
        assert_eq!(
            failure_text::<()>(run(S::Unknown)),
            "The library service reports a backfill state this mdma does not know; \
             upgrade mdma, and check with 'STATUS'"
        );
    }

    #[test]
    fn the_flags_of_a_scope_are_what_asks_for_it_again() {
        let scope = |include_pcm, include_duration, include_spectrum| IdentityBackfillScope {
            include_pcm,
            include_duration,
            include_spectrum,
        };
        assert_eq!(scope_flags(scope(false, false, false)), "");
        assert_eq!(scope_flags(scope(false, false, true)), "--spectrum");
        assert_eq!(
            scope_flags(scope(true, true, true)),
            "--pcm --duration --spectrum"
        );
        assert_eq!(scope_flags(scope(true, false, true)), "--pcm --spectrum");
        assert_eq!(
            resume_command("mdma library identity backfill", scope(false, true, false)),
            "mdma library identity backfill --duration"
        );
        assert_eq!(
            resume_command("mdma library identity backfill", scope(false, false, false)),
            "mdma library identity backfill"
        );
    }

    #[test]
    fn a_run_that_stopped_on_an_error_fails_the_command_and_says_how_to_resume() {
        let mut p = crate::test_support::progress(false, 10, 4, 1);
        p.last_error = Some("no space left on device".into());
        assert_eq!(
            failure_text::<()>(Err(failed_run_error(
                &p,
                "mdma library identity backfill --spectrum"
            ))),
            "The backfill stopped after 4/10 tracks: no space left on device. Its progress \
             is kept; free some space (or fix the error) and run \
             'mdma library identity backfill --spectrum' again to resume."
        );
    }

    #[test]
    fn identity_cancel_parses() {
        assert_eq!(
            parses(&["library", "identity", "cancel"]),
            ["library", "identity", "cancel"]
        );
    }
}
