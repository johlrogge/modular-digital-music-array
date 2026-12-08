//! How a speed and the progress of a copy are written, once, for the CLI and the console alike.

use crate::duration::{duration_text, Precision};
use crate::ByteSize;

/// A speed, as a size a second: `9 MB/s`.
pub fn rate_text(bytes_per_second: f64) -> String {
    format!("{}/s", ByteSize::new(bytes_per_second as u64))
}

/// `1.2 GB / 45.6 GB  85 MB/s  ~7m12s left`: how far the bytes are, and how fast. With no speed
/// yet (zero) only how far.
pub fn bytes_progress_text(done: u64, total: u64, bytes_per_second: f64) -> String {
    let mut text = format!("{} / {}", ByteSize::new(done), ByteSize::new(total));
    if bytes_per_second > 0.0 {
        text.push_str(&format!("  {}", rate_text(bytes_per_second)));
        let left = total.saturating_sub(done);
        if left > 0 {
            let seconds = (left as f64 / bytes_per_second).ceil() as u64;
            text.push_str(&format!(
                "  ~{} left",
                duration_text(seconds, Precision::Minutes)
            ));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_speed_is_a_size_a_second() {
        assert_eq!(rate_text(9_800_000.0), "9 MB/s");
        assert_eq!(rate_text(1_500_000_000.0), "1.5 GB/s");
    }

    #[test]
    fn progress_says_how_far_and_with_a_speed_how_fast_and_how_long_is_left() {
        assert_eq!(bytes_progress_text(0, 3_000_000, 0.0), "0 bytes / 3 MB");
        assert_eq!(
            bytes_progress_text(1_200_000_000, 45_600_000_000, 100_000_000.0),
            "1.2 GB / 45.6 GB  100 MB/s  ~7m24s left"
        );
        // nothing left: no time left said
        assert_eq!(
            bytes_progress_text(3_000_000, 3_000_000, 1_000_000.0),
            "3 MB / 3 MB  1 MB/s"
        );
    }
}
