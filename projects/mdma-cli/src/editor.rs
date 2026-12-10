//! Editing text in the user's `$EDITOR` (falls back to vi).

use color_eyre::eyre::eyre;
use color_eyre::Result;
use std::io::Write;

const SUFFIX: &str = ".plist";

/// Create a uniquely named temp file `<prefix><random>.plist` containing `initial`.
/// The file is removed when the returned handle is dropped.
fn create_temp(prefix: &str, initial: &str) -> std::io::Result<tempfile::NamedTempFile> {
    let mut file = tempfile::Builder::new()
        .prefix(prefix)
        .suffix(SUFFIX)
        .tempfile()?;
    file.write_all(initial.as_bytes())?;
    file.flush()?;
    Ok(file)
}

/// Write `initial` to a unique temp file named `<prefix><random>.plist`, open it
/// in `$EDITOR`, and return the saved text. The file is removed afterwards.
///
/// Fails when the file cannot be written or read back, the editor cannot be
/// launched, or it exits with a non-zero status.
pub(crate) fn edit_text(prefix: &str, initial: &str) -> Result<String> {
    edit_text_with(std::env::var("EDITOR").ok().as_deref(), prefix, initial)
}

/// [`edit_text`] with the editor given (`None`: vi), so no caller needs the environment.
fn edit_text_with(editor: Option<&str>, prefix: &str, initial: &str) -> Result<String> {
    let file = create_temp(prefix, initial).map_err(|e| eyre!("Failed to write temp file: {e}"))?;
    let path = file.path();

    let editor = editor.unwrap_or("vi");
    let status = std::process::Command::new(editor)
        .arg(path)
        .status()
        .map_err(|e| eyre!("Failed to launch editor '{editor}': {e}"))?;
    if !status.success() {
        return Err(eyre!("Editor exited with non-zero status"));
    }

    // Read by path: editors may replace the file, so the open handle can be stale.
    std::fs::read_to_string(path).map_err(|e| eyre!("Failed to read temp file: {e}"))
}

/// Keep `text` in a file that is not removed, so work the user did in the
/// editor survives a rejected save. Returns its path (`None` if it cannot be written).
/// The file goes in `dir` (the system temp dir for the real command), so a test can
/// keep it in a directory it removes.
pub(crate) fn keep_text(
    dir: &std::path::Path,
    prefix: &str,
    text: &str,
) -> Option<std::path::PathBuf> {
    let mut file = tempfile::Builder::new()
        .prefix(prefix)
        .suffix(SUFFIX)
        .tempfile_in(dir)
        .ok()?;
    file.write_all(text.as_bytes()).ok()?;
    file.flush().ok()?;
    file.keep().ok().map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{failure_text, spawn_lock};

    /// Edit `initial` with `editor`. It starts a process, so it holds `spawn_lock` (#107).
    fn edit_with(editor: &str, initial: &str) -> Result<String> {
        let _lock = spawn_lock();
        edit_text_with(Some(editor), "mdma-test-", initial)
    }

    #[test]
    fn editor_failing_is_an_error() {
        let result = edit_with("false", "x");
        assert_eq!(failure_text(result), "Editor exited with non-zero status");
    }

    #[test]
    fn editor_that_cannot_launch_is_an_error() {
        let result = edit_with("mdma-no-such-editor", "x");
        let text = failure_text(result);
        assert!(
            text.starts_with("Failed to launch editor 'mdma-no-such-editor': "),
            "{text}"
        );
    }

    #[test]
    fn unchanged_text_comes_back_when_the_editor_succeeds() {
        let result = edit_with("true", "hello\n");
        assert_eq!(result.unwrap(), "hello\n");
    }

    #[test]
    fn concurrent_temp_files_get_distinct_paths() {
        let a = create_temp("mdma-queue-", "a").unwrap();
        let b = create_temp("mdma-queue-", "b").unwrap();
        assert_ne!(a.path(), b.path());
    }

    #[test]
    fn temp_file_has_prefix_suffix_and_initial_content() {
        let f = create_temp("mdma-queue-", "hello").unwrap();
        let name = f.path().file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("mdma-queue-"), "{name}");
        assert!(name.ends_with(".plist"), "{name}");
        assert_eq!(std::fs::read_to_string(f.path()).unwrap(), "hello");
    }

    #[test]
    fn temp_file_is_removed_on_drop() {
        let f = create_temp("mdma-queue-", "x").unwrap();
        let path = f.path().to_path_buf();
        drop(f);
        assert!(!path.exists());
    }
}
