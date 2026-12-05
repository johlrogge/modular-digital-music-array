use crate::DumpError;
use std::io::Read;
use std::process::{Command, Output, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long `pw-dump` may take: it runs on the track-start path, and a hung
/// PipeWire must not hang playback with it.
const PW_DUMP_TIMEOUT: Duration = Duration::from_secs(2);

/// How often a running command is checked for having finished.
const WAIT_POLL: Duration = Duration::from_millis(5);

/// Run `command` and collect its output, killing it when it has not finished
/// within `limit`.
pub fn run_with_deadline(mut command: Command, limit: Duration) -> Result<Output, DumpError> {
    let program = command.get_program().to_string_lossy().into_owned();
    let failed = |what: &str, e: std::io::Error| DumpError::Run(format!("{program}: {what}: {e}"));
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| failed("failed to run", e))?;
    // Drain both pipes while waiting: a child blocked on a full pipe would
    // never finish. The readers end when the child (killed or not) exits.
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());

    let give_up = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < give_up => std::thread::sleep(WAIT_POLL),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(DumpError::Run(format!(
                    "{program} did not finish within {limit:?}"
                )));
            }
            Err(e) => return Err(failed("failed to wait", e)),
        }
    };
    Ok(Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

/// Read `pipe` to its end on a thread of its own.
fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

/// What `pw-dump` writes now.
pub fn run_pw_dump() -> Result<String, DumpError> {
    let output = run_with_deadline(Command::new("pw-dump"), PW_DUMP_TIMEOUT)?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(DumpError::Run(format!(
            "pw-dump exited with status {}: {stderr}",
            output.status
        )));
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.arg("-c").arg(script);
        command
    }

    #[test]
    fn a_command_that_finishes_in_time_gives_its_output() {
        let output = run_with_deadline(sh("echo hi"), Duration::from_secs(5)).expect("runs");
        assert!(output.status.success());
        assert_eq!(output.stdout, b"hi\n");
    }

    #[test]
    fn output_larger_than_a_pipe_buffer_does_not_block_the_command() {
        let script = "head -c 500000 /dev/zero";
        let output = run_with_deadline(sh(script), Duration::from_secs(5)).expect("runs");
        assert_eq!(output.stdout.len(), 500_000);
    }

    #[test]
    fn a_command_that_outlives_the_deadline_is_killed_and_an_error() {
        let started = std::time::Instant::now();
        let result = run_with_deadline(sh("sleep 30"), Duration::from_millis(200));
        assert!(result.is_err(), "a hung command is an error");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "must not wait for the command"
        );
    }

    #[test]
    fn a_command_that_cannot_start_is_an_error() {
        let command = Command::new("/nonexistent/mdma-test-command");
        assert!(run_with_deadline(command, Duration::from_secs(1)).is_err());
    }
}
