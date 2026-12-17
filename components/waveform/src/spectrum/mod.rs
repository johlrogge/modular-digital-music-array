//! The fine spectrum of a track (ADR-054): 150 entries a second, each the peak and the energy
//! of 28 third-octave bands, stored as a `.mdsp` file and served in tiles.
//!
//! Pure: samples in, numbers and bytes out. No file I/O and no decoder.
//!
//! - The entries are the envelope's windows and count ([`crate::window_start`],
//!   [`crate::entry_count`]).
//! - `peak` is the largest `|x|` over every sample of every channel of the window, as
//!   `round(clamp(peak, 0, 1) * 255)`. (The envelope's peak is of the mono mean; this is not.)
//! - Each band is the energy (mean of `y^2` over every sample of every channel) of that
//!   channel filtered by the band's filter, as an [`EnergyCode`]. Channels are filtered on
//!   their own, not mixed.
//! - Each band's plane is shifted earlier by [`Band::shift_entries`] to undo the filter's group
//!   delay; the filters are run past the end of the track so the last entries are complete.
//! - Samples that are not finite are taken as silence.

mod bands;
mod bank;
mod format;

#[cfg(test)]
mod tests;

pub use bands::{max_shift_entries, Band, BAND_COUNT, NOMINAL_HZ, SHIFT_ENTRIES};
#[doc(hidden)]
pub use bank::BankKind;
pub use format::{
    DecodeError, EncodeError, EnergyCode, InvalidLevel, Level, Spectrum, TileOutOfRange,
    ENTRY_BYTES, HEADER_BYTES, MAX_LEVEL, TILE_ENTRIES, VERSION,
};

use crate::{entry_count, window_start, Channels, Interleaved, SampleRate, WindowClock};
use bank::Bank;

/// The bank that makes version 1 files.
///
/// The multirate bank, which is cheaper: on a Pi 5 the plain bank took 2.34 times as long
/// (`cargo run --example spectrum_timing`; decided in ADR-054 §1.2). The plain bank stays as
/// the test oracle and in the timing.
const V1_BANK: BankKind = BankKind::Multirate;

/// The spectrum of interleaved `samples` (a trailing partial frame is ignored).
pub fn spectrum(samples: &[f32], channels: Channels, rate: SampleRate) -> Spectrum {
    let mut builder = SpectrumBuilder::new(channels, rate);
    builder.push(samples);
    builder.finish()
}

/// Builds a [`Spectrum`] from chunks of interleaved samples, so a whole track need not be in
/// memory. A chunk may end in the middle of a frame.
pub struct SpectrumBuilder {
    input: Interleaved,
    rate: SampleRate,
    bank: Bank,
    /// Silence of one frame, for running the filters past the end.
    silence: Vec<f32>,
    /// Frames fed so far (real ones).
    frames: u64,
    /// Frames fed to the bank, real or silent: the position the windows are cut at.
    fed: u64,
    /// The largest `|sample|` of the open window.
    open_peak: f32,
    clock: WindowClock,
    /// The finished entries: a window's peak when it closes, and each band's code once the
    /// window that holds it (after the band's shift) closes.
    entries: Vec<u8>,
    /// Set once the track's own windows are closed: later windows only complete earlier entries.
    run_out: bool,
}

impl SpectrumBuilder {
    pub fn new(channels: Channels, rate: SampleRate) -> Self {
        Self::with_bank(channels, rate, V1_BANK)
    }

    /// A builder with a chosen bank. For the parity tests and the timing: a file written with
    /// a bank other than the one [`SpectrumBuilder::new`] uses is not a version 1 file.
    #[doc(hidden)]
    pub fn with_bank(channels: Channels, rate: SampleRate, kind: BankKind) -> Self {
        Self {
            input: Interleaved::new(channels),
            rate,
            bank: Bank::new(kind, channels, rate),
            silence: vec![0.0; channels.get()],
            frames: 0,
            fed: 0,
            open_peak: 0.0,
            clock: WindowClock::new(rate),
            entries: Vec::new(),
            run_out: false,
        }
    }

    /// Feed the next interleaved samples.
    pub fn push(&mut self, samples: &[f32]) {
        // The input holds the partial frame while `self` takes the whole ones.
        let mut input = std::mem::take(&mut self.input);
        input.push(samples, |frame| self.real_frame(frame));
        self.input = input;
    }

    /// Frames fed so far.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    fn real_frame(&mut self, frame: &[f32]) {
        self.cut_windows();
        for sample in frame.iter().filter(|s| s.is_finite()) {
            self.open_peak = self.open_peak.max(sample.abs());
        }
        self.bank.push_frame(frame);
        self.frames += 1;
        self.fed += 1;
    }

    fn silent_frame(&mut self) {
        self.cut_windows();
        self.bank.push_frame(&self.silence);
        self.fed += 1;
    }

    /// Close the windows that end at or before the next frame (more than one only when the
    /// rate is below 150 Hz, when a window can be empty).
    fn cut_windows(&mut self) {
        while self.clock.due(self.fed) {
            self.close();
        }
    }

    /// Close the open window: its peak starts an entry (while the track lasts), and each
    /// band's energy completes the entry its shift points back to, if there is one.
    fn close(&mut self) {
        let window = self.clock.closed();
        if !self.run_out {
            self.entries.push(peak_code(self.open_peak));
            self.entries.resize(self.entries.len() + BAND_COUNT, 0);
        }
        self.open_peak = 0.0;
        for (band, energy) in Band::all().zip(self.bank.close_window()) {
            let Some(index) = window.checked_sub(band.shift_entries()) else {
                continue;
            };
            let at = index * ENTRY_BYTES + 1 + band.index();
            if let Some(code) = self.entries.get_mut(at) {
                *code = EnergyCode::from_energy(f64::from(energy)).get();
            }
        }
        self.clock.advance();
    }

    pub fn finish(mut self) -> Spectrum {
        let count = entry_count(self.frames, self.rate);
        if count == 0 {
            return Spectrum::from_parts(self.rate, self.frames, Vec::new());
        }
        // The last real window holds the last frames; close it before any silence is mixed in.
        while self.clock.closed() < count {
            self.close();
        }
        self.run_out = true;
        // Run the filters on through silence: first to the end of the last window (their
        // ringing there belongs to no entry), then for as many windows as the shifts reach.
        let boundary = window_start(count as u64, self.rate);
        while self.fed < boundary {
            self.silent_frame();
        }
        self.bank.close_window();
        let wanted = count + max_shift_entries();
        while self.clock.closed() < wanted {
            self.silent_frame();
        }
        Spectrum::from_parts(self.rate, self.frames, self.entries)
    }
}

/// `round(clamp(peak, 0, 1) * 255)`.
fn peak_code(peak: f32) -> u8 {
    (peak.clamp(0.0, 1.0) * 255.0).round() as u8
}
