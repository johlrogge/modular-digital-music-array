//! The small positioned reads the container readers ([`crate::tag_size`], [`crate::pcm_header`])
//! make of a stick file: a few bytes at an offset, never the audio.

use std::io::{Read, Seek, SeekFrom};

/// `n` bytes at `at`, or fewer at the end of the file.
pub fn read_at<F: Read + Seek>(file: &mut F, at: u64, n: usize) -> std::io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(at))?;
    let mut bytes = Vec::with_capacity(n);
    file.take(n as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Exactly `n` bytes at `at`; `None` when there are fewer or the file cannot be read.
pub fn read_exact_at<F: Read + Seek>(file: &mut F, at: u64, n: usize) -> Option<Vec<u8>> {
    read_at(file, at, n).ok().filter(|bytes| bytes.len() == n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn a_read_at_the_end_is_short_and_an_exact_read_of_it_is_none() {
        let mut file = Cursor::new(b"abcdef".to_vec());
        assert_eq!(read_at(&mut file, 4, 10).unwrap(), b"ef");
        assert_eq!(read_exact_at(&mut file, 4, 10), None);
        assert_eq!(read_exact_at(&mut file, 1, 3), Some(b"bcd".to_vec()));
        assert_eq!(read_exact_at(&mut file, 99, 1), None);
    }
}
