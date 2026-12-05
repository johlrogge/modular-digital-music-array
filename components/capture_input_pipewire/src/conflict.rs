//! The refusal of ADR-044 §7 (until S2c): a recording must not start while the playback sink of
//! the same device is open at another rate. The graph would run at the sink's rate, and a
//! device that cannot follow it would be resampled, which is no bit-exact recording.

use capture_session::InputError;
use pipewire_dump::NodeInfo;

/// The refusal, if any: a sink of the same card as `device` (the same `device.id`) that is
/// configured at a rate other than `rate`. A sink that is not open, or has no rate set, is no
/// obstacle; neither is a device with no card id. A single-rate card such as the DR-40X
/// cannot have a sink at another rate, so it is never refused.
pub fn sink_at_other_rate(
    nodes: &[NodeInfo],
    device: &NodeInfo,
    rate: u32,
) -> Result<(), InputError> {
    let Some(card) = device.device_id else {
        return Ok(());
    };
    let busy = nodes.iter().find(|node| {
        node.id != device.id
            && node.device_id == Some(card)
            && node.media_class == "Audio/Sink"
            && node.current_rate.is_some_and(|open_at| open_at != rate)
    });
    match busy {
        Some(sink) => Err(InputError::SinkAtOtherRate {
            sink: sink.name.clone(),
            sink_rate: sink.current_rate.unwrap_or_default(),
            rate,
        }),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pipewire_dump::{parse_nodes, parse_sources};
    use pretty_assertions::assert_eq;

    /// A multi-rate interface with a source and a sink on card 60, a sink on another card open
    /// at 96k, and the DR-40X: its sink is open at 48k.
    const DUMP: &str = r#"[
      {"id": 80, "info": {"props": {"media.class": "Audio/Source", "node.name": "dac_in", "device.id": 60},
        "params": {"EnumFormat": [{"mediaSubtype": "raw", "format": "S32LE", "rate": {"default": 48000, "min": 44100, "max": 96000}, "channels": 2}]}}},
      {"id": 81, "info": {"props": {"media.class": "Audio/Sink", "node.name": "dac_out", "device.id": 60},
        "params": {"Format": [{"mediaSubtype": "raw", "format": "S32LE", "rate": 44100, "channels": 2}]}}},
      {"id": 82, "info": {"props": {"media.class": "Audio/Sink", "node.name": "other_out", "device.id": 61},
        "params": {"Format": [{"mediaSubtype": "raw", "rate": 96000}]}}},
      {"id": 66, "info": {"props": {"media.class": "Audio/Source", "node.name": "tascam_in", "device.id": 51},
        "params": {"EnumFormat": [{"mediaSubtype": "raw", "format": "S24LE", "rate": 48000, "channels": 2}]}}},
      {"id": 65, "info": {"props": {"media.class": "Audio/Sink", "node.name": "tascam_out", "device.id": 51},
        "params": {"Format": [{"mediaSubtype": "raw", "format": "S24LE", "rate": 48000, "channels": 2}]}}}
    ]"#;

    fn device(name: &str) -> NodeInfo {
        parse_sources(DUMP)
            .unwrap()
            .into_iter()
            .find(|source| source.node.name == name)
            .unwrap()
            .node
    }

    #[test]
    fn a_sink_of_the_same_card_open_at_another_rate_refuses_the_recording() {
        let nodes = parse_nodes(DUMP).unwrap();
        assert_eq!(
            sink_at_other_rate(&nodes, &device("dac_in"), 48_000),
            Err(InputError::SinkAtOtherRate {
                sink: "dac_out".into(),
                sink_rate: 44_100,
                rate: 48_000
            })
        );
    }

    #[test]
    fn the_same_rate_is_no_obstacle_and_neither_is_another_card() {
        let nodes = parse_nodes(DUMP).unwrap();
        // The sink runs at 44.1k: recording at 44.1k is fine. The sink of card 61 at 96k is
        // another device's.
        assert_eq!(
            sink_at_other_rate(&nodes, &device("dac_in"), 44_100),
            Ok(())
        );
    }

    #[test]
    fn the_single_rate_dr40x_is_never_refused() {
        let nodes = parse_nodes(DUMP).unwrap();
        assert_eq!(
            sink_at_other_rate(&nodes, &device("tascam_in"), 48_000),
            Ok(())
        );
    }

    #[test]
    fn a_sink_that_is_not_open_or_a_source_without_a_card_is_no_obstacle() {
        let mut nodes = parse_nodes(DUMP).unwrap();
        for node in &mut nodes {
            node.current_rate = None;
        }
        assert_eq!(
            sink_at_other_rate(&nodes, &device("dac_in"), 48_000),
            Ok(())
        );

        let mut cardless = device("dac_in");
        cardless.device_id = None;
        let nodes = parse_nodes(DUMP).unwrap();
        assert_eq!(sink_at_other_rate(&nodes, &cardless, 48_000), Ok(()));
    }
}
