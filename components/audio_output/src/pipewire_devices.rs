use crate::{AudioOutputError, SinkRates};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::io::Read;
use std::num::NonZeroU32;
use std::process::{Command, Output, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Reported as the maximum rate of a sink that lists none.
const DEFAULT_MAX_RATE: u32 = 48_000;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AudioSink {
    pub id: u32,
    pub name: String,
    pub description: String,
    /// Highest accepted rate, for the wire protocol; see `rates`.
    pub max_sample_rate: u32,
    /// Every rate the sink accepts. Not part of the serialised form.
    #[serde(skip)]
    pub rates: SinkRates,
}

/// Internal structure for deserialising pw-dump entries.
#[derive(Debug, Deserialize)]
struct PwEntry {
    id: u32,
    #[serde(rename = "type")]
    kind: Option<String>,
    info: Option<PwInfo>,
    /// Only objects of the Metadata type have these.
    metadata: Option<Vec<PwMetadata>>,
}

/// One key of a PipeWire Metadata object.
#[derive(Debug, Deserialize)]
struct PwMetadata {
    key: Option<String>,
    value: Option<Value>,
}

const METADATA_TYPE: &str = "PipeWire:Interface:Metadata";
/// The metadata key holding the name of the default sink.
const DEFAULT_SINK_KEY: &str = "default.audio.sink";

#[derive(Debug, Deserialize)]
struct PwInfo {
    props: Option<Value>,
    params: Option<Value>,
}

/// Parse pw-dump JSON text into a list of AudioSink values.
/// Exposed for testing so tests do not need PipeWire running.
pub fn parse_sinks(json: &str) -> Result<Vec<AudioSink>, AudioOutputError> {
    let entries = parse_entries(json)?;

    let mut sinks = Vec::new();

    for entry in entries {
        let Some(info) = entry.info else { continue };
        let Some(props) = info.props else { continue };

        let media_class = props
            .get("media.class")
            .and_then(|v| v.as_str())
            .unwrap_or("");

        if media_class != "Audio/Sink" {
            continue;
        }

        let name = props
            .get("node.name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let description = props
            .get("node.description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let rates = extract_rates(info.params.as_ref());
        let max_sample_rate = rates.max().map_or(DEFAULT_MAX_RATE, NonZeroU32::get);

        sinks.push(AudioSink {
            id: entry.id,
            name,
            description,
            max_sample_rate,
            rates,
        });
    }

    Ok(sinks)
}

fn parse_entries(json: &str) -> Result<Vec<PwEntry>, AudioOutputError> {
    serde_json::from_str(json)
        .map_err(|e| AudioOutputError::AudioDevice(format!("pw-dump parse error: {e}")))
}

/// The name of PipeWire's default sink, from the `default.audio.sink` key of
/// pw-dump's Metadata objects. `None` when the dump names none.
pub fn parse_default_sink(json: &str) -> Result<Option<String>, AudioOutputError> {
    Ok(default_sink_name(&parse_entries(json)?))
}

fn default_sink_name(entries: &[PwEntry]) -> Option<String> {
    entries
        .iter()
        .filter(|entry| entry.kind.as_deref() == Some(METADATA_TYPE))
        .flat_map(|entry| entry.metadata.iter().flatten())
        .filter(|item| item.key.as_deref() == Some(DEFAULT_SINK_KEY))
        .find_map(sink_name_of)
}

/// The sink name a `default.audio.sink` item holds: `{"name": "..."}`.
fn sink_name_of(item: &PwMetadata) -> Option<String> {
    let name = item.value.as_ref()?.get("name")?;
    name.as_str().map(str::to_owned)
}

/// The sink in the dump `json` that is named `device`, or PipeWire's default
/// sink when no device is named. `None` when there is no such sink (yet).
pub fn find_sink(json: &str, device: Option<&str>) -> Result<Option<AudioSink>, AudioOutputError> {
    let wanted = match device {
        Some(name) => Some(name.to_owned()),
        None => parse_default_sink(json)?,
    };
    let Some(wanted) = wanted else {
        return Ok(None);
    };
    Ok(parse_sinks(json)?.into_iter().find(|s| s.name == wanted))
}

/// A JSON number as a sample rate (zero and out-of-range values are no rate).
fn hz(v: &Value) -> Option<NonZeroU32> {
    v.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .and_then(NonZeroU32::new)
}

/// A set of rates, `None` when it would be empty.
fn discrete(rates: impl Iterator<Item = NonZeroU32>) -> Option<SinkRates> {
    let set: BTreeSet<NonZeroU32> = rates.collect();
    (!set.is_empty()).then_some(SinkRates::Discrete(set))
}

/// Resolve a `rate` JSON value to the rates it offers. pw-dump writes:
/// - a bare integer for one rate,
/// - `{"default": N, "min": N, "max": N}` for a range,
/// - `{"default": N, "alt1": N, ...}` for a choice of rates,
/// - (also accepted) a plain array of integers.
fn rates_from_value(v: &Value) -> Option<SinkRates> {
    match v {
        Value::Number(_) => discrete(hz(v).into_iter()),
        Value::Array(items) => discrete(items.iter().filter_map(hz)),
        Value::Object(obj) => match (obj.get("min").and_then(hz), obj.get("max").and_then(hz)) {
            (Some(min), Some(max)) => Some(SinkRates::Range { min, max }),
            _ => discrete(
                obj.iter()
                    .filter(|(key, _)| *key == "default" || key.starts_with("alt"))
                    .filter_map(|(_, value)| hz(value)),
            ),
        },
        _ => None,
    }
}

/// Whether a format entry may describe a PCM stream: it says "raw", or says
/// nothing about its subtype (older pw-dump output). DSD and other non-PCM
/// subtypes are excluded so they cannot widen the PCM rates.
fn is_pcm_entry(entry: &Value) -> bool {
    match entry.get("mediaSubtype").and_then(Value::as_str) {
        Some(subtype) => subtype == "raw",
        None => true,
    }
}

/// Walk `info.params.EnumFormat` and merge the `rate` of every PCM entry.
/// `Unknown` when the sink lists no usable rate.
fn extract_rates(params: Option<&Value>) -> SinkRates {
    params
        .and_then(|p| p.get("EnumFormat"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entry| is_pcm_entry(entry))
        .filter_map(|entry| entry.get("rate").and_then(rates_from_value))
        .fold(SinkRates::Unknown, SinkRates::merge)
}

/// Enumerate audio sinks by running `pw-dump` and parsing its JSON output.
pub fn list_sinks() -> Result<Vec<AudioSink>, AudioOutputError> {
    parse_sinks(&run_pw_dump()?)
}

/// The sink named `device`, or PipeWire's default sink when no device is
/// named, as `pw-dump` says now. `None` when there is no such sink (yet).
pub fn lookup_sink(device: Option<&str>) -> Result<Option<AudioSink>, AudioOutputError> {
    find_sink(&run_pw_dump()?, device)
}

/// How long `pw-dump` may take: it runs on the track-start path, and a hung
/// PipeWire must not hang playback with it.
const PW_DUMP_TIMEOUT: Duration = Duration::from_secs(2);

/// Run `command` and collect its output, killing it when it has not finished
/// within `limit`.
fn run_with_deadline(mut command: Command, limit: Duration) -> Result<Output, AudioOutputError> {
    let program = command.get_program().to_string_lossy().into_owned();
    let failed = |what: &str, e: std::io::Error| {
        AudioOutputError::AudioDevice(format!("{program}: {what}: {e}"))
    };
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
                return Err(AudioOutputError::AudioDevice(format!(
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

/// How often a running command is checked for having finished.
const WAIT_POLL: Duration = Duration::from_millis(5);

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

fn run_pw_dump() -> Result<String, AudioOutputError> {
    let output = run_with_deadline(Command::new("pw-dump"), PW_DUMP_TIMEOUT)?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AudioOutputError::AudioDevice(format!(
            "pw-dump exited with status {}: {stderr}",
            output.status
        )));
    }

    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_sinks_fixture() -> &'static str {
        r#"[
          {
            "id": 42,
            "type": "PipeWire:Interface:Node",
            "info": {
              "props": {
                "media.class": "Audio/Sink",
                "node.name": "alsa_output.usb-1",
                "node.description": "USB Audio Output"
              },
              "params": {
                "EnumFormat": [
                  { "mediaType": "audio", "mediaSubtype": "raw", "rate": { "default": 48000, "min": 44100, "max": 384000 } },
                  { "mediaType": "audio", "mediaSubtype": "raw", "rate": { "default": 48000, "min": 44100, "max": 96000 } }
                ]
              }
            }
          },
          {
            "id": 99,
            "type": "PipeWire:Interface:Node",
            "info": {
              "props": {
                "media.class": "Audio/Source",
                "node.name": "alsa_input.usb-1",
                "node.description": "USB Audio Input"
              },
              "params": {}
            }
          },
          {
            "id": 7,
            "type": "PipeWire:Interface:Node",
            "info": {
              "props": {
                "media.class": "Audio/Sink",
                "node.name": "alsa_output.pci-0",
                "node.description": "Built-in Audio"
              },
              "params": {
                "EnumFormat": [
                  { "mediaType": "audio", "mediaSubtype": "raw", "rate": { "default": 48000, "min": 44100, "max": 48000 } },
                  { "mediaType": "audio", "mediaSubtype": "raw", "rate": { "default": 48000, "min": 44100, "max": 48000 } }
                ]
              }
            }
          }
        ]"#
    }

    fn dsd_sink_fixture() -> &'static str {
        r#"[
          {
            "id": 55,
            "type": "PipeWire:Interface:Node",
            "info": {
              "props": {
                "media.class": "Audio/Sink",
                "node.name": "alsa_output.dsd-dac",
                "node.description": "DSD DAC"
              },
              "params": {
                "EnumFormat": [
                  { "mediaType": "audio", "mediaSubtype": "raw", "rate": { "default": 48000, "min": 44100, "max": 384000 } },
                  { "mediaType": "audio", "mediaSubtype": "dsd", "rate": { "default": 48000, "min": 44100, "max": 1536000 } }
                ]
              }
            }
          }
        ]"#
    }

    fn no_subtype_fixture() -> &'static str {
        r#"[
          {
            "id": 88,
            "type": "PipeWire:Interface:Node",
            "info": {
              "props": {
                "media.class": "Audio/Sink",
                "node.name": "alsa_output.legacy",
                "node.description": "Legacy Sink"
              },
              "params": {
                "EnumFormat": [
                  { "mediaType": "audio", "rate": { "default": 48000, "min": 44100, "max": 192000 } },
                  { "mediaType": "audio", "rate": { "default": 48000, "min": 44100, "max": 96000 } }
                ]
              }
            }
          }
        ]"#
    }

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

    #[test]
    fn parses_fixture_and_filters_non_sink_nodes() {
        let sinks = parse_sinks(two_sinks_fixture()).expect("parse should succeed");
        assert_eq!(sinks.len(), 2, "should return exactly 2 sinks");

        let ids: Vec<u32> = sinks.iter().map(|s| s.id).collect();
        assert!(ids.contains(&42));
        assert!(ids.contains(&7));
        assert!(!ids.contains(&99), "source node must be filtered out");

        let usb = sinks.iter().find(|s| s.id == 42).unwrap();
        assert_eq!(usb.name, "alsa_output.usb-1");
        assert_eq!(usb.description, "USB Audio Output");
    }

    #[test]
    fn handles_empty_pw_dump_output() {
        let sinks = parse_sinks("[]").expect("empty array should parse cleanly");
        assert!(sinks.is_empty());
    }

    #[test]
    fn extracts_max_sample_rate_from_enum_format() {
        let sinks = parse_sinks(two_sinks_fixture()).expect("parse should succeed");
        let usb = sinks.iter().find(|s| s.id == 42).unwrap();
        assert_eq!(
            usb.max_sample_rate, 384_000,
            "should pick the highest rate from EnumFormat"
        );

        let builtin = sinks.iter().find(|s| s.id == 7).unwrap();
        assert_eq!(builtin.max_sample_rate, 48_000);
    }

    #[test]
    fn a_bare_integer_and_a_lone_default_are_one_discrete_rate() {
        let one = Some(SinkRates::discrete(&[96_000]));
        assert_eq!(rates_from_value(&serde_json::json!(96000u64)), one);
        assert_eq!(
            rates_from_value(&serde_json::json!({ "default": 96000 })),
            one
        );
    }

    #[test]
    fn dsd_entries_are_excluded_from_max_sample_rate() {
        let sinks = parse_sinks(dsd_sink_fixture()).expect("parse should succeed");
        assert_eq!(sinks.len(), 1);
        assert_eq!(
            sinks[0].max_sample_rate, 384_000,
            "DSD entry with rate 1536000 must not inflate max_sample_rate"
        );
    }

    #[test]
    fn entries_without_media_subtype_fall_back_to_all_entries() {
        let sinks = parse_sinks(no_subtype_fixture()).expect("parse should succeed");
        assert_eq!(sinks.len(), 1);
        assert_eq!(
            sinks[0].max_sample_rate, 192_000,
            "when no entry has mediaSubtype, should fall back to max across all entries"
        );
    }

    #[test]
    fn defaults_max_rate_to_48000_when_params_absent() {
        let json = r#"[
          {
            "id": 1,
            "info": {
              "props": {
                "media.class": "Audio/Sink",
                "node.name": "dummy",
                "node.description": "Dummy Sink"
              }
            }
          }
        ]"#;
        let sinks = parse_sinks(json).expect("parse should succeed");
        assert_eq!(sinks.len(), 1);
        assert_eq!(sinks[0].max_sample_rate, 48_000);
        assert_eq!(sinks[0].rates, SinkRates::Unknown);
    }

    const TASCAM: &str = "alsa_output.usb-TEAC_Corporation_TASCAM_DR_Series-00.analog-stereo";

    /// The Tascam sink and the default-metadata object of the same dump.
    fn tascam_dump() -> String {
        let sink = include_str!("../tests/fixtures/sink-tascam-dr40x.json");
        let meta = include_str!("../tests/fixtures/metadata-default-tascam.json");
        format!(
            "{},{}",
            sink.trim().trim_end_matches(']'),
            meta.trim().trim_start_matches('[')
        )
    }

    #[test]
    fn the_default_sink_is_named_by_the_default_metadata() {
        let json = include_str!("../tests/fixtures/metadata-default-tascam.json");
        assert_eq!(parse_default_sink(json).unwrap().as_deref(), Some(TASCAM));
    }

    #[test]
    fn a_dump_that_names_no_default_sink_has_none() {
        assert_eq!(parse_default_sink("[]").unwrap(), None);
        assert_eq!(parse_default_sink(two_sinks_fixture()).unwrap(), None);
        // Settings metadata, and a configured (not live) default, are not it.
        let other = r#"[{"id": 30, "type": "PipeWire:Interface:Metadata", "metadata": [
            {"subject": 0, "key": "clock.rate", "type": "", "value": 48000},
            {"subject": 0, "key": "default.configured.audio.sink", "value": {"name": "x"}}
        ]}]"#;
        assert_eq!(parse_default_sink(other).unwrap(), None);
    }

    #[test]
    fn a_malformed_dump_is_an_error_not_no_default() {
        assert!(parse_default_sink("not json").is_err());
    }

    #[test]
    fn with_no_device_named_the_default_sink_is_found() {
        let sink = find_sink(&tascam_dump(), None).unwrap().expect("a sink");
        assert_eq!(sink.name, TASCAM);
        assert_eq!(sink.rates, SinkRates::discrete(&[48_000]));
    }

    #[test]
    fn a_named_device_is_found_by_name_and_a_missing_one_is_not() {
        let dump = two_sinks_fixture();
        let found = find_sink(dump, Some("alsa_output.pci-0")).unwrap();
        assert_eq!(found.map(|s| s.id), Some(7));
        let missing = find_sink(dump, Some("gone")).unwrap();
        assert!(missing.is_none());
    }

    #[test]
    fn with_no_default_and_no_device_there_is_no_sink() {
        let found = find_sink(two_sinks_fixture(), None).unwrap();
        assert!(found.is_none());
    }

    /// A one-sink pw-dump whose EnumFormat holds the given entries.
    fn sink_with_formats(formats: &str) -> String {
        format!(
            r#"[{{"id": 1, "info": {{"props": {{"media.class": "Audio/Sink",
            "node.name": "s", "node.description": "S"}},
            "params": {{"EnumFormat": [{formats}]}}}}}}]"#
        )
    }

    #[test]
    fn fosi_is_a_range_and_its_dsd_entry_is_ignored() {
        let json = include_str!("../tests/fixtures/sink-fosi-q6.json");
        let sinks = parse_sinks(json).expect("parse");
        assert_eq!(sinks.len(), 1);
        assert_eq!(sinks[0].rates, SinkRates::range(44_100, 768_000));
        assert_eq!(sinks[0].max_sample_rate, 768_000);
    }

    #[test]
    fn tascam_accepts_exactly_48k() {
        let json = include_str!("../tests/fixtures/sink-tascam-dr40x.json");
        let sinks = parse_sinks(json).expect("parse");
        assert_eq!(sinks[0].rates, SinkRates::discrete(&[48_000]));
        assert_eq!(sinks[0].max_sample_rate, 48_000);
    }

    #[test]
    fn a_choice_enum_is_a_discrete_set() {
        let json = sink_with_formats(
            r#"{"mediaSubtype": "raw", "rate": {"default": 48000, "alt1": 44100, "alt2": 96000}}"#,
        );
        let sinks = parse_sinks(&json).expect("parse");
        assert_eq!(
            sinks[0].rates,
            SinkRates::discrete(&[44_100, 48_000, 96_000])
        );
        assert_eq!(sinks[0].max_sample_rate, 96_000);
    }

    #[test]
    fn a_list_of_rates_is_a_discrete_set() {
        let json = sink_with_formats(r#"{"mediaSubtype": "raw", "rate": [48000, 44100]}"#);
        let sinks = parse_sinks(&json).expect("parse");
        assert_eq!(sinks[0].rates, SinkRates::discrete(&[44_100, 48_000]));
    }

    #[test]
    fn several_raw_entries_merge() {
        let discrete_entries = sink_with_formats(
            r#"{"mediaSubtype": "raw", "rate": 44100}, {"mediaSubtype": "raw", "rate": 96000}"#,
        );
        let sinks = parse_sinks(&discrete_entries).expect("parse");
        assert_eq!(sinks[0].rates, SinkRates::discrete(&[44_100, 96_000]));

        let ranges = parse_sinks(two_sinks_fixture()).expect("parse");
        let usb = ranges.iter().find(|s| s.id == 42).unwrap();
        assert_eq!(usb.rates, SinkRates::range(44_100, 384_000));
    }

    #[test]
    fn an_entry_without_a_usable_rate_leaves_the_rates_unknown() {
        let json = sink_with_formats(r#"{"mediaSubtype": "raw", "format": "S16LE"}"#);
        let sinks = parse_sinks(&json).expect("parse");
        assert_eq!(sinks[0].rates, SinkRates::Unknown);
    }
}
