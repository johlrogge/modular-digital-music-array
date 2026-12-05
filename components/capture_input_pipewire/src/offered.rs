//! What a source offers, in the words of the capture protocol: the inputs of the node.

use capture_protocol::{InputInfo, InputName, Offered, SampleFormat};
use pipewire_dump::{parse_sources, AudioSource, DumpError, SinkRates};

/// The rates a source with a continuous range is taken to offer: the standard ones within it.
const STANDARD_RATES: [u32; 9] = [
    32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000,
];

/// Channels assumed of a source that does not say.
const DEFAULT_CHANNELS: u16 = 2;

/// The sample format SPA names `name`. Float, big-endian and everything unknown are not
/// recorded, but are still told apart from the integer formats.
pub fn sample_format(name: &str) -> SampleFormat {
    match name {
        "S16LE" => SampleFormat::S16Le,
        // SPA's S24 is three bytes; S24_32 is 24 bits in the low three of four.
        "S24LE" => SampleFormat::S24Le,
        "S24_32LE" => SampleFormat::S24In32Le,
        "S32LE" => SampleFormat::S32Le,
        "F32LE" => SampleFormat::F32Le,
        _ => SampleFormat::Other,
    }
}

/// The rates offered, each once, lowest first.
pub fn offered_rates(rates: &SinkRates) -> Vec<u32> {
    match rates {
        SinkRates::Unknown => Vec::new(),
        SinkRates::Discrete(set) => set.iter().map(|rate| rate.get()).collect(),
        SinkRates::Range { min, max } => STANDARD_RATES
            .into_iter()
            .filter(|rate| (min.get()..=max.get()).contains(rate))
            .collect(),
    }
}

/// The input a source is, if its name is one.
pub fn input_info(source: &AudioSource) -> Option<InputInfo> {
    let name = InputName::new(source.node.name.as_str()).ok()?;
    let description = if source.node.description.trim().is_empty() {
        source.node.name.clone()
    } else {
        source.node.description.clone()
    };
    let mut formats: Vec<SampleFormat> = Vec::new();
    for format in source.formats.iter().map(|name| sample_format(name)) {
        if !formats.contains(&format) {
            formats.push(format);
        }
    }
    Some(InputInfo {
        name,
        description,
        channels: source
            .channels
            .and_then(|n| u16::try_from(n).ok())
            .unwrap_or(DEFAULT_CHANNELS),
        offered: Offered {
            rates: offered_rates(&source.rates),
            formats,
        },
    })
}

/// The sources of a dump, with what each offers.
pub fn sources_of(json: &str) -> Result<Vec<AudioSource>, DumpError> {
    parse_sources(json)
}

/// The inputs of a dump.
pub fn inputs_of(json: &str) -> Result<Vec<InputInfo>, DumpError> {
    Ok(sources_of(json)?.iter().filter_map(input_info).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_protocol::SampleBits;
    use capture_session::{choose_format, Chosen};
    use pretty_assertions::assert_eq;
    use std::num::NonZeroU32;

    const GRAPH: &str = include_str!("../tests/fixtures/graph-tascam-fosi-virtual.json");
    const TASCAM: &str = "alsa_input.usb-TEAC_Corporation_TASCAM_DR_Series-00.analog-stereo";

    fn input(name: &str) -> InputInfo {
        inputs_of(GRAPH)
            .unwrap()
            .into_iter()
            .find(|input| input.name.as_str() == name)
            .unwrap_or_else(|| panic!("no input {name}"))
    }

    #[test]
    fn the_inputs_are_the_sources_and_not_the_sinks() {
        let names: Vec<String> = inputs_of(GRAPH)
            .unwrap()
            .iter()
            .map(|input| input.name.to_string())
            .collect();
        assert_eq!(names, [TASCAM, "mdma_test_source", "float_only"]);
    }

    #[test]
    fn the_dr40x_offers_stereo_48k_in_three_byte_24_bit() {
        let tascam = input(TASCAM);
        assert_eq!(tascam.description, "TASCAM DR-40X");
        assert_eq!(tascam.channels, 2);
        assert_eq!(
            tascam.offered,
            Offered {
                rates: vec![48_000],
                formats: vec![SampleFormat::S24Le],
            }
        );
    }

    #[test]
    fn the_dr40x_records_at_48k_24_bit_and_nothing_else() {
        let offered = input(TASCAM).offered;
        assert_eq!(
            choose_format(&offered, None, None).unwrap(),
            Chosen {
                rate: 48_000,
                sample: SampleFormat::S24Le
            }
        );
        let ask = |rate: u32, bits: Option<SampleBits>| {
            choose_format(&offered, NonZeroU32::new(rate), bits)
        };
        assert!(ask(48_000, Some(SampleBits::B24)).is_ok());
        assert!(ask(96_000, None).is_err());
        assert!(ask(44_100, None).is_err());
        assert!(ask(48_000, Some(SampleBits::B16)).is_err());
        assert!(ask(48_000, Some(SampleBits::B32)).is_err());
    }

    #[test]
    fn a_virtual_source_with_a_range_offers_the_standard_rates_in_it_and_defaults_to_96k() {
        let source = input("mdma_test_source");
        assert_eq!(
            source.offered.rates,
            [32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000]
        );
        assert_eq!(
            source.offered.formats,
            [
                SampleFormat::S32Le,
                SampleFormat::S24In32Le,
                SampleFormat::S16Le
            ]
        );
        assert_eq!(
            choose_format(&source.offered, None, None).unwrap(),
            Chosen {
                rate: 96_000,
                sample: SampleFormat::S32Le
            }
        );
        // 24 bits comes as 24 in 32, repacked when written.
        assert_eq!(
            choose_format(
                &source.offered,
                NonZeroU32::new(44_100),
                Some(SampleBits::B24)
            )
            .unwrap()
            .sample,
            SampleFormat::S24In32Le
        );
    }

    #[test]
    fn a_float_only_source_cannot_be_recorded() {
        let offered = input("float_only").offered;
        assert_eq!(offered.formats, [SampleFormat::F32Le]);
        assert!(choose_format(&offered, None, None).is_err());
    }

    #[test]
    fn spa_names_map_to_the_formats_the_recorder_knows() {
        assert_eq!(sample_format("S16LE"), SampleFormat::S16Le);
        assert_eq!(sample_format("S24LE"), SampleFormat::S24Le);
        assert_eq!(sample_format("S24_32LE"), SampleFormat::S24In32Le);
        assert_eq!(sample_format("S32LE"), SampleFormat::S32Le);
        assert_eq!(sample_format("F32LE"), SampleFormat::F32Le);
        assert_eq!(sample_format("S24BE"), SampleFormat::Other);
        assert_eq!(sample_format("S24_3LE"), SampleFormat::Other);
    }

    #[test]
    fn a_source_that_says_nothing_offers_nothing_and_is_taken_as_stereo() {
        let json = r#"[{"id": 5, "info": {"props": {"media.class": "Audio/Source", "node.name": "bare"}}}]"#;
        let inputs = inputs_of(json).unwrap();
        assert_eq!(inputs[0].channels, 2);
        assert_eq!(inputs[0].description, "bare");
        assert!(inputs[0].offered.rates.is_empty());
        assert!(inputs[0].offered.formats.is_empty());
        assert!(choose_format(&inputs[0].offered, None, None).is_err());
    }
}
