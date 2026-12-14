use std::path::Path;

use crate::PlaybackError;

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct AudioOutputConfig {
    /// Selected device name, or None for PipeWire auto-connect
    pub device_name: Option<String>,
    /// Retired: the stream rate is planned per track from the sink's rates and
    /// never persisted. Still read from old config files, never written.
    #[serde(default, skip_serializing)]
    pub sample_rate: Option<u32>,
    /// The node renders silence on its output (ADR-064). A file written
    /// before mute existed reads as unmuted.
    #[serde(default)]
    pub muted: bool,
}

/// Load audio output config from a JSON file. Returns default if file doesn't exist.
pub fn load_audio_config(path: &Path) -> Result<AudioOutputConfig, PlaybackError> {
    match std::fs::read_to_string(path) {
        Ok(contents) => {
            let config = serde_json::from_str(&contents).map_err(|e| {
                PlaybackError::AudioOutput(audio_output::AudioOutputError::AudioDevice(format!(
                    "Config parse error: {e}"
                )))
            })?;
            Ok(config)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(AudioOutputConfig::default()),
        Err(e) => Err(PlaybackError::Io(e)),
    }
}

/// Save audio output config to a JSON file (atomic write via temp file + rename).
pub fn save_audio_config(path: &Path, config: &AudioOutputConfig) -> Result<(), PlaybackError> {
    let json = serde_json::to_string_pretty(config).map_err(|e| {
        PlaybackError::AudioOutput(audio_output::AudioOutputError::AudioDevice(format!(
            "Config serialize error: {e}"
        )))
    })?;
    let tmp_path = path.with_extension("json.tmp");
    std::fs::write(&tmp_path, json)?;
    std::fs::rename(&tmp_path, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_has_no_device_and_no_rate() {
        let config = AudioOutputConfig::default();
        assert_eq!(config.device_name, None);
        assert_eq!(config.sample_rate, None);
        assert!(!config.muted);
    }

    #[test]
    fn an_old_config_with_a_rate_still_loads_and_the_rate_is_not_saved_again() {
        let tmp_dir = tempfile::tempdir().expect("tempdir");
        let path = tmp_dir.path().join("audio_config.json");
        std::fs::write(
            &path,
            r#"{"device_name": "iFi HD USB Audio", "sample_rate": 768000}"#,
        )
        .expect("write");

        let loaded = load_audio_config(&path).expect("load should succeed");
        assert_eq!(loaded.device_name.as_deref(), Some("iFi HD USB Audio"));

        save_audio_config(&path, &loaded).expect("save should succeed");
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(!text.contains("sample_rate"), "{text}");
        let reloaded = load_audio_config(&path).expect("load should succeed");
        assert_eq!(reloaded.device_name, loaded.device_name);
        assert_eq!(reloaded.sample_rate, None);
    }

    #[test]
    fn a_config_from_before_mute_reads_as_unmuted() {
        let tmp_dir = tempfile::tempdir().expect("tempdir");
        let path = tmp_dir.path().join("audio_config.json");
        std::fs::write(&path, r#"{"device_name": "dac"}"#).expect("write");
        let loaded = load_audio_config(&path).expect("load should succeed");
        assert!(!loaded.muted);
        assert_eq!(loaded.device_name.as_deref(), Some("dac"));
    }

    #[test]
    fn load_missing_file_returns_default() {
        let tmp_dir = tempfile::tempdir().expect("tempdir");
        let path = tmp_dir.path().join("nonexistent.json");
        let config = load_audio_config(&path).expect("load should succeed");
        assert_eq!(config, AudioOutputConfig::default());
    }

    #[test]
    fn round_trip_save_and_load() {
        let tmp_dir = tempfile::tempdir().expect("tempdir");
        let path = tmp_dir.path().join("audio_config.json");

        let original = AudioOutputConfig {
            device_name: Some("iFi HD USB Audio".to_string()),
            sample_rate: None,
            muted: true,
        };

        save_audio_config(&path, &original).expect("save should succeed");
        let loaded = load_audio_config(&path).expect("load should succeed");

        assert_eq!(original, loaded);
    }

    #[test]
    fn round_trip_with_no_device_name() {
        let tmp_dir = tempfile::tempdir().expect("tempdir");
        let path = tmp_dir.path().join("audio_config.json");

        let original = AudioOutputConfig::default();
        save_audio_config(&path, &original).expect("save should succeed");
        let loaded = load_audio_config(&path).expect("load should succeed");

        assert_eq!(original, loaded);
    }
}
