//! The time the two spectrum banks take for a six-minute 44.1 kHz stereo track (seeded pink
//! noise), to decide the multirate gate of ADR-054 §1.2: v1 ships the multirate bank unless
//! the plain bank takes at most 2 s on a Pi 5.
//!
//! The banks run in turn, so a thermal or background drift hits both alike. For each the
//! minimum and the median of the runs are printed.
//!
//! On this machine:
//!
//! `cargo polylith cargo --profile production run --release -p waveform --example spectrum_timing`
//!
//! For the Pi 5 (cross-built with the project's zigbuild setup, never plain `cargo` against the
//! root manifest):
//!
//! `just spectrum-timing-cross`
//!
//! then copy `target/aarch64-unknown-linux-gnu/release/examples/spectrum_timing` to the Pi and
//! run it there. An optional argument is the number of runs per bank (default 5, at least 5).

use std::time::Instant;

use waveform::signals::pink;
use waveform::spectrum::{BankKind, SpectrumBuilder};
use waveform::{Channels, SampleRate};

const RATE_HZ: u32 = 44_100;
const CHUNK_SECONDS: usize = 10;
const CHUNKS: usize = 36;
const MIN_RUNS: usize = 5;
/// The ADR's threshold for the plain bank (seconds).
const PLAIN_THRESHOLD_S: f64 = 2.0;

/// Seconds for one six-minute track through `kind`, and the entries it made.
fn run(kind: BankKind, chunk: &[f32], channels: Channels, rate: SampleRate) -> (f64, usize) {
    let started = Instant::now();
    let mut builder = SpectrumBuilder::with_bank(channels, rate, kind);
    for _ in 0..CHUNKS {
        builder.push(chunk);
    }
    let entries = builder.finish().len();
    (started.elapsed().as_secs_f64(), entries)
}

fn min_and_median(mut seconds: Vec<f64>) -> (f64, f64) {
    seconds.sort_by(f64::total_cmp);
    (seconds[0], seconds[seconds.len() / 2])
}

fn main() {
    let runs = std::env::args()
        .nth(1)
        .and_then(|arg| arg.parse().ok())
        .map_or(MIN_RUNS, |n: usize| n.max(MIN_RUNS));
    let channels = Channels::new(2).expect("two channels");
    let rate = SampleRate::new(RATE_HZ).expect("a rate");
    let seconds = CHUNK_SECONDS as f64;
    let (left, right) = (pink(seconds, RATE_HZ, 11), pink(seconds, RATE_HZ, 12));
    let chunk: Vec<f32> = left
        .iter()
        .zip(&right)
        .flat_map(|(l, r)| [*l, *r])
        .collect();
    println!("6 min, {RATE_HZ} Hz, stereo, seeded pink noise; {runs} runs per bank, alternating");

    let (mut plain, mut multirate) = (Vec::new(), Vec::new());
    let mut entries = 0;
    for _ in 0..runs {
        let (seconds, count) = run(BankKind::Plain, &chunk, channels, rate);
        plain.push(seconds);
        entries = count;
        let (seconds, _) = run(BankKind::Multirate, &chunk, channels, rate);
        multirate.push(seconds);
    }

    let (plain_min, plain_median) = min_and_median(plain);
    let (multi_min, multi_median) = min_and_median(multirate);
    println!("entries per track: {entries}");
    println!("plain:     min {plain_min:.2} s, median {plain_median:.2} s");
    println!("multirate: min {multi_min:.2} s, median {multi_median:.2} s");
    println!(
        "plain / multirate: {:.2} (min), {:.2} (median)",
        plain_min / multi_min,
        plain_median / multi_median
    );
    println!("the ADR's threshold for the plain bank is {PLAIN_THRESHOLD_S:.1} s");
}
