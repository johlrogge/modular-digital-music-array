//! The `.mdsp` file, the quantisation and the tiles (ADR-054 §1.3, §2.2, §4.6).

use std::sync::OnceLock;

use thiserror::Error;

use crate::{SampleRate, PER_SECOND};

use super::bands::{Band, BAND_COUNT};

/// Bytes per entry: the peak, then one code per band.
pub const ENTRY_BYTES: usize = 1 + BAND_COUNT;
/// Bytes before the entries.
pub const HEADER_BYTES: usize = 28;
/// The format version this code reads and writes.
pub const VERSION: u8 = 1;
/// Entries in a tile.
pub const TILE_ENTRIES: usize = 4096;
/// The coarsest level of [`Spectrum::tile`].
pub const MAX_LEVEL: u8 = 8;

const MAGIC: [u8; 4] = *b"MDSP";

/// A spectrum file that is not a version-1 file of the right length.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum DecodeError {
    #[error("a spectrum file is at least 28 bytes, this one has {len}")]
    Truncated { len: usize },
    #[error("not a spectrum file (bad magic)")]
    BadMagic,
    #[error("spectrum file version {0} is not supported (this reader reads version 1)")]
    UnsupportedVersion(u8),
    #[error("spectrum file {field} is {found}, this reader needs {expected}")]
    UnsupportedLayout {
        field: &'static str,
        found: u32,
        expected: u32,
    },
    #[error("spectrum file has a reserved header byte that is not 0")]
    ReservedNotZero,
    #[error("spectrum file declares a sample rate of 0")]
    ZeroSampleRate,
    #[error("spectrum file has {actual} bytes, its header says {expected}")]
    LengthMismatch { expected: u64, actual: u64 },
    #[error("spectrum file has {header} entries but {frames} frames at {rate} Hz make {expected}")]
    EntryCountMismatch {
        header: u32,
        frames: u64,
        rate: u32,
        expected: u128,
    },
}

/// A spectrum that cannot be written as a file.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum EncodeError {
    #[error("a spectrum of {0} entries does not fit the file format")]
    TooLong(usize),
}

#[derive(Debug, Error, PartialEq, Eq)]
#[error("level {0} is not one of 0 to 8")]
pub struct InvalidLevel(pub u8);

#[derive(Debug, Error, PartialEq, Eq)]
#[error("tile {tile} is past the end ({tiles} tiles at this level)")]
pub struct TileOutOfRange {
    pub tile: usize,
    pub tiles: usize,
}

/// A band's energy as it is stored: `dB = (code - 255) / 2`, 0.5 dB steps from -127 to 0 dBFS
/// (0 dB = the mean square of a full-scale square wave), code 0 = silence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EnergyCode(u8);

impl EnergyCode {
    pub const SILENCE: Self = Self(0);

    pub fn new(code: u8) -> Self {
        Self(code)
    }

    pub fn get(self) -> u8 {
        self.0
    }

    /// `clamp(round(2 * 10 log10(mean_square)) + 255, 0, 255)`; zero, negative and NaN are
    /// silence.
    pub fn from_energy(mean_square: f64) -> Self {
        if mean_square.is_nan() || mean_square <= 0.0 {
            return Self::SILENCE;
        }
        let code = (20.0 * mean_square.log10()).round() + 255.0;
        Self(code.clamp(0.0, 255.0) as u8)
    }

    /// The linear energy (mean square) the code stands for; 0 for silence.
    pub fn energy(self) -> f64 {
        energy_table()[usize::from(self.0)]
    }

    /// The level in dBFS, `None` for silence.
    pub fn db(self) -> Option<f64> {
        (self.0 > 0).then(|| (f64::from(self.0) - 255.0) / 2.0)
    }
}

/// The 256 energies a code can stand for.
fn energy_table() -> &'static [f64; 256] {
    static TABLE: OnceLock<[f64; 256]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = [0.0; 256];
        for (code, energy) in table.iter_mut().enumerate().skip(1) {
            *energy = 10f64.powf((code as f64 - 255.0) / 20.0);
        }
        table
    })
}

/// A coarser level of tiles: level `k` has `150 / 2^k` entries a second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Level(u8);

impl Level {
    pub fn new(level: u8) -> Result<Self, InvalidLevel> {
        if level <= MAX_LEVEL {
            Ok(Self(level))
        } else {
            Err(InvalidLevel(level))
        }
    }

    pub fn get(self) -> u8 {
        self.0
    }

    /// How many entries of level 0 make one entry of this level.
    pub fn group(self) -> usize {
        1usize << self.0
    }
}

/// What a header says, checked against the file's length: all a store needs to know a file is
/// a version-1 file without reading its entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpectrumInfo {
    pub rate: SampleRate,
    pub frames: u64,
    /// Entries, `ceil(frames * 150 / rate)`.
    pub entries: usize,
}

impl SpectrumInfo {
    /// Check a file from its first bytes (`head`, at least [`HEADER_BYTES`] of them when the
    /// file has that many) and its whole length, with the verdicts of [`Spectrum::decode`].
    pub fn from_file_head(head: &[u8], file_len: u64) -> Result<Self, DecodeError> {
        let header = head
            .get(..HEADER_BYTES)
            .ok_or(DecodeError::Truncated { len: head.len() })?;
        Self::parse_header(header, file_len)
    }

    fn parse(bytes: &[u8]) -> Result<Self, DecodeError> {
        Self::from_file_head(bytes, bytes.len() as u64)
    }

    fn parse_header(header: &[u8], file_len: u64) -> Result<Self, DecodeError> {
        if header[0..4] != MAGIC {
            return Err(DecodeError::BadMagic);
        }
        if header[4] != VERSION {
            return Err(DecodeError::UnsupportedVersion(header[4]));
        }
        let layout = |field, found: u32, expected: u32| {
            if found == expected {
                Ok(())
            } else {
                Err(DecodeError::UnsupportedLayout {
                    field,
                    found,
                    expected,
                })
            }
        };
        layout("band count", u32::from(header[5]), BAND_COUNT as u32)?;
        layout("entry size", u32::from(header[6]), ENTRY_BYTES as u32)?;
        if header[7] != 0 || header[10] != 0 || header[11] != 0 {
            return Err(DecodeError::ReservedNotZero);
        }
        let per_second = u16::from_le_bytes([header[8], header[9]]);
        layout("entries per second", u32::from(per_second), PER_SECOND)?;
        let rate_hz = u32::from_le_bytes([header[12], header[13], header[14], header[15]]);
        let rate = SampleRate::new(rate_hz).ok_or(DecodeError::ZeroSampleRate)?;
        let count = u32::from_le_bytes([header[16], header[17], header[18], header[19]]);
        let frames = u64::from_le_bytes([
            header[20], header[21], header[22], header[23], header[24], header[25], header[26],
            header[27],
        ]);
        let expected_len = HEADER_BYTES as u64 + ENTRY_BYTES as u64 * u64::from(count);
        if file_len != expected_len {
            return Err(DecodeError::LengthMismatch {
                expected: expected_len,
                actual: file_len,
            });
        }
        let expected_count =
            (u128::from(frames) * u128::from(PER_SECOND)).div_ceil(u128::from(rate_hz));
        if u128::from(count) != expected_count {
            return Err(DecodeError::EntryCountMismatch {
                header: count,
                frames,
                rate: rate_hz,
                expected: expected_count,
            });
        }
        Ok(Self {
            rate,
            frames,
            entries: count as usize,
        })
    }
}

/// A track's spectrum: `len()` entries of [`ENTRY_BYTES`] bytes, entry-major
/// (`peak, band[0..28]`), 150 entries a second.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spectrum {
    rate: SampleRate,
    frames: u64,
    entries: Vec<u8>,
}

impl Spectrum {
    /// A spectrum of `entries` (a multiple of [`ENTRY_BYTES`] bytes) for a track of `frames`
    /// frames at `rate`.
    pub(crate) fn from_parts(rate: SampleRate, frames: u64, entries: Vec<u8>) -> Self {
        debug_assert_eq!(entries.len() % ENTRY_BYTES, 0);
        Self {
            rate,
            frames,
            entries,
        }
    }

    pub fn sample_rate(&self) -> SampleRate {
        self.rate
    }

    /// Frames of the track (after gapless trim).
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Entries, `ceil(frames * 150 / rate)`.
    pub fn len(&self) -> usize {
        self.entries.len() / ENTRY_BYTES
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Entry `index` as stored: the peak, then the band codes.
    pub fn entry(&self, index: usize) -> Option<&[u8]> {
        self.entries
            .get(index * ENTRY_BYTES..(index + 1) * ENTRY_BYTES)
    }

    /// The peak of entry `index`, `round(clamp(peak, 0, 1) * 255)`.
    pub fn peak(&self, index: usize) -> Option<u8> {
        self.entry(index).map(|entry| entry[0])
    }

    /// The energy code of `band` in entry `index`.
    pub fn band(&self, index: usize, band: Band) -> Option<EnergyCode> {
        self.entry(index)
            .map(|entry| EnergyCode(entry[1 + band.index()]))
    }

    /// The whole file, header and entries.
    pub fn encode(&self) -> Result<Vec<u8>, EncodeError> {
        let count = u32::try_from(self.len()).map_err(|_| EncodeError::TooLong(self.len()))?;
        let mut out = Vec::with_capacity(HEADER_BYTES + self.entries.len());
        out.extend_from_slice(&MAGIC);
        out.push(VERSION);
        out.push(BAND_COUNT as u8);
        out.push(ENTRY_BYTES as u8);
        out.push(0); // reserved
        out.extend_from_slice(&(PER_SECOND as u16).to_le_bytes());
        out.extend_from_slice(&[0, 0]); // reserved
        out.extend_from_slice(&self.rate.get().to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&self.frames.to_le_bytes());
        debug_assert_eq!(out.len(), HEADER_BYTES);
        out.extend_from_slice(&self.entries);
        Ok(out)
    }

    /// Read a whole file. Anything that is not exactly a version-1 file of the right length
    /// is an error, and the caller treats the file as absent.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let SpectrumInfo { rate, frames, .. } = SpectrumInfo::parse(bytes)?;
        Ok(Self {
            rate,
            frames,
            entries: bytes[HEADER_BYTES..].to_vec(),
        })
    }

    /// [`Spectrum::decode`] for a file already in memory: the entries are not copied again.
    pub fn decode_owned(mut bytes: Vec<u8>) -> Result<Self, DecodeError> {
        let SpectrumInfo { rate, frames, .. } = SpectrumInfo::parse(&bytes)?;
        bytes.drain(..HEADER_BYTES);
        Ok(Self {
            rate,
            frames,
            entries: bytes,
        })
    }

    /// Entries at `level`: `ceil(len / 2^level)`.
    pub fn level_len(&self, level: Level) -> usize {
        self.len().div_ceil(level.group())
    }

    /// Tiles at `level`.
    pub fn tile_count(&self, level: Level) -> usize {
        self.level_len(level).div_ceil(TILE_ENTRIES)
    }

    /// Tile `tile` of `level`: up to [`TILE_ENTRIES`] entries of [`ENTRY_BYTES`] bytes,
    /// entry-major.
    ///
    /// An entry of level `k` covers `2^k` entries of level 0 (the last one fewer): its peak is
    /// the maximum of their peaks, and each band is the mean of their linear energies, encoded
    /// again. Always made from level 0, never from the level above, so levels do not
    /// accumulate rounding.
    pub fn tile(&self, level: Level, tile: usize) -> Result<Vec<u8>, TileOutOfRange> {
        let tiles = self.tile_count(level);
        if tile >= tiles {
            return Err(TileOutOfRange { tile, tiles });
        }
        let group = level.group();
        let first = tile * TILE_ENTRIES;
        let end = (first + TILE_ENTRIES).min(self.level_len(level));
        let mut out = Vec::with_capacity((end - first) * ENTRY_BYTES);
        for index in first..end {
            let start = index * group;
            let stop = (start + group).min(self.len());
            let mut peak = 0u8;
            let mut energy = [0.0f64; BAND_COUNT];
            for entry in (start..stop).filter_map(|source| self.entry(source)) {
                peak = peak.max(entry[0]);
                for (sum, code) in energy.iter_mut().zip(&entry[1..]) {
                    *sum += EnergyCode(*code).energy();
                }
            }
            let n = (stop - start) as f64;
            out.push(peak);
            out.extend(
                energy
                    .iter()
                    .map(|sum| EnergyCode::from_energy(sum / n).get()),
            );
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::rate;

    /// `len` entries; entry `i` has peak `i % 256` and band `b` code `(i + b) % 256`.
    fn counting(len: usize) -> Spectrum {
        let mut entries = Vec::new();
        for i in 0..len {
            entries.push((i % 256) as u8);
            entries.extend((0..BAND_COUNT).map(|b| ((i + b) % 256) as u8));
        }
        // A rate and frames that make exactly `len` entries: 150 frames per entry at 150 Hz.
        Spectrum::from_parts(rate(150), len as u64, entries)
    }

    #[test]
    fn every_code_survives_a_trip_through_energy() {
        for code in 0..=255u8 {
            let code = EnergyCode::new(code);
            assert_eq!(EnergyCode::from_energy(code.energy()), code);
        }
    }

    #[test]
    fn the_codes_are_half_decibel_steps_from_minus_127_to_0_dbfs() {
        assert_eq!(EnergyCode::from_energy(1.0).get(), 255);
        assert_eq!(EnergyCode::new(255).db(), Some(0.0));
        assert_eq!(EnergyCode::new(253).db(), Some(-1.0));
        assert_eq!(EnergyCode::new(1).db(), Some(-127.0));
        assert_eq!(EnergyCode::new(0).db(), None);
        // A full-scale sine has a mean square of 1/2: -3 dB, code 249.
        assert_eq!(EnergyCode::from_energy(0.5).get(), 249);
        // Louder than a square clamps, quieter than -127.5 dB is silence.
        assert_eq!(EnergyCode::from_energy(100.0).get(), 255);
        assert_eq!(EnergyCode::from_energy(1e-14).get(), 0);
        assert_eq!(EnergyCode::from_energy(0.0), EnergyCode::SILENCE);
        assert_eq!(EnergyCode::from_energy(-1.0), EnergyCode::SILENCE);
        assert_eq!(EnergyCode::from_energy(f64::NAN), EnergyCode::SILENCE);
        assert_eq!(EnergyCode::new(0).energy(), 0.0);
    }

    #[test]
    fn the_file_is_exactly_28_plus_29_per_entry() {
        for len in [0usize, 1, 7, 300] {
            let bytes = counting(len).encode().unwrap();
            assert_eq!(bytes.len(), 28 + 29 * len);
        }
    }

    #[test]
    fn the_header_has_the_documented_layout() {
        let spectrum = Spectrum::from_parts(rate(44_100), 44_100, vec![0; 150 * ENTRY_BYTES]);
        let bytes = spectrum.encode().unwrap();
        assert_eq!(&bytes[0..4], b"MDSP");
        assert_eq!(bytes[4], 1);
        assert_eq!(bytes[5], 28);
        assert_eq!(bytes[6], 29);
        assert_eq!(u16::from_le_bytes([bytes[8], bytes[9]]), 150);
        let rate_hz = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
        assert_eq!(rate_hz, 44_100);
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 150);
        assert_eq!(
            u64::from_le_bytes(bytes[20..28].try_into().unwrap()),
            44_100
        );
        assert_eq!([bytes[7], bytes[10], bytes[11]], [0, 0, 0]);
    }

    #[test]
    fn a_file_reads_back_as_written() {
        let spectrum = counting(300);
        let bytes = spectrum.encode().unwrap();
        assert_eq!(Spectrum::decode(&bytes), Ok(spectrum.clone()));
        assert_eq!(Spectrum::decode_owned(bytes), Ok(spectrum));
    }

    fn valid() -> Vec<u8> {
        counting(10).encode().unwrap()
    }

    #[test]
    fn a_malformed_header_is_a_typed_error() {
        let patched = |at: usize, value: u8| {
            let mut bytes = valid();
            bytes[at] = value;
            Spectrum::decode(&bytes)
        };
        assert_eq!(patched(0, b'X'), Err(DecodeError::BadMagic));
        assert_eq!(patched(4, 2), Err(DecodeError::UnsupportedVersion(2)));
        assert!(matches!(
            patched(5, 29),
            Err(DecodeError::UnsupportedLayout {
                field: "band count",
                ..
            })
        ));
        assert!(matches!(
            patched(6, 30),
            Err(DecodeError::UnsupportedLayout {
                field: "entry size",
                ..
            })
        ));
        assert!(matches!(
            patched(8, 75),
            Err(DecodeError::UnsupportedLayout {
                field: "entries per second",
                ..
            })
        ));
        let mut zero_rate = valid();
        zero_rate[12..16].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            Spectrum::decode(&zero_rate),
            Err(DecodeError::ZeroSampleRate)
        );
    }

    #[test]
    fn a_reserved_header_byte_that_is_not_zero_is_rejected() {
        let refused: Vec<[bool; 2]> = [7, 10, 11]
            .iter()
            .map(|at| {
                let mut bytes = valid();
                bytes[*at] = 1;
                let borrowed = Spectrum::decode(&bytes) == Err(DecodeError::ReservedNotZero);
                let owned = Spectrum::decode_owned(bytes) == Err(DecodeError::ReservedNotZero);
                [borrowed, owned]
            })
            .collect();
        assert_eq!(refused, vec![[true, true]; 3]);
    }

    #[test]
    fn a_header_and_the_file_length_are_enough_to_check_a_file() {
        let bytes = counting(10).encode().unwrap();
        let info = SpectrumInfo::from_file_head(&bytes[..HEADER_BYTES], bytes.len() as u64);
        assert_eq!(
            info,
            Ok(SpectrumInfo {
                rate: rate(150),
                frames: 10,
                entries: 10
            })
        );
        // The same verdicts as a whole-file decode.
        assert_eq!(
            SpectrumInfo::from_file_head(&bytes[..HEADER_BYTES], bytes.len() as u64 - 1),
            Err(DecodeError::LengthMismatch {
                expected: bytes.len() as u64,
                actual: bytes.len() as u64 - 1
            })
        );
        assert_eq!(
            SpectrumInfo::from_file_head(&bytes[..10], 10),
            Err(DecodeError::Truncated { len: 10 })
        );
        assert_eq!(
            SpectrumInfo::from_file_head(&[], 0),
            Err(DecodeError::Truncated { len: 0 })
        );
        let mut bad = bytes.clone();
        bad[0] = b'X';
        assert_eq!(
            SpectrumInfo::from_file_head(&bad[..HEADER_BYTES], bad.len() as u64),
            Err(DecodeError::BadMagic)
        );
    }

    #[test]
    fn a_spectrum_reports_what_it_was_made_from() {
        let spectrum = counting(7);
        assert_eq!(spectrum.sample_rate(), rate(150));
        assert_eq!(spectrum.frames(), 7);
        assert_eq!(spectrum.len(), 7);
        assert!(!spectrum.is_empty());
        assert!(counting(0).is_empty());
        assert_eq!(spectrum.peak(3), Some(3));
        assert_eq!(spectrum.peak(7), None);
        assert_eq!(spectrum.entry(7), None);
        let band = Band::new(2).unwrap();
        assert_eq!(spectrum.band(3, band), Some(EnergyCode::new(5)));
        assert_eq!(spectrum.band(7, band), None);
    }

    #[test]
    fn a_file_of_the_wrong_length_is_rejected() {
        let bytes = valid();
        let mut longer = bytes.clone();
        longer.push(0);
        assert!(matches!(
            Spectrum::decode(&longer),
            Err(DecodeError::LengthMismatch { .. })
        ));
        assert!(matches!(
            Spectrum::decode(&bytes[..bytes.len() - 1]),
            Err(DecodeError::LengthMismatch { .. })
        ));
        assert_eq!(
            Spectrum::decode(&bytes[..10]),
            Err(DecodeError::Truncated { len: 10 })
        );
        assert_eq!(
            Spectrum::decode(&[]),
            Err(DecodeError::Truncated { len: 0 })
        );
    }

    #[test]
    fn an_entry_count_that_does_not_fit_the_frames_is_rejected() {
        let mut bytes = valid();
        // 10 entries at 150 Hz need 10 frames; claim 1000.
        bytes[20..28].copy_from_slice(&1000u64.to_le_bytes());
        assert!(matches!(
            Spectrum::decode(&bytes),
            Err(DecodeError::EntryCountMismatch { .. })
        ));
        // Frames that would overflow 64 bits times 150 are still an error, not a panic.
        bytes[20..28].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(matches!(
            Spectrum::decode(&bytes),
            Err(DecodeError::EntryCountMismatch { .. })
        ));
    }

    #[test]
    fn no_prefix_or_corruption_of_a_file_panics() {
        let bytes = valid();
        for end in 0..bytes.len() {
            assert!(Spectrum::decode(&bytes[..end]).is_err(), "{end}");
        }
        for at in 0..HEADER_BYTES {
            let mut corrupt = bytes.clone();
            corrupt[at] ^= 0xff;
            let _ = Spectrum::decode(&corrupt);
            let _ = Spectrum::decode_owned(corrupt);
        }
    }

    #[test]
    fn levels_beyond_8_are_refused() {
        assert!(Level::new(8).is_ok());
        assert_eq!(Level::new(9), Err(InvalidLevel(9)));
        assert_eq!(Level::new(3).unwrap().group(), 8);
        assert_eq!(Level::new(3).unwrap().get(), 3);
        assert_eq!(Level::new(0).unwrap().group(), 1);
    }

    fn level(k: u8) -> Level {
        Level::new(k).unwrap()
    }

    #[test]
    fn level_0_is_the_entries_themselves_in_tiles_of_4096() {
        let spectrum = counting(5000);
        assert_eq!(spectrum.tile_count(level(0)), 2);
        let first = spectrum.tile(level(0), 0).unwrap();
        assert_eq!(first.len(), TILE_ENTRIES * ENTRY_BYTES);
        assert_eq!(&first[..], &spectrum.entries[..TILE_ENTRIES * ENTRY_BYTES]);
        let second = spectrum.tile(level(0), 1).unwrap();
        assert_eq!(second.len(), (5000 - TILE_ENTRIES) * ENTRY_BYTES);
        assert_eq!(&second[..], &spectrum.entries[TILE_ENTRIES * ENTRY_BYTES..]);
    }

    #[test]
    fn a_tile_past_the_end_is_an_error() {
        let spectrum = counting(5000);
        assert_eq!(
            spectrum.tile(level(0), 2),
            Err(TileOutOfRange { tile: 2, tiles: 2 })
        );
        assert_eq!(
            spectrum.tile(level(1), 1),
            Err(TileOutOfRange { tile: 1, tiles: 1 })
        );
        // An empty spectrum has no tiles at all.
        assert!(counting(0).tile(level(0), 0).is_err());
    }

    #[test]
    fn a_coarser_level_has_half_the_entries_per_step_rounded_up() {
        let spectrum = counting(5000);
        assert_eq!(spectrum.level_len(level(1)), 2500);
        assert_eq!(spectrum.level_len(level(2)), 1250);
        assert_eq!(counting(5001).level_len(level(1)), 2501);
        assert_eq!(spectrum.level_len(level(8)), 20);
        assert_eq!(spectrum.tile_count(level(1)), 1);
        let tile = spectrum.tile(level(1), 0).unwrap();
        assert_eq!(tile.len(), 2500 * ENTRY_BYTES);
    }

    #[test]
    fn a_level_takes_the_peak_maximum_and_the_mean_of_the_energies() {
        // Two entries: peaks 10 and 200; band 0 at -10 dB (code 235) and -20 dB (code 215),
        // band 1 silent then -3 dB.
        let mut entries = vec![0u8; 2 * ENTRY_BYTES];
        entries[0] = 10;
        entries[1] = 235;
        entries[ENTRY_BYTES] = 200;
        entries[ENTRY_BYTES + 1] = 215;
        entries[ENTRY_BYTES + 2] = 249;
        let spectrum = Spectrum::from_parts(rate(150), 2, entries);
        let tile = spectrum.tile(level(1), 0).unwrap();
        assert_eq!(tile.len(), ENTRY_BYTES);
        assert_eq!(tile[0], 200);
        // mean(0.1, 0.01) = 0.055 -> -12.6 dB -> round(-25.19) = -25 -> code 230.
        assert_eq!(tile[1], 230);
        // mean(0, 0.501) = 0.2506 -> -6.01 dB -> code 243.
        assert_eq!(tile[2], 243);
    }

    #[test]
    fn the_last_group_is_the_mean_of_what_exists_not_diluted_by_zeros() {
        // Three entries, all band 0 at -10 dB: level 1 has two entries, both -10 dB.
        let mut entries = vec![0u8; 3 * ENTRY_BYTES];
        for i in 0..3 {
            entries[i * ENTRY_BYTES + 1] = 235;
        }
        let spectrum = Spectrum::from_parts(rate(150), 3, entries);
        let tile = spectrum.tile(level(1), 0).unwrap();
        assert_eq!(tile.len(), 2 * ENTRY_BYTES);
        assert_eq!(tile[1], 235);
        assert_eq!(tile[ENTRY_BYTES + 1], 235);
    }

    #[test]
    fn levels_roll_up_consistently() {
        // Constant energy, rising peaks: every level shows the same energy, the peak of the
        // last entry of each group.
        let len = 1000usize;
        let mut entries = Vec::new();
        for i in 0..len {
            entries.push((i / 4) as u8);
            entries.extend([200u8; BAND_COUNT]);
        }
        let spectrum = Spectrum::from_parts(rate(150), len as u64, entries);
        for k in 0..=MAX_LEVEL {
            let tile = spectrum.tile(level(k), 0).unwrap();
            let group = 1usize << k;
            assert_eq!(tile.len(), len.div_ceil(group) * ENTRY_BYTES, "level {k}");
            for (j, entry) in tile.chunks(ENTRY_BYTES).enumerate() {
                let last = ((j + 1) * group).min(len) - 1;
                assert_eq!(entry[0], (last / 4) as u8, "level {k} entry {j}");
                assert!(entry[1..].iter().all(|code| *code == 200), "level {k}");
            }
        }
    }

    #[test]
    fn a_level_above_is_the_level_below_rolled_up_within_a_quantisation_step() {
        let spectrum = counting(4096);
        let one = spectrum.tile(level(1), 0).unwrap();
        let two = spectrum.tile(level(2), 0).unwrap();
        for (j, entry) in two.chunks(ENTRY_BYTES).enumerate() {
            let lower = &one[2 * j * ENTRY_BYTES..(2 * j + 2) * ENTRY_BYTES];
            assert_eq!(entry[0], lower[0].max(lower[ENTRY_BYTES]));
            for b in 1..ENTRY_BYTES {
                let (a, c) = (lower[b], lower[ENTRY_BYTES + b]);
                let mean = (EnergyCode(a).energy() + EnergyCode(c).energy()) / 2.0;
                let want = EnergyCode::from_energy(mean).get();
                assert!(entry[b].abs_diff(want) <= 1, "{j} {b}");
            }
        }
    }
}
