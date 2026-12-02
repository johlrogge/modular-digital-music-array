//! The takes on a recorder's card: what each file says about itself, and when it was recorded.
//!
//! **Time.** A file's modification time is when the recorder stopped writing it, as a reading of
//! the recorder's wall clock (see [`crate::time`]). Nothing here converts it to an instant.

use crate::chains::{group_chains, Chain};
use crate::profile::{ChainRules, RecorderProfile, TakeName};
use crate::riff::{parse_wav, StreamFormat, WavInfo};
use crate::time::RecorderTime;
use chrono::Duration;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io;
use std::path::Path;

/// One take on a card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardFile {
    pub name: TakeName,
    pub format: StreamFormat,
    /// The size of the audio, from the `data` chunk header.
    pub data_size: u64,
    /// The size of the whole file.
    pub file_len: u64,
    /// When the file was last written, by the recorder's clock. The end of the recording
    /// unless `edited`.
    pub modified: RecorderTime,
    /// The file has chunks after its audio: something wrote to it after the recorder did, so
    /// `modified` is not when the recording ended.
    pub edited: bool,
}

impl CardFile {
    /// A file with `wav`'s header, last written at `modified`.
    pub fn new(name: TakeName, wav: &WavInfo, modified: RecorderTime) -> Self {
        Self {
            name,
            format: wav.format,
            data_size: wav.data_size,
            file_len: wav.file_len,
            modified,
            edited: !wav.trailing_chunks.is_empty(),
        }
    }

    /// How long the audio plays.
    pub fn duration(&self) -> Duration {
        let nanos = u128::from(self.data_size) * 1_000_000_000
            / u128::from(self.format.bytes_per_second().max(1));
        Duration::nanoseconds(i64::try_from(nanos).unwrap_or(i64::MAX))
    }

    /// When the recording ended, if the modification time says: not for an edited file.
    pub fn ended(&self) -> Option<RecorderTime> {
        (!self.edited).then_some(self.modified)
    }

    /// When the recording started, if the modification time says: the end less the duration.
    pub fn started(&self) -> Option<RecorderTime> {
        self.ended()
            .and_then(|ended| ended.checked_sub(self.duration()))
    }

    /// Whether the recorder split the take here, so the next file continues it.
    pub fn is_full(&self, rules: &ChainRules) -> bool {
        self.data_size >= rules.split_data_size
    }
}

/// A file in the audio directory that could not be described.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unreadable {
    pub name: String,
    pub cause: String,
}

/// The takes found on a card, and the files that look like takes but could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CardScan {
    pub files: Vec<CardFile>,
    pub unreadable: Vec<Unreadable>,
}

/// Describe the takes in the audio directory under `root`, a mounted card. Read-only, and only
/// the chunk headers of each file are read. Dot entries, subdirectories, other kinds of file and
/// names that are not the recorder's take names are skipped: a card also holds
/// `.Spotlight-V100/`, `.fseventsd/`, `UTILITY/` and `dr-1.sys`, none of it music.
pub fn scan_card(root: &Path, profile: RecorderProfile) -> io::Result<CardScan> {
    let entries = match fs::read_dir(root.join(profile.audio_dir())) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(CardScan::default()),
        Err(e) => return Err(e),
    };
    let mut scan = CardScan::default();
    for entry in entries {
        let entry = entry?;
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let Some(name) = profile.parse_take_name(&file_name) else {
            continue;
        };
        let metadata = entry.metadata()?;
        if !metadata.is_file() {
            continue;
        }
        match describe(&entry.path(), name, &metadata) {
            Ok(file) => scan.files.push(file),
            Err(cause) => scan.unreadable.push(Unreadable {
                name: file_name,
                cause,
            }),
        }
    }
    scan.files.sort_by_key(|file| file.name);
    scan.unreadable.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(scan)
}

fn describe(path: &Path, name: TakeName, metadata: &fs::Metadata) -> Result<CardFile, String> {
    let wav =
        parse_wav(&mut File::open(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let modified = metadata
        .modified()
        .ok()
        .and_then(RecorderTime::from_system_time)
        .ok_or("no usable modification time")?;
    Ok(CardFile::new(name, &wav, modified))
}

/// Everything read-only listing says about a card: its takes, joined into recordings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardListing {
    pub profile: RecorderProfile,
    pub chains: Vec<Chain>,
    pub unreadable: Vec<Unreadable>,
}

/// Scan the card under `root` and group its takes into chains.
pub fn list_card(root: &Path, profile: RecorderProfile) -> io::Result<CardListing> {
    let CardScan { files, unreadable } = scan_card(root, profile)?;
    Ok(CardListing {
        profile,
        chains: group_chains(&profile.rules(), &files),
        unreadable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::riff::testing::take;
    use crate::riff::testing::DR40X_FORMAT as FORMAT;
    use crate::riff::ChunkId;
    use chrono::NaiveDateTime;
    use pretty_assertions::assert_eq;
    use std::time::{Duration as StdDuration, UNIX_EPOCH};

    fn write_wav(path: &Path, audio: usize, extra: &[(&[u8; 4], Vec<u8>)], modified_secs: u64) {
        let mut wav = take(FORMAT, audio);
        for (id, data) in extra {
            wav = wav.trailing_chunk(id, data);
        }
        fs::write(path, wav.build()).unwrap();
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(UNIX_EPOCH + StdDuration::from_secs(modified_secs))
            .unwrap();
    }

    /// 2026-03-15 00:13:44, as the card stores it (wall clock read as UTC).
    const MIDNIGHT_TAKE_MTIME: u64 = 1_773_533_624;

    fn reading(text: &str) -> RecorderTime {
        RecorderTime::new(NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S").unwrap())
    }

    /// A card with a real-looking root: the recorder's other entries are there and must be left.
    fn card() -> tempfile::TempDir {
        let card = tempfile::tempdir().unwrap();
        let root = card.path();
        for dir in [
            ".Spotlight-V100",
            ".fseventsd",
            "UTILITY",
            "MUSIC",
            "MUSIC/.hidden",
        ] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        fs::write(root.join("dr-1.sys"), vec![0u8; 2360]).unwrap();
        card
    }

    fn wav(data_size: u64, file_len: u64, trailing: Vec<ChunkId>) -> WavInfo {
        WavInfo {
            format: FORMAT,
            data_size,
            trailing_chunks: trailing,
            file_len,
        }
    }

    #[test]
    fn a_take_started_before_midnight_is_dated_by_its_name_and_started_by_its_end() {
        // 260314_0099.wav: file-name date 14 March, modified 00:13:44 on the 15th, 3726.396 s
        // long. It started at 23:11:37.6 on the 14th: the name carries the start date.
        let name = RecorderProfile::Dr40x
            .parse_take_name("260314_0099.wav")
            .unwrap();
        let file = CardFile::new(
            name,
            &wav(2_146_404_096, 2_146_404_140, vec![]),
            reading("2026-03-15 00:13:44"),
        );
        assert_eq!(file.duration(), Duration::milliseconds(3_726_396));
        let started = file.started().unwrap();
        assert_eq!(started.date(), name.date);
        assert_eq!(
            started.naive().format("%H:%M:%S%.3f").to_string(),
            "23:11:37.604"
        );
    }

    #[test]
    fn an_edited_file_says_neither_when_it_ended_nor_when_it_started() {
        let name = RecorderProfile::Dr40x
            .parse_take_name("260309_0094.wav")
            .unwrap();
        let file = CardFile::new(
            name,
            &wav(576_000, 600_000, vec![ChunkId::new(*b"cue ")]),
            reading("2026-03-11 22:23:24"),
        );
        assert!(file.edited);
        assert_eq!((file.ended(), file.started()), (None, None));
        assert_eq!(file.duration(), Duration::seconds(1));
    }

    #[test]
    fn a_file_is_full_at_the_split_size_of_the_audio_not_of_the_file() {
        let name = RecorderProfile::Dr40x
            .parse_take_name("260309_0094.wav")
            .unwrap();
        let at = reading("2026-03-09 00:00:00");
        let profile = RecorderProfile::Dr40x.rules();
        let full = CardFile::new(name, &wav(2_146_404_096, 2_146_404_140, vec![]), at);
        // Same audio, bigger file: what the cue chunk did to 260309_0094.wav.
        let cued = CardFile::new(
            name,
            &wav(2_146_404_096, 2_146_408_520, vec![ChunkId::new(*b"cue ")]),
            at,
        );
        let short = CardFile::new(name, &wav(2_146_404_095, 2_146_404_139, vec![]), at);
        assert!(full.is_full(&profile) && cued.is_full(&profile));
        assert!(!short.is_full(&profile));
    }

    #[test]
    fn fullness_follows_the_rules_it_is_given() {
        let name = RecorderProfile::Dr40x
            .parse_take_name("260309_0094.wav")
            .unwrap();
        let file = CardFile::new(
            name,
            &wav(28_800, 28_844, vec![]),
            reading("2026-03-09 00:00:00"),
        );
        let small = ChainRules {
            split_data_size: 28_800,
            ..RecorderProfile::Dr40x.rules()
        };
        assert!(file.is_full(&small));
        assert!(!file.is_full(&RecorderProfile::Dr40x.rules()));
    }

    #[test]
    fn a_scan_reads_the_takes_and_skips_everything_else_on_the_card() {
        let card = card();
        let music = card.path().join("MUSIC");
        write_wav(
            &music.join("260314_0099.wav"),
            576,
            &[],
            MIDNIGHT_TAKE_MTIME,
        );
        write_wav(
            &music.join("260314_0098.wav"),
            576,
            &[],
            MIDNIGHT_TAKE_MTIME - 3726,
        );
        write_wav(
            &music.join(".260314_0100.wav"),
            576,
            &[],
            MIDNIGHT_TAKE_MTIME,
        );
        fs::write(music.join("notes.txt"), "x").unwrap();
        fs::write(music.join("260314_0101.mp3"), "x").unwrap();
        fs::create_dir(music.join("260314_0102.wav")).unwrap();
        fs::write(music.join(".hidden").join("260314_0103.wav"), "x").unwrap();
        fs::write(music.join("260314_0104.wav"), "not a wav").unwrap();

        let scan = scan_card(card.path(), RecorderProfile::Dr40x).unwrap();
        let names: Vec<_> = scan.files.iter().map(|f| f.name.file_name()).collect();
        assert_eq!(names, ["260314_0098.wav", "260314_0099.wav"]);
        assert_eq!(
            scan.unreadable,
            [Unreadable {
                name: "260314_0104.wav".into(),
                cause: "not a RIFF file".into()
            }]
        );
        let last = &scan.files[1];
        assert_eq!(last.data_size, 576);
        assert_eq!(last.file_len, 44 + 576);
        assert_eq!(last.modified, reading("2026-03-15 00:13:44"));
        assert!(!last.edited);
    }

    #[test]
    fn a_scan_marks_a_file_with_a_trailing_cue_chunk_as_edited() {
        let card = card();
        write_wav(
            &card.path().join("MUSIC/260309_0094.wav"),
            576,
            &[(b"cue ", vec![0u8; 28])],
            MIDNIGHT_TAKE_MTIME,
        );
        let scan = scan_card(card.path(), RecorderProfile::Dr40x).unwrap();
        assert_eq!(scan.files.len(), 1);
        assert!(scan.files[0].edited);
        assert_eq!(scan.files[0].data_size, 576);
    }

    #[test]
    fn a_card_without_the_audio_directory_has_no_takes() {
        let bare = tempfile::tempdir().unwrap();
        assert_eq!(
            scan_card(bare.path(), RecorderProfile::Dr40x).unwrap(),
            CardScan::default()
        );
    }

    #[test]
    fn a_listing_is_the_scan_grouped_into_chains() {
        let card = card();
        let music = card.path().join("MUSIC");
        write_wav(
            &music.join("260314_0098.wav"),
            576,
            &[],
            MIDNIGHT_TAKE_MTIME,
        );
        write_wav(
            &music.join("260320_0106.wav"),
            576,
            &[],
            MIDNIGHT_TAKE_MTIME + 86_400 * 6,
        );
        let listing = list_card(card.path(), RecorderProfile::Dr40x).unwrap();
        assert_eq!(listing.profile, RecorderProfile::Dr40x);
        assert_eq!(listing.chains.len(), 2);
        assert!(listing.unreadable.is_empty());
    }
}
