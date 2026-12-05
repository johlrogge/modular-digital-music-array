//! What the `EnumFormat` list of a node offers: rates, sample formats, channels.

use crate::SinkRates;
use serde_json::Value;
use std::collections::BTreeSet;
use std::num::NonZeroU32;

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
                    .filter(|(key, _)| is_choice_key(key))
                    .filter_map(|(_, value)| hz(value)),
            ),
        },
        _ => None,
    }
}

/// The keys of a choice object that hold a value: the default and the alternatives.
fn is_choice_key(key: &str) -> bool {
    key == "default" || key.starts_with("alt")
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

/// The PCM entries of `info.params.EnumFormat`.
fn pcm_entries(params: Option<&Value>) -> impl Iterator<Item = &Value> {
    params
        .and_then(|p| p.get("EnumFormat"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entry| is_pcm_entry(entry))
}

/// Walk `info.params.EnumFormat` and merge the `rate` of every PCM entry.
/// `Unknown` when the node lists no usable rate.
pub fn extract_rates(params: Option<&Value>) -> SinkRates {
    pcm_entries(params)
        .filter_map(|entry| entry.get("rate").and_then(rates_from_value))
        .fold(SinkRates::Unknown, SinkRates::merge)
}

/// The rate a node is configured at now: the `rate` of the first entry of `info.params.Format`
/// (the negotiated format; `EnumFormat` lists what is possible). `None` for a node that has
/// no format set (not open) or no usable rate.
pub fn extract_current_rate(params: Option<&Value>) -> Option<u32> {
    params?
        .get("Format")?
        .as_array()?
        .iter()
        .find_map(|entry| entry.get("rate").and_then(hz))
        .map(NonZeroU32::get)
}

/// The sample formats of every PCM entry, by the names SPA gives them (`S24LE` is 3 bytes,
/// `S24_32LE` is 24 bits in 4), in the order offered, each once. A `format` is a name, a
/// choice `{"default": name, "alt1": name}`, or a list of names.
pub fn extract_formats(params: Option<&Value>) -> Vec<String> {
    let mut formats: Vec<String> = Vec::new();
    for entry in pcm_entries(params) {
        let names: Vec<&str> = match entry.get("format") {
            Some(Value::String(name)) => vec![name.as_str()],
            Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
            Some(Value::Object(obj)) => {
                let mut keyed: Vec<(&String, &str)> = obj
                    .iter()
                    .filter(|(key, _)| is_choice_key(key))
                    .filter_map(|(key, value)| value.as_str().map(|name| (key, name)))
                    .collect();
                // The default first, then the alternatives in their order.
                keyed.sort_by_key(|(key, _)| (key.as_str() != "default", (*key).clone()));
                keyed.into_iter().map(|(_, name)| name).collect()
            }
            _ => Vec::new(),
        };
        for name in names {
            if !formats.iter().any(|known| known == name) {
                formats.push(name.to_string());
            }
        }
    }
    formats
}

/// The channel count the first PCM entry that says one offers: the number, or the default of
/// a choice (its maximum, for a range without a default).
pub fn extract_channels(params: Option<&Value>) -> Option<u32> {
    let count = |v: &Value| v.as_u64().and_then(|n| u32::try_from(n).ok());
    pcm_entries(params)
        .filter_map(|entry| entry.get("channels"))
        .find_map(|channels| match channels {
            Value::Object(obj) => obj
                .get("default")
                .or_else(|| obj.get("max"))
                .and_then(count),
            other => count(other),
        })
        .filter(|n| *n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn params(formats: Value) -> Value {
        json!({ "EnumFormat": formats })
    }

    #[test]
    fn a_bare_integer_and_a_lone_default_are_one_discrete_rate() {
        let one = Some(SinkRates::discrete(&[96_000]));
        assert_eq!(rates_from_value(&json!(96000u64)), one);
        assert_eq!(rates_from_value(&json!({ "default": 96000 })), one);
    }

    #[test]
    fn a_range_a_choice_and_a_list_each_say_their_rates() {
        let range = params(
            json!([{"mediaSubtype": "raw", "rate": {"default": 48000, "min": 44100, "max": 768000}}]),
        );
        assert_eq!(
            extract_rates(Some(&range)),
            SinkRates::range(44_100, 768_000)
        );
        let choice = params(
            json!([{"mediaSubtype": "raw", "rate": {"default": 48000, "alt1": 44100, "alt2": 96000}}]),
        );
        assert_eq!(
            extract_rates(Some(&choice)),
            SinkRates::discrete(&[44_100, 48_000, 96_000])
        );
        let list = params(json!([{"mediaSubtype": "raw", "rate": [48000, 44100]}]));
        assert_eq!(
            extract_rates(Some(&list)),
            SinkRates::discrete(&[44_100, 48_000])
        );
    }

    #[test]
    fn several_raw_entries_merge_and_dsd_is_left_out() {
        let two = params(json!([
            {"mediaSubtype": "raw", "rate": 44100},
            {"mediaSubtype": "raw", "rate": 96000},
            {"mediaSubtype": "dsd", "rate": 3072000}
        ]));
        assert_eq!(
            extract_rates(Some(&two)),
            SinkRates::discrete(&[44_100, 96_000])
        );
    }

    #[test]
    fn an_entry_without_a_usable_rate_or_no_params_leaves_the_rates_unknown() {
        let none = params(json!([{"mediaSubtype": "raw", "format": "S16LE"}]));
        assert_eq!(extract_rates(Some(&none)), SinkRates::Unknown);
        assert_eq!(extract_rates(None), SinkRates::Unknown);
    }

    #[test]
    fn a_format_is_a_name_a_choice_or_a_list_and_each_is_listed_once() {
        let one = params(json!([{"mediaSubtype": "raw", "format": "S24LE"}]));
        assert_eq!(extract_formats(Some(&one)), ["S24LE"]);
        let choice = params(json!([
            {"mediaSubtype": "raw", "format": {"default": "S32LE", "alt1": "S24_32LE", "alt2": "S16LE"}},
            {"mediaSubtype": "raw", "format": ["S16LE", "F32LE"]},
            {"mediaSubtype": "dsd", "format": "DSD"}
        ]));
        assert_eq!(
            extract_formats(Some(&choice)),
            ["S32LE", "S24_32LE", "S16LE", "F32LE"]
        );
        assert!(extract_formats(None).is_empty());
    }

    #[test]
    fn the_current_rate_is_the_negotiated_format_and_not_what_is_possible() {
        let open = json!({
            "EnumFormat": [{"mediaSubtype": "raw", "rate": {"default": 48000, "min": 44100, "max": 96000}}],
            "Format": [{"mediaSubtype": "raw", "format": "S32LE", "rate": 44100, "channels": 2}]
        });
        assert_eq!(extract_current_rate(Some(&open)), Some(44_100));
        let closed = params(json!([{"mediaSubtype": "raw", "rate": 48000}]));
        assert_eq!(extract_current_rate(Some(&closed)), None);
        assert_eq!(extract_current_rate(None), None);
    }

    #[test]
    fn channels_are_a_number_or_the_default_of_a_choice() {
        let one = params(json!([{"mediaSubtype": "raw", "channels": 2}]));
        assert_eq!(extract_channels(Some(&one)), Some(2));
        let choice = params(
            json!([{"mediaSubtype": "raw", "channels": {"default": 2, "min": 1, "max": 8}}]),
        );
        assert_eq!(extract_channels(Some(&choice)), Some(2));
        let range = params(json!([{"mediaSubtype": "raw", "channels": {"min": 1, "max": 8}}]));
        assert_eq!(extract_channels(Some(&range)), Some(8));
        assert_eq!(extract_channels(None), None);
        let zero = params(json!([{"mediaSubtype": "raw", "channels": 0}]));
        assert_eq!(extract_channels(Some(&zero)), None);
    }
}
