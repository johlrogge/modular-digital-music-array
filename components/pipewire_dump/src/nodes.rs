//! The nodes of the graph, and the audio sources among them.

use crate::entries::{parse_entries, PwEntry};
use crate::rates::{extract_channels, extract_current_rate, extract_formats, extract_rates};
use crate::{DumpError, SinkRates};
use serde_json::Value;

/// A node of the graph, as far as the capture input needs to know it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeInfo {
    pub id: u32,
    /// `node.name`: what a stream's `target.object` is given.
    pub name: String,
    pub description: String,
    pub media_class: String,
    /// `device.id`: the card the node belongs to, shared by its sink and its source.
    pub device_id: Option<u32>,
    /// The rate the node is configured at now (its negotiated `Format`), if it is open.
    pub current_rate: Option<u32>,
}

/// An audio source with what it offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioSource {
    pub node: NodeInfo,
    /// The channel count the device offers, if it said.
    pub channels: Option<u32>,
    /// The sample formats offered, by SPA's names (`S24LE`, `S24_32LE`, `S32LE`...).
    pub formats: Vec<String>,
    pub rates: SinkRates,
}

fn prop_str<'a>(props: &'a Value, key: &str) -> Option<&'a str> {
    props.get(key).and_then(Value::as_str)
}

/// `device.id` is a number in pw-dump, but a string of digits in some versions.
fn device_id(props: &Value) -> Option<u32> {
    match props.get("device.id")? {
        Value::Number(n) => n.as_u64().and_then(|n| u32::try_from(n).ok()),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// The node an entry is, when it has a name.
fn node_of(entry: &PwEntry) -> Option<NodeInfo> {
    let props = entry.info.as_ref()?.props.as_ref()?;
    Some(NodeInfo {
        id: entry.id,
        name: prop_str(props, "node.name")?.to_string(),
        description: prop_str(props, "node.description")
            .unwrap_or_default()
            .to_string(),
        media_class: prop_str(props, "media.class")
            .unwrap_or_default()
            .to_string(),
        device_id: device_id(props),
        current_rate: extract_current_rate(entry.info.as_ref()?.params.as_ref()),
    })
}

/// Every named node of the dump.
pub fn parse_nodes(json: &str) -> Result<Vec<NodeInfo>, DumpError> {
    Ok(parse_entries(json)?.iter().filter_map(node_of).collect())
}

/// Whether a media class is an audio source: a device's (`Audio/Source`) or a virtual one
/// (`Audio/Source/Virtual`). Sink monitors are not nodes of their own.
fn is_source_class(class: &str) -> bool {
    class == "Audio/Source" || class.starts_with("Audio/Source/")
}

/// The audio sources of the dump, each with the formats, rates and channels it offers.
pub fn parse_sources(json: &str) -> Result<Vec<AudioSource>, DumpError> {
    let entries = parse_entries(json)?;
    Ok(entries
        .iter()
        .filter_map(|entry| {
            let node = node_of(entry)?;
            if !is_source_class(&node.media_class) {
                return None;
            }
            let params = entry.info.as_ref()?.params.as_ref();
            Some(AudioSource {
                channels: extract_channels(params),
                formats: extract_formats(params),
                rates: extract_rates(params),
                node,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    const TASCAM_SOURCE: &str = include_str!("../tests/fixtures/source-tascam-dr40x.json");
    const GRAPH: &str = include_str!("../tests/fixtures/graph-tascam-fosi-virtual.json");
    const TASCAM_NAME: &str = "alsa_input.usb-TEAC_Corporation_TASCAM_DR_Series-00.analog-stereo";

    #[test]
    fn the_dr40x_is_one_stereo_source_at_48k_in_three_byte_24_bit() {
        let sources = parse_sources(TASCAM_SOURCE).unwrap();
        assert_eq!(
            sources,
            [AudioSource {
                node: NodeInfo {
                    id: 66,
                    name: TASCAM_NAME.to_string(),
                    description: "TASCAM DR-40X".to_string(),
                    media_class: "Audio/Source".to_string(),
                    device_id: Some(51),
                    current_rate: None,
                },
                channels: Some(2),
                formats: vec!["S24LE".to_string()],
                rates: SinkRates::discrete(&[48_000]),
            }]
        );
    }

    #[test]
    fn only_sources_are_listed_and_a_virtual_one_is_a_source_too() {
        let sources = parse_sources(GRAPH).unwrap();
        let names: Vec<&str> = sources.iter().map(|s| s.node.name.as_str()).collect();
        assert_eq!(names, [TASCAM_NAME, "mdma_test_source", "float_only"]);
        let virtual_source = &sources[1];
        assert_eq!(virtual_source.node.device_id, None);
        assert_eq!(virtual_source.formats, ["S32LE", "S24_32LE", "S16LE"]);
        assert_eq!(virtual_source.rates, SinkRates::range(1, 384_000));
    }

    #[test]
    fn nodes_carry_their_device_id_as_a_number_or_a_string_of_digits() {
        let nodes = parse_nodes(GRAPH).unwrap();
        let device_of = |id: u32| nodes.iter().find(|n| n.id == id).unwrap().device_id;
        assert_eq!(device_of(65), Some(51), "the Tascam sink");
        assert_eq!(device_of(66), Some(51), "the Tascam source, same card");
        assert_eq!(device_of(67), Some(52), "a string in the dump");
        assert_eq!(device_of(91), None);
    }

    #[test]
    fn objects_without_a_node_name_are_not_nodes() {
        let nodes = parse_nodes(GRAPH).unwrap();
        assert!(nodes.iter().all(|n| n.id != 31), "the metadata object");
        assert_eq!(nodes.len(), 6);
        assert!(parse_nodes("not json").is_err());
        assert!(parse_sources("[]").unwrap().is_empty());
    }
}
