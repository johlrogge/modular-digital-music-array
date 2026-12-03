//! The `flac` command-line program (libFLAC), found on PATH or at a given path.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::{Mutex, OnceLock};

use audio_hash::PcmShape;

use crate::refusal::{EncodeError, EnvironmentError, Refusal, RefusalReason};

/// `-j` (multi-threaded encoding) needs flac 1.5; `--keep-foreign-metadata` for AIFF needs 1.4.
const MIN_VERSION: (u32, u32) = (1, 5);
const DETAIL_LIMIT: usize = 400;

#[derive(Debug, Clone)]
pub(crate) struct FlacTool {
    binary: PathBuf,
}

/// Binaries whose version has been accepted, so `flac --version` runs once per
/// binary and process.
fn accepted() -> &'static Mutex<HashSet<PathBuf>> {
    static ACCEPTED: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    ACCEPTED.get_or_init(Mutex::default)
}

/// `major.minor` of `flac --version` output (`flac 1.4.3`).
fn parse_version(output: &str) -> Option<(u32, u32)> {
    let mut words = output.lines().next()?.split_whitespace();
    if words.next()? != "flac" {
        return None;
    }
    let mut parts = words.next()?.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

fn tail(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim();
    if text.len() <= DETAIL_LIMIT {
        return text.to_string();
    }
    let mut start = text.len() - DETAIL_LIMIT;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    format!("...{}", &text[start..])
}

impl FlacTool {
    pub fn on_path() -> Self {
        Self::at("flac")
    }

    pub fn at(binary: impl Into<PathBuf>) -> Self {
        FlacTool {
            binary: binary.into(),
        }
    }

    /// The program exists and is [`MIN_VERSION`] or newer. Checked once per binary and
    /// process; only success is remembered.
    pub fn ensure_usable(&self) -> Result<(), EnvironmentError> {
        if accepted()
            .lock()
            .is_ok_and(|accepted| accepted.contains(&self.binary))
        {
            return Ok(());
        }
        let output = Command::new(&self.binary)
            .arg("--version")
            .output()
            .map_err(|e| {
                let what = format!("{}: {e}", self.binary.display());
                if e.kind() == std::io::ErrorKind::NotFound {
                    EnvironmentError::FlacMissing(what)
                } else {
                    EnvironmentError::Spawn(what)
                }
            })?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let version = parse_version(&stdout).ok_or_else(|| {
            EnvironmentError::FlacTooOld(format!("cannot read a version from {:?}", stdout.trim()))
        })?;
        if version < MIN_VERSION {
            return Err(EnvironmentError::FlacTooOld(format!(
                "found {}.{}, need {}.{}",
                version.0, version.1, MIN_VERSION.0, MIN_VERSION.1
            )));
        }
        if let Ok(mut accepted) = accepted().lock() {
            accepted.insert(self.binary.clone());
        }
        Ok(())
    }

    /// `flac -8 -j<threads> --keep-foreign-metadata -o out src`. `-f` replaces a leftover
    /// of a crashed run; `-s` keeps stderr to the errors. No `--verify`: the
    /// rebuild check (`flac -d`, then the hash of what it wrote against the
    /// hash of the source) is stronger (ADR-037, 2026-12-02).
    pub fn encode(&self, src: &Path, out: &Path, threads: NonZeroUsize) -> Result<(), EncodeError> {
        self.run(encode_args(src, out, threads), RefusalReason::EncoderFailed)
    }

    /// `flac -d --keep-foreign-metadata -o out flac`.
    pub fn decode(&self, flac: &Path, out: &Path) -> Result<(), EncodeError> {
        self.run(decode_args(flac, out), RefusalReason::RebuildMismatch)
    }

    /// Start `flac` on raw PCM that the caller writes to the returned [`RawEncode`].
    pub fn start_raw(
        &self,
        shape: PcmShape,
        out: &Path,
        threads: NonZeroUsize,
    ) -> Result<RawEncode, EncodeError> {
        let mut command = Command::new(&self.binary);
        command
            .args(raw_encode_args(shape, out, threads))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        die_with_parent(&mut command);
        let mut child = command
            .spawn()
            .map_err(|e| EnvironmentError::Spawn(format!("{}: {e}", self.binary.display())))?;
        let stdin = child.stdin.take();
        Ok(RawEncode {
            child: Some(child),
            stdin,
        })
    }

    /// Run flac to the end and report. `failure` is the refusal for a flac that
    /// ran and rejected the file. There is no timeout: this runs on the
    /// background conversion worker (ADR-037 decision 7), never on a request
    /// thread, and a long track legitimately takes a while.
    fn run(
        &self,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        failure: RefusalReason,
    ) -> Result<(), EncodeError> {
        // The version check has passed, so the program exists: a failure to
        // start it now is the machine's (permissions, resources), not "missing".
        let mut command = Command::new(&self.binary);
        command.args(args);
        die_with_parent(&mut command);
        let output = command
            .output()
            .map_err(|e| EnvironmentError::Spawn(format!("{}: {e}", self.binary.display())))?;
        outcome(&output, failure)
    }
}

/// How a finished `flac` ended: success, killed by a signal (the machine's), or an exit status
/// that is `failure` (it ran and rejected its input).
fn outcome(output: &Output, failure: RefusalReason) -> Result<(), EncodeError> {
    if output.status.success() {
        return Ok(());
    }
    let detail = format!("flac {}: {}", output.status, tail(&output.stderr));
    if output.status.code().is_none() {
        return Err(EnvironmentError::FlacKilled(detail).into());
    }
    Err(Refusal::new(failure, detail).into())
}

/// Always passes `-j`, `-j1` included: one path for every budget.
fn encode_args(src: &Path, out: &Path, threads: NonZeroUsize) -> [OsString; 8] {
    [
        OsString::from("-8"),
        OsString::from(format!("-j{threads}")),
        OsString::from("-s"),
        OsString::from("-f"),
        OsString::from("--keep-foreign-metadata"),
        OsString::from("-o"),
        out.as_os_str().to_owned(),
        src.as_os_str().to_owned(),
    ]
}

/// `flac -8 -j<threads> -s -f <raw input flags> -o out -`: the PCM comes on stdin, interleaved,
/// signed, little-endian, in the whole bytes of `shape` (flac takes 8, 16 or 24 bits).
fn raw_encode_args(shape: PcmShape, out: &Path, threads: NonZeroUsize) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-8".to_string(),
        format!("-j{threads}"),
        "-s".to_string(),
        "-f".to_string(),
        "--force-raw-format".to_string(),
        "--endian=little".to_string(),
        "--sign=signed".to_string(),
        format!("--channels={}", shape.channels()),
        format!("--bps={}", shape.bits_per_sample()),
        format!("--sample-rate={}", shape.sample_rate()),
        "-o".to_string(),
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    args.push(out.as_os_str().to_owned());
    args.push(OsString::from("-"));
    args
}

/// A running `flac` that reads raw PCM from what is written here. Call [`finish`](Self::finish)
/// to close its input and learn how it ended; dropped without that, `flac` is killed.
#[derive(Debug)]
pub struct RawEncode {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
}

impl RawEncode {
    /// Close the input and wait for `flac` to end. A failed write, which is how a dead `flac`
    /// first shows, is best explained by this result.
    pub fn finish(mut self) -> Result<(), EncodeError> {
        drop(self.stdin.take());
        let child = self.child.take().expect("finish consumes the encode");
        let output = child
            .wait_with_output()
            .map_err(|e| EnvironmentError::Spawn(format!("waiting for flac: {e}")))?;
        outcome(&output, RefusalReason::EncoderFailed)
    }
}

impl Write for RawEncode {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match &mut self.stdin {
            Some(stdin) => stdin.write(buf),
            None => Err(std::io::ErrorKind::BrokenPipe.into()),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match &mut self.stdin {
            Some(stdin) => stdin.flush(),
            None => Ok(()),
        }
    }
}

impl Drop for RawEncode {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn decode_args<'a>(flac: &'a Path, out: &'a Path) -> [&'a OsStr; 7] {
    [
        OsStr::new("-d"),
        OsStr::new("-s"),
        OsStr::new("-f"),
        OsStr::new("--keep-foreign-metadata"),
        OsStr::new("-o"),
        out.as_os_str(),
        flac.as_os_str(),
    ]
}

/// Have the kernel kill the child with SIGKILL when the thread that started it
/// ends (here: the conversion worker, so the process ending takes flac with it
/// instead of leaving it to finish a half-wanted encode). Linux only.
#[cfg(target_os = "linux")]
fn die_with_parent(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: the closure runs between fork and exec and only makes the async-signal-safe
    // `prctl` call, with integer arguments.
    unsafe {
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(not(target_os = "linux"))]
fn die_with_parent(_command: &mut Command) {}

/// Stand-ins for the `flac` program (feature `test-support`, for tests of crates that run an
/// encoder).
#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    /// An executable shell script `flac` in `dir`: a path of its own, so that the version cache
    /// (by path) cannot carry an answer from another test.
    pub fn script(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("flac");
        // Written by a child process: a write fd held here would leak into children other
        // test threads fork meanwhile, and exec of the script would then fail with ETXTBSY.
        let mut writer = Command::new("sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        writer
            .stdin
            .take()
            .unwrap()
            .write_all(format!("#!/bin/sh\n{body}\n").as_bytes())
            .unwrap();
        assert!(writer.wait().unwrap().success());
        path
    }

    /// A `flac` that only says its version.
    pub fn saying(dir: &Path, version: &str) -> PathBuf {
        script(dir, &format!("echo 'flac {version}'"))
    }
}

#[cfg(test)]
mod tests {
    use super::testing;
    use super::*;
    use pretty_assertions::assert_eq;
    use rstest::rstest;
    use tempfile::TempDir;

    #[test]
    fn versions_parse_to_major_and_minor() {
        assert_eq!(parse_version("flac 1.4.3\n"), Some((1, 4)));
        assert_eq!(parse_version("flac 1.3.4"), Some((1, 3)));
        assert_eq!(parse_version("flac 1.5.0"), Some((1, 5)));
        assert_eq!(parse_version("flac 2.0"), Some((2, 0)));
        assert_eq!(parse_version("flac"), None);
        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("flac one.two"), None);
        assert_eq!(parse_version("echo (GNU coreutils) 9.5"), None);
    }

    fn strings<S: AsRef<OsStr>>(args: impl IntoIterator<Item = S>) -> Vec<String> {
        args.into_iter()
            .map(|a| a.as_ref().to_string_lossy().into_owned())
            .collect()
    }

    #[rstest]
    #[case(3, "-j3")]
    #[case(1, "-j1")]
    fn encode_runs_level_8_with_the_threads_foreign_metadata_and_no_verify(
        #[case] threads: usize,
        #[case] j: &str,
    ) {
        let args = strings(encode_args(
            Path::new("/in/a.wav"),
            Path::new("/out/a.flac"),
            NonZeroUsize::new(threads).unwrap(),
        ));
        assert_eq!(
            args,
            [
                "-8",
                j,
                "-s",
                "-f",
                "--keep-foreign-metadata",
                "-o",
                "/out/a.flac",
                "/in/a.wav"
            ]
        );
        assert!(!args.iter().any(|a| a == "--verify"));
    }

    #[test]
    fn decode_keeps_foreign_metadata_to_rebuild_the_source() {
        let args = strings(decode_args(
            Path::new("/in/a.flac"),
            Path::new("/out/a.wav"),
        ));
        assert!(!args.iter().any(|a| a.starts_with("-j")));
        assert_eq!(
            args,
            [
                "-d",
                "-s",
                "-f",
                "--keep-foreign-metadata",
                "-o",
                "/out/a.wav",
                "/in/a.flac"
            ]
        );
    }

    #[test]
    fn raw_encode_reads_signed_little_endian_pcm_of_the_given_shape_from_stdin() {
        let args = strings(raw_encode_args(
            PcmShape::new(2, 96_000, 24).unwrap(),
            Path::new("/out/a.flac"),
            NonZeroUsize::new(2).unwrap(),
        ));
        assert_eq!(
            args,
            [
                "-8",
                "-j2",
                "-s",
                "-f",
                "--force-raw-format",
                "--endian=little",
                "--sign=signed",
                "--channels=2",
                "--bps=24",
                "--sample-rate=96000",
                "-o",
                "/out/a.flac",
                "-"
            ]
        );
    }

    #[test]
    fn the_minimum_is_1_5() {
        assert!((1, 4) < MIN_VERSION);
        assert!((1, 5) >= MIN_VERSION);
        assert!((2, 0) >= MIN_VERSION);
    }

    #[test]
    fn a_flac_1_4_is_too_old_and_says_what_is_needed() {
        let dir = TempDir::new().unwrap();
        let tool = FlacTool::at(testing::saying(dir.path(), "1.4.3"));
        let error = tool.ensure_usable().unwrap_err();
        assert!(matches!(error, EnvironmentError::FlacTooOld(_)), "{error}");
        assert!(error.to_string().contains("need 1.5"), "{error}");
    }

    #[test]
    fn a_flac_1_5_is_accepted() {
        let dir = TempDir::new().unwrap();
        let tool = FlacTool::at(testing::saying(dir.path(), "1.5.0"));
        tool.ensure_usable().expect("usable");
    }

    #[test]
    fn long_stderr_is_cut_from_the_front_on_a_char_boundary() {
        let text = "ä".repeat(500);
        let cut = tail(text.as_bytes());
        assert!(cut.starts_with("..."));
        assert!(cut.len() <= DETAIL_LIMIT + 3);
    }
}
