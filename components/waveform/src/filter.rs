//! RBJ biquads (Audio EQ Cookbook), Butterworth Q, in f64.

use std::f64::consts::{FRAC_1_SQRT_2, TAU};

/// The cutoff is kept below this fraction of the sample rate, so that a filter stays stable
/// for rates too low for the crossover.
const MAX_CUTOFF_OF_RATE: f64 = 0.45;

#[derive(Debug, Clone, Copy)]
enum Kind {
    LowPass,
    HighPass,
}

/// One second-order section, direct form I, state starting at zero.
#[derive(Debug, Clone)]
pub(crate) struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl Biquad {
    pub(crate) fn low_pass(cutoff_hz: f64, rate_hz: f64) -> Self {
        Self::new(Kind::LowPass, cutoff_hz, rate_hz)
    }

    pub(crate) fn high_pass(cutoff_hz: f64, rate_hz: f64) -> Self {
        Self::new(Kind::HighPass, cutoff_hz, rate_hz)
    }

    fn new(kind: Kind, cutoff_hz: f64, rate_hz: f64) -> Self {
        let cutoff = cutoff_hz.min(rate_hz * MAX_CUTOFF_OF_RATE);
        let w0 = TAU * cutoff / rate_hz;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * FRAC_1_SQRT_2);
        let (b0, b1, b2) = match kind {
            Kind::LowPass => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0),
            Kind::HighPass => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0),
        };
        let a0 = 1.0 + alpha;
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    pub(crate) fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}
