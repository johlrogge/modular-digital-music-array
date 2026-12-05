//! The properties of the capture stream (design §3): the graph is to run on the device's clock at
//! the recorded rate, with nothing resampling or remixing between the device and the ring.
//!
//! Confidence in each name and value syntax, against the PipeWire 1.4 docs (to be proved on
//! stage2 with `pw-dump` and `pw-cli info` while recording):
//!
//! - `media.type` / `media.category` / `media.role`: high (well-known keys). `Production` is a
//!   documented role; whether WirePlumber 0.5 gives it any policy of its own is unverified.
//! - `target.object` = a `node.name`: high (PipeWire >= 0.3.64, WirePlumber 0.4.x and later).
//! - `node.dont-reconnect` = `true`: high (`PW_KEY_NODE_DONT_RECONNECT`).
//! - `node.rate` = `1/R`: high (a fraction, as audio-output uses it).
//! - `node.lock-rate` = `true`: medium-high (`PW_KEY_NODE_LOCK_RATE`, a boolean).
//! - `node.latency` = `1024/R`: high (`PW_KEY_NODE_LATENCY`, a fraction).
//! - `node.force-rate` is NOT set: it forces the rate of the whole (merged) graph while the node
//!   is active, which could move another node's rate and silently resample mdma-audio's
//!   playback. `node.rate` and `node.lock-rate` ask for the rate without forcing it on others.
//! - `resample.disable` / `channelmix.disable` = `true`: medium (audioconvert's properties, read
//!   from the stream's props by the adapter; they must be in the stream props, not a config).
//!
//! No `node.group` or `link-group`: a group would tie the stream to another stream's cycle.

/// The properties of the capture stream for `target` (a node name), at `rate` Hz with `channels`.
pub fn stream_properties(target: &str, rate: u32, channels: u32) -> Vec<(&'static str, String)> {
    vec![
        ("media.type", "Audio".to_owned()),
        ("media.category", "Capture".to_owned()),
        ("media.role", "Production".to_owned()),
        ("node.name", "mdma-capture".to_owned()),
        ("audio.channels", channels.to_string()),
        ("target.object", target.to_owned()),
        ("node.dont-reconnect", "true".to_owned()),
        ("node.rate", format!("1/{rate}")),
        ("node.lock-rate", "true".to_owned()),
        ("node.latency", format!("1024/{rate}")),
        ("resample.disable", "true".to_owned()),
        ("channelmix.disable", "true".to_owned()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn prop<'a>(props: &'a [(&'static str, String)], key: &str) -> Option<&'a str> {
        props
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn the_stream_runs_the_graph_at_the_recorded_rate_with_nothing_in_between() {
        let props = stream_properties("alsa_input.x", 48_000, 2);
        for (key, value) in [
            ("media.category", "Capture"),
            ("target.object", "alsa_input.x"),
            ("node.dont-reconnect", "true"),
            ("node.rate", "1/48000"),
            ("node.lock-rate", "true"),
            ("node.latency", "1024/48000"),
            ("resample.disable", "true"),
            ("channelmix.disable", "true"),
            ("audio.channels", "2"),
        ] {
            assert_eq!(prop(&props, key), Some(value), "{key}");
        }
    }

    #[test]
    fn the_rate_follows_the_request_and_no_group_ties_the_stream_to_another() {
        let props = stream_properties("x", 96_000, 4);
        assert_eq!(prop(&props, "node.rate"), Some("1/96000"));
        assert_eq!(prop(&props, "node.latency"), Some("1024/96000"));
        assert_eq!(prop(&props, "audio.channels"), Some("4"));
        assert!(props
            .iter()
            .all(|(key, _)| !key.contains("group") && !key.contains("link")));
    }

    #[test]
    fn the_rate_is_never_forced_on_the_rest_of_the_graph() {
        let props = stream_properties("x", 48_000, 2);
        assert_eq!(prop(&props, "node.force-rate"), None);
        assert!(props.iter().all(|(key, _)| !key.contains("force")));
    }

    #[test]
    fn every_key_is_set_once() {
        let props = stream_properties("x", 48_000, 2);
        let mut keys: Vec<&str> = props.iter().map(|(k, _)| *k).collect();
        keys.sort_unstable();
        let before = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), before);
    }
}
