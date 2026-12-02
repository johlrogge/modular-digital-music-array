//! The `flac` command-line program (libFLAC), found on PATH or at a given path.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use crate::refusal::{EncodeError, EnvironmentError, Refusal, RefusalReason};

/// `--keep-foreign-metadata` for AIFF needs libFLAC 1.4.
const MIN_VERSION: (u32, u32) = (1, 4);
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

    /// The program exists and is 1.4 or newer. Checked once per binary and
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
                "found {}.{}, need 1.4",
                version.0, version.1
            )));
        }
        if let Ok(mut accepted) = accepted().lock() {
            accepted.insert(self.binary.clone());
        }
        Ok(())
    }

    /// `flac -8 --keep-foreign-metadata -o out src`. `-f` replaces a leftover
    /// of a crashed run; `-s` keeps stderr to the errors. No `--verify`: the
    /// rebuild check (`flac -d`, then the hash of what it wrote against the
    /// hash of the source) is stronger (ADR-037, 2026-12-02).
    pub fn encode(&self, src: &Path, out: &Path) -> Result<(), EncodeError> {
        self.run(encode_args(src, out), RefusalReason::EncoderFailed)
    }

    /// `flac -d --keep-foreign-metadata -o out flac`.
    pub fn decode(&self, flac: &Path, out: &Path) -> Result<(), EncodeError> {
        self.run(decode_args(flac, out), RefusalReason::RebuildMismatch)
    }

    /// Run flac to the end and report. `failure` is the refusal for a flac that
    /// ran and rejected the file. There is no timeout: this runs on the
    /// background conversion worker (ADR-037 decision 7), never on a request
    /// thread, and a long track legitimately takes a while.
    fn run<'a>(
        &self,
        args: impl IntoIterator<Item = &'a OsStr>,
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
        if output.status.success() {
            return Ok(());
        }
        let detail = format!("flac {}: {}", output.status, tail(&output.stderr));
        if output.status.code().is_none() {
            return Err(EnvironmentError::FlacKilled(detail).into());
        }
        Err(Refusal::new(failure, detail).into())
    }
}

fn encode_args<'a>(src: &'a Path, out: &'a Path) -> [&'a OsStr; 7] {
    [
        OsStr::new("-8"),
        OsStr::new("-s"),
        OsStr::new("-f"),
        OsStr::new("--keep-foreign-metadata"),
        OsStr::new("-o"),
        out.as_os_str(),
        src.as_os_str(),
    ]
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

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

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

    fn strings(args: [&OsStr; 7]) -> Vec<String> {
        args.iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn encode_runs_level_8_with_foreign_metadata_and_no_verify() {
        let args = strings(encode_args(
            Path::new("/in/a.wav"),
            Path::new("/out/a.flac"),
        ));
        assert_eq!(
            args,
            [
                "-8",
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
    fn the_minimum_is_1_4() {
        assert!((1, 3) < MIN_VERSION);
        assert!((1, 4) >= MIN_VERSION);
        assert!((2, 0) >= MIN_VERSION);
    }

    #[test]
    fn long_stderr_is_cut_from_the_front_on_a_char_boundary() {
        let text = "ä".repeat(500);
        let cut = tail(text.as_bytes());
        assert!(cut.starts_with("..."));
        assert!(cut.len() <= DETAIL_LIMIT + 3);
    }
}
