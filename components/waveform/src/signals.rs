//! Generated test signals, shared by the unit tests and the timing example. Seeded, so every
//! run sees the same samples.

/// A xorshift generator with a fixed seed: white noise in -1..1.
pub struct White(u64);

impl White {
    /// `seed` must not be 0 (xorshift would stay at 0).
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    pub fn next_sample(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0
    }
}

/// Pink noise (Paul Kellet's refined filter on seeded white noise), about 0.25 RMS.
pub fn pink(seconds: f64, rate_hz: u32, seed: u64) -> Vec<f32> {
    let mut white = White::new(seed);
    let mut b = [0.0f64; 7];
    (0..(f64::from(rate_hz) * seconds) as usize)
        .map(|_| {
            let w = white.next_sample();
            b[0] = 0.99886 * b[0] + w * 0.0555179;
            b[1] = 0.99332 * b[1] + w * 0.0750759;
            b[2] = 0.96900 * b[2] + w * 0.1538520;
            b[3] = 0.86650 * b[3] + w * 0.3104856;
            b[4] = 0.55000 * b[4] + w * 0.5329522;
            b[5] = -0.7616 * b[5] - w * 0.0168980;
            let out = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
            b[6] = w * 0.115926;
            (out * 0.06) as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_seed_gives_the_same_noise_and_another_gives_another() {
        assert_eq!(pink(0.1, 44_100, 3), pink(0.1, 44_100, 3));
        assert_ne!(pink(0.1, 44_100, 3), pink(0.1, 44_100, 4));
        assert_eq!(pink(0.1, 44_100, 3).len(), 4410);
    }

    #[test]
    fn white_noise_stays_in_range() {
        let mut white = White::new(0);
        assert!((0..10_000)
            .map(|_| white.next_sample())
            .all(|v| (-1.0..1.0).contains(&v)));
    }
}
