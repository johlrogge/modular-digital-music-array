//! The two filter banks (ADR-054 §1.2): the plain bank, every band at the full rate, which is
//! the oracle; and the multirate bank, each octave's bands at that octave's decimated rate.
//!
//! Both turn frames into, per band, the mean of `y^2` over every sample of every channel in a
//! window. The caller closes a window when its entry is complete.

use crate::filter::{self, Cascade};
use crate::{Channels, SampleRate};

use super::bands::{Band, Plan, BAND_COUNT};

/// Which bank computes the spectrum. Not a runtime choice of the format: version 1 files all
/// come from one bank (`V1_BANK`); the other is the oracle of the parity tests and the timing.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BankKind {
    /// Every band's filters run at the full rate. The reference the multirate bank is held to.
    Plain,
    /// Each octave's bands run at that octave's decimated rate (down to rate/16).
    Multirate,
}

/// A bank, by kind.
pub(crate) enum Bank {
    Plain(PlainBank),
    Multirate(MultirateBank),
}

impl Bank {
    pub(crate) fn new(kind: BankKind, channels: Channels, rate: SampleRate) -> Self {
        match kind {
            BankKind::Plain => Self::Plain(PlainBank::new(channels, rate)),
            BankKind::Multirate => Self::Multirate(MultirateBank::new(channels, rate)),
        }
    }

    /// One frame, one sample per channel.
    pub(crate) fn push_frame(&mut self, frame: &[f32]) {
        match self {
            Self::Plain(bank) => bank.push_frame(frame),
            Self::Multirate(bank) => bank.push_frame(frame),
        }
    }

    /// The mean energy of each band since the last call (0 where nothing was seen), and start
    /// the next window.
    pub(crate) fn close_window(&mut self) -> [f32; BAND_COUNT] {
        let mut out = [0.0; BAND_COUNT];
        match self {
            Self::Plain(bank) => take_all(&mut bank.runners, &mut out),
            Self::Multirate(bank) => {
                for stage in &mut bank.stages {
                    take_all(&mut stage.runners, &mut out);
                }
            }
        }
        out
    }
}

fn take_all(runners: &mut [BandRunner], out: &mut [f32; BAND_COUNT]) {
    for runner in runners {
        out[runner.band] = runner.take();
    }
}

/// A sample as the filters see it: a non-finite one is silence, so it cannot poison the state.
fn sanitise(sample: f32) -> f64 {
    if sample.is_finite() {
        f64::from(sample)
    } else {
        0.0
    }
}

/// One band's filters (one cascade per channel) and its energy so far in this window.
struct BandRunner {
    band: usize,
    sections: Vec<Cascade>,
    sum_sq: f64,
    count: u64,
}

impl BandRunner {
    /// `None` for a silent band. The filter is designed at `rate_hz`, the rate of the samples
    /// it will see.
    fn new(band: Band, plan: Plan, rate_hz: f64, channels: usize) -> Option<Self> {
        let prototype = match plan {
            Plan::Silent => return None,
            Plan::LowPass { cutoff_hz } => filter::low_pass_4(cutoff_hz, rate_hz),
            Plan::BandPass { low_hz, high_hz } => filter::band_pass_4(low_hz, high_hz, rate_hz),
            Plan::HighPass { cutoff_hz } => filter::high_pass_4(cutoff_hz, rate_hz),
        };
        Some(Self {
            band: band.index(),
            sections: vec![prototype; channels],
            sum_sq: 0.0,
            count: 0,
        })
    }

    fn process(&mut self, channel: usize, x: f64) {
        let y = self.sections[channel].process(x);
        self.sum_sq += y * y;
        self.count += 1;
    }

    /// The mean of `y^2` since the last call, 0 for none.
    fn take(&mut self) -> f32 {
        let mean = if self.count == 0 {
            0.0
        } else {
            self.sum_sq / self.count as f64
        };
        self.sum_sq = 0.0;
        self.count = 0;
        mean as f32
    }
}

/// Every band at the full rate.
pub(crate) struct PlainBank {
    runners: Vec<BandRunner>,
}

impl PlainBank {
    fn new(channels: Channels, rate: SampleRate) -> Self {
        let rate_hz = f64::from(rate.get());
        Self {
            runners: Band::all()
                .filter_map(|band| BandRunner::new(band, band.plan(rate), rate_hz, channels.get()))
                .collect(),
        }
    }

    fn push_frame(&mut self, frame: &[f32]) {
        for (channel, sample) in frame.iter().enumerate() {
            let x = sanitise(*sample);
            for runner in &mut self.runners {
                runner.process(channel, x);
            }
        }
    }
}

/// The highest stage: the rate is divided by `2^4`.
const MAX_STAGE: usize = 4;

/// A band's stage in the table (its octave); the rate may force a lower one.
fn nominal_stage(band: Band) -> usize {
    match band.index() {
        // 5 kHz and up
        22.. => 0,
        // 2.5 to 4 kHz
        19..=21 => 1,
        // 1.25 to 2 kHz
        16..=18 => 2,
        // 630 Hz to 1 kHz
        13..=15 => 3,
        // 500 Hz and below
        _ => MAX_STAGE,
    }
}

/// A band's filter must pass nothing above this fraction of its stage's rate, so the bilinear
/// warping and the anti-alias filter leave it alone.
const MAX_OF_STAGE_RATE: f64 = 0.2;

/// The anti-alias low-pass in front of a stage: where, as a fraction of the stage's rate.
const ANTI_ALIAS_OF_STAGE_RATE: f64 = 0.2;

struct Stage {
    /// The anti-alias filter (one cascade per channel) in front of the next stage; `None` for
    /// the last.
    anti_alias: Option<Vec<Cascade>>,
    runners: Vec<BandRunner>,
    /// Whether the next sample is dropped by the decimation.
    skip_next: bool,
}

/// Each octave's bands at that octave's decimated rate.
///
/// Stage `k` sees every `2^k`-th frame (the first, then every other one) of the signal after
/// `k` anti-alias filters; a sample is counted in the window of the frame it is taken from.
/// The anti-alias filters' delay (about 31 frames in all) is not compensated.
pub(crate) struct MultirateBank {
    channels: usize,
    stages: Vec<Stage>,
    scratch: Vec<f64>,
}

impl MultirateBank {
    fn new(channels: Channels, rate: SampleRate) -> Self {
        let channels = channels.get();
        let rate_hz = f64::from(rate.get());
        let stage_rate = |stage: usize| rate_hz / f64::from(1u32 << stage);
        let mut by_stage: Vec<Vec<BandRunner>> = (0..=MAX_STAGE).map(|_| Vec::new()).collect();
        for band in Band::all() {
            let plan = band.plan(rate);
            let stage = match plan.top_hz() {
                // A high-pass has no top: it runs at the full rate.
                None => 0,
                Some(top) => {
                    let mut stage = nominal_stage(band);
                    while stage > 0 && top > MAX_OF_STAGE_RATE * stage_rate(stage) {
                        stage -= 1;
                    }
                    stage
                }
            };
            if let Some(runner) = BandRunner::new(band, plan, stage_rate(stage), channels) {
                by_stage[stage].push(runner);
            }
        }
        // Stages past the last one with bands are not needed.
        let used = by_stage
            .iter()
            .rposition(|runners| !runners.is_empty())
            .map_or(0, |last| last + 1);
        by_stage.truncate(used);
        let last = by_stage.len().saturating_sub(1);
        let stages = by_stage
            .into_iter()
            .enumerate()
            .map(|(index, runners)| Stage {
                anti_alias: (index < last).then(|| {
                    let cutoff = ANTI_ALIAS_OF_STAGE_RATE * stage_rate(index);
                    vec![filter::low_pass_4(cutoff, stage_rate(index)); channels]
                }),
                runners,
                skip_next: false,
            })
            .collect();
        Self {
            channels,
            stages,
            scratch: vec![0.0; channels],
        }
    }

    fn push_frame(&mut self, frame: &[f32]) {
        for (slot, sample) in self.scratch.iter_mut().zip(frame) {
            *slot = sanitise(*sample);
        }
        let channels = self.channels;
        for stage in &mut self.stages {
            for runner in &mut stage.runners {
                for channel in 0..channels {
                    runner.process(channel, self.scratch[channel]);
                }
            }
            let Some(anti_alias) = &mut stage.anti_alias else {
                break;
            };
            for (slot, cascade) in self.scratch.iter_mut().zip(anti_alias.iter_mut()) {
                *slot = cascade.process(*slot);
            }
            let skip = stage.skip_next;
            stage.skip_next = !skip;
            if skip {
                break;
            }
        }
    }
}
