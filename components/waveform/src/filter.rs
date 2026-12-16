//! RBJ biquads (Audio EQ Cookbook), Butterworth Q, in f64.
//!
//! Also the 4th-order Butterworth filters of the spectrum bank (ADR-054 §1.2): each is two
//! RBJ sections.

use std::f64::consts::{FRAC_1_SQRT_2, PI, TAU};

/// The cutoff is kept below this fraction of the sample rate, so that a filter stays stable
/// for rates too low for the crossover.
pub(crate) const MAX_CUTOFF_OF_RATE: f64 = 0.45;

/// `cutoff_hz` as radians per sample at `rate_hz`, capped at [`MAX_CUTOFF_OF_RATE`].
fn capped_w0(cutoff_hz: f64, rate_hz: f64) -> f64 {
    TAU * cutoff_hz.min(rate_hz * MAX_CUTOFF_OF_RATE) / rate_hz
}

/// The Q of the two sections of a 4th-order Butterworth low-pass or high-pass:
/// `1 / (2 sin(pi/8))` and `1 / (2 sin(3pi/8))`.
const BUTTERWORTH4_Q: [f64; 2] = [0.541_196_100_146_197, 1.306_562_964_876_376_6];

#[derive(Debug, Clone, Copy)]
enum Kind {
    Low,
    High,
    /// The cookbook's constant 0 dB peak gain band-pass.
    Band,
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
        Self::new(Kind::Low, cutoff_hz, rate_hz)
    }

    pub(crate) fn high_pass(cutoff_hz: f64, rate_hz: f64) -> Self {
        Self::new(Kind::High, cutoff_hz, rate_hz)
    }

    fn new(kind: Kind, cutoff_hz: f64, rate_hz: f64) -> Self {
        Self::rbj(kind, capped_w0(cutoff_hz, rate_hz), FRAC_1_SQRT_2)
    }

    /// The cookbook section of `kind` at `w0` radians per sample and quality `q`.
    fn rbj(kind: Kind, w0: f64, q: f64) -> Self {
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let (b0, b1, b2) = match kind {
            Kind::Low => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0),
            Kind::High => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0),
            Kind::Band => (alpha, 0.0, -alpha),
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

    /// The gain `|H|` at `w` radians per sample.
    pub(crate) fn magnitude(&self, w: f64) -> f64 {
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        let num_re = self.b0 + self.b1 * c1 + self.b2 * c2;
        let num_im = -(self.b1 * s1 + self.b2 * s2);
        let den_re = 1.0 + self.a1 * c1 + self.a2 * c2;
        let den_im = -(self.a1 * s1 + self.a2 * s2);
        ((num_re * num_re + num_im * num_im) / (den_re * den_re + den_im * den_im)).sqrt()
    }

    fn scaled(mut self, gain: f64) -> Self {
        self.b0 *= gain;
        self.b1 *= gain;
        self.b2 *= gain;
        self
    }
}

/// Two sections in series: a 4th-order filter.
#[derive(Debug, Clone)]
pub(crate) struct Cascade([Biquad; 2]);

impl Cascade {
    pub(crate) fn process(&mut self, x: f64) -> f64 {
        let [first, second] = &mut self.0;
        second.process(first.process(x))
    }

    /// The gain `|H|` at `w` radians per sample.
    pub(crate) fn magnitude(&self, w: f64) -> f64 {
        self.0[0].magnitude(w) * self.0[1].magnitude(w)
    }
}

/// A 4th-order Butterworth low-pass. The cutoff is capped at [`MAX_CUTOFF_OF_RATE`].
pub(crate) fn low_pass_4(cutoff_hz: f64, rate_hz: f64) -> Cascade {
    let w0 = capped_w0(cutoff_hz, rate_hz);
    Cascade(BUTTERWORTH4_Q.map(|q| Biquad::rbj(Kind::Low, w0, q)))
}

/// A 4th-order Butterworth high-pass. The cutoff is capped at [`MAX_CUTOFF_OF_RATE`].
pub(crate) fn high_pass_4(cutoff_hz: f64, rate_hz: f64) -> Cascade {
    let w0 = capped_w0(cutoff_hz, rate_hz);
    Cascade(BUTTERWORTH4_Q.map(|q| Biquad::rbj(Kind::High, w0, q)))
}

/// A 4th-order Butterworth band-pass with its -3 dB edges at `low_hz` and `high_hz`, 0 dB at
/// their geometric mean.
///
/// Designed from the 2nd-order Butterworth low-pass prototype by the low-pass to band-pass
/// transform at the pre-warped edges, which gives two pole pairs; each pair is one cookbook
/// band-pass section (frequency and Q of the pair), and the product is scaled to 0 dB at the
/// centre. The caller keeps `low_hz < high_hz <= MAX_CUTOFF_OF_RATE * rate_hz` (the band plan
/// does the capping).
pub(crate) fn band_pass_4(low_hz: f64, high_hz: f64, rate_hz: f64) -> Cascade {
    debug_assert!(low_hz < high_hz && high_hz <= rate_hz * MAX_CUTOFF_OF_RATE);
    let warp = |hz: f64| 2.0 * rate_hz * (PI * hz / rate_hz).tan();
    let (w1, w2) = (warp(low_hz), warp(high_hz));
    let centre = (w1 * w2).sqrt();
    let width = w2 - w1;
    // s^2 - p*width*s + centre^2 = 0, for the prototype pole p = (-1 + j) / sqrt 2.
    let p = Complex::new(-FRAC_1_SQRT_2, FRAC_1_SQRT_2).scale(width);
    let disc = p
        .mul(p)
        .sub(Complex::new(4.0 * centre * centre, 0.0))
        .sqrt();
    let roots = [p.add(disc).scale(0.5), p.sub(disc).scale(0.5)];
    let sections = roots.map(|pole| {
        let omega = pole.abs();
        let q = omega / (-2.0 * pole.re);
        let w0 = 2.0 * (omega / (2.0 * rate_hz)).atan();
        Biquad::rbj(Kind::Band, w0, q)
    });
    let digital_centre = 2.0 * (centre / (2.0 * rate_hz)).atan();
    let unscaled = Cascade(sections);
    let gain = 1.0 / unscaled.magnitude(digital_centre);
    let Cascade([first, second]) = unscaled;
    Cascade([first.scaled(gain), second])
}

/// Just enough complex arithmetic for the band-pass design.
#[derive(Debug, Clone, Copy)]
struct Complex {
    re: f64,
    im: f64,
}

impl Complex {
    fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }

    fn add(self, o: Self) -> Self {
        Self::new(self.re + o.re, self.im + o.im)
    }

    fn sub(self, o: Self) -> Self {
        Self::new(self.re - o.re, self.im - o.im)
    }

    fn mul(self, o: Self) -> Self {
        Self::new(
            self.re * o.re - self.im * o.im,
            self.re * o.im + self.im * o.re,
        )
    }

    fn scale(self, k: f64) -> Self {
        Self::new(self.re * k, self.im * k)
    }

    fn abs(self) -> f64 {
        self.re.hypot(self.im)
    }

    /// The principal square root.
    fn sqrt(self) -> Self {
        let r = self.abs();
        let re = ((r + self.re) / 2.0).sqrt();
        let im = ((r - self.re) / 2.0).sqrt();
        Self::new(re, if self.im < 0.0 { -im } else { im })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(gain: f64) -> f64 {
        20.0 * gain.log10()
    }

    fn cascade_db(cascade: &Cascade, hz: f64, rate: f64) -> f64 {
        db(cascade.magnitude(TAU * hz / rate))
    }

    #[test]
    fn a_cascade_runs_its_sections_in_series() {
        let mut cascade = low_pass_4(1000.0, 44_100.0);
        // The steady gain at 100 Hz, measured on the signal, is the magnitude.
        let w = TAU * 100.0 / 44_100.0;
        let peak = (0..44_100)
            .map(|n| cascade.process((w * f64::from(n)).sin()))
            .skip(22_050)
            .fold(0.0, f64::max);
        assert!((peak - cascade.magnitude(w)).abs() < 1e-3, "{peak}");
    }

    #[test]
    fn a_cutoff_above_the_cap_is_capped() {
        let capped = low_pass_4(30_000.0, 44_100.0);
        let at_cap = low_pass_4(0.45 * 44_100.0, 44_100.0);
        let w = TAU * 5_000.0 / 44_100.0;
        assert_eq!(capped.magnitude(w), at_cap.magnitude(w));
    }

    #[test]
    fn the_band_pass_is_3_db_down_at_its_edges_and_0_db_in_the_middle() {
        for (lo, hi, rate) in [
            (56.2, 70.8, 44_100.0),
            (891.0, 1122.0, 44_100.0),
            (14_100.0, 17_800.0, 44_100.0),
            (891.0, 1122.0, 96_000.0),
            (178.0, 224.0, 5_512.5),
        ] {
            let bp = band_pass_4(lo, hi, rate);
            assert!(
                (cascade_db(&bp, lo, rate) + 3.01).abs() < 0.05,
                "{lo} {rate}"
            );
            assert!(
                (cascade_db(&bp, hi, rate) + 3.01).abs() < 0.05,
                "{hi} {rate}"
            );
            let mid = (lo * hi).sqrt();
            assert!(cascade_db(&bp, mid, rate).abs() < 0.05, "{mid} {rate}");
        }
    }

    #[test]
    fn the_band_pass_falls_steeply_outside_its_band() {
        let bp = band_pass_4(891.0, 1122.0, 44_100.0);
        assert!(cascade_db(&bp, 500.0, 44_100.0) < -20.0);
        assert!(cascade_db(&bp, 2000.0, 44_100.0) < -20.0);
    }

    #[test]
    fn the_4th_order_low_and_high_pass_are_3_db_down_at_the_cutoff() {
        let (lp, hp) = (low_pass_4(1000.0, 44_100.0), high_pass_4(1000.0, 44_100.0));
        assert!((cascade_db(&lp, 1000.0, 44_100.0) + 3.01).abs() < 0.05);
        assert!((cascade_db(&hp, 1000.0, 44_100.0) + 3.01).abs() < 0.05);
        assert!(cascade_db(&lp, 100.0, 44_100.0).abs() < 0.01);
        assert!(cascade_db(&hp, 10_000.0, 44_100.0).abs() < 0.1);
        // 24 dB per octave.
        assert!(cascade_db(&lp, 2000.0, 44_100.0) < -22.0);
    }
}
