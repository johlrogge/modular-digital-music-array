//! `PUT /api/inbox/files/<rel>`: put one audio file into the inbox (ADR-046 §5).
//!
//! The console is a pure file sink here: it states no source, writer or facts (the client
//! ingests afterwards, ADR-020). The body streams to the hidden `<dir>/.<name>.part` and is
//! hashed as it arrives, so it is never held in memory. Only a body whose length and SHA-256 are
//! the ones the client declared, and that is audio the library takes, is made the file `<rel>`;
//! nothing is ever overwritten.
//!
//! - `<rel>` is an `InboxPath` (400), with the name of an audio file (415);
//! - `Content-Length` is required (411); `X-Content-Sha256`, when sent, is 64 lowercase hex digits
//!   (400) and the body must have it (422). A browser cannot hash a whole 600 MB file, so it
//!   sends none; the node hashes what arrives either way;
//! - a `.zip` is streamed the same way, then each audio entry is streamed on from the archive
//!   into `<folders>/<zip name without .zip>/<file name>` (flat, as the CLI's report names them:
//!   `inbox_utils::zip_folder_name`), by the one rule of a file: a `.part`, hashed as it is
//!   written, checked to be audio, placed without overwriting (see below). What is no audio, or a
//!   dot-file (`__MACOSX/._x.flac`), is passed by. At most what the volume has free beyond the
//!   reserve is unpacked (507; more than the archive limits 413), a ZIP that is none or holds no
//!   audio is 415, and whatever fails removes every file this request made. The answer is `{path:
//!   <the folder>, files: [<inbox paths>]}`: 201 if any file is new, else 200. A body that is a
//!   ZIP under an audio name, or the other way, is 415;
//! - a file over [`UPLOAD_MAX_BYTES`] is 413, one that would leave under [`inbox_utils::FREE_RESERVE_BYTES`]
//!   free on the music volume is 507; both before a byte is read;
//! - a second PUT of a path while one is in flight is 409;
//! - a body that gives no byte for [`UPLOAD_IDLE`] is 408, and gives back its claim and `.part`;
//! - a refused request's body is read and thrown away (network only) before the answer, so a
//!   client still sending reads the status and not a broken connection;
//! - folders are walked one by one below the canonical inbox: a link that leads out of it is 400
//!   and nothing is made behind it; the `.part` is made new (a link in its place is removed, the
//!   file is created exclusively);
//! - a body of another length is 400, of another hash 422 `{detail: {expected, actual}}`, and
//!   one that is no audio 415. Whatever the failure (a dropped connection too), the `.part` is
//!   removed;
//! - 201 `{path}` for a new file; 200 `{path}` when that name already holds the same bytes (a
//!   retry); a different file under that name gets the next free name (`a_1.flac`) and 201 names
//!   it.
//!
//! Every refusal has the console's one error body (`api::refusal`) and never a 200.

use super::refusal::error_response_with_status;
use crate::AppState;
use axum::{
    body::Body,
    extract::{rejection::PathRejection, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Json, Response},
};
use futures::StreamExt;
use library_ipc_client::{CanonicalHash, ContentHash, InboxPath};
use sha2::{Digest, Sha256};
use source_protocol::RefusalKind;
use std::collections::HashSet;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

pub use inbox_utils::{UPLOAD_ROUTE, UPLOAD_SHA256_HEADER as SHA256_HEADER};

/// How long a body may give no byte before the upload is given up (408): the claim is freed
/// and the `.part` removed, so a client that vanished (wifi gone, laptop shut) holds nothing.
pub const UPLOAD_IDLE: Duration = Duration::from_secs(60);

/// The most bytes of a refused request's body that are read and thrown away (see [`drain`]).
const DRAIN_CAP: u64 = 16 * 1024 * 1024;

/// Why a file was not put into the inbox.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PutRefusal {
    #[error("not an inbox path: {0}")]
    BadPath(String),
    #[error("the name is not that of an audio file the library takes")]
    NotAudioName,
    #[error("Content-Length is required")]
    LengthRequired,
    #[error("X-Content-Sha256 must be 64 lowercase hex digits")]
    BadHashHeader,
    #[error("a file may have at most {max} bytes, this one has {length}")]
    TooLarge { length: u64, max: u64 },
    #[error("not enough free space for {length} bytes ({free} free)")]
    NoSpace { length: u64, free: u64 },
    #[error("another upload of this file is in progress")]
    InProgress,
    #[error("the body has {received} bytes, Content-Length said {declared}")]
    WrongLength { declared: u64, received: u64 },
    #[error("the body does not have the SHA-256 it was sent with")]
    HashMismatch { expected: String, actual: String },
    #[error("the body is not an audio file the library takes")]
    NotAudio,
    #[error("the ZIP cannot be read: {0}")]
    BadZip(String),
    #[error("the ZIP holds no audio file the library takes")]
    ZipNoAudio,
    #[error("{0}")]
    ZipTooBig(String),
    #[error("not enough free space to unpack the ZIP: at most {room} bytes may be used")]
    ZipNoSpace { room: u64 },
    #[error("the upload was interrupted: {0}")]
    Interrupted(String),
    #[error("no data arrived for {} seconds", UPLOAD_IDLE.as_secs())]
    Stalled,
    #[error("cannot store the file: {0}")]
    Io(String),
}

impl PutRefusal {
    /// The kind of refusal it is (the console's error contract).
    pub fn kind(&self) -> RefusalKind {
        match self {
            Self::BadPath(_)
            | Self::NotAudioName
            | Self::LengthRequired
            | Self::BadHashHeader
            | Self::WrongLength { .. }
            | Self::HashMismatch { .. }
            | Self::NotAudio
            | Self::BadZip(_)
            | Self::ZipNoAudio
            | Self::Interrupted(_) => RefusalKind::Invalid,
            Self::TooLarge { .. } | Self::ZipTooBig(_) => RefusalKind::TooLarge,
            Self::NoSpace { .. } | Self::ZipNoSpace { .. } => RefusalKind::NoSpace,
            Self::InProgress => RefusalKind::Busy,
            Self::Io(_) | Self::Stalled => RefusalKind::Failed,
        }
    }

    /// The HTTP status of the refusal (ADR-046 §5).
    pub fn status(&self) -> StatusCode {
        match self {
            Self::BadPath(_) | Self::BadHashHeader | Self::WrongLength { .. } => {
                StatusCode::BAD_REQUEST
            }
            Self::Interrupted(_) => StatusCode::BAD_REQUEST,
            Self::Stalled => StatusCode::REQUEST_TIMEOUT,
            Self::LengthRequired => StatusCode::LENGTH_REQUIRED,
            Self::NotAudioName | Self::NotAudio | Self::BadZip(_) | Self::ZipNoAudio => {
                StatusCode::UNSUPPORTED_MEDIA_TYPE
            }
            Self::TooLarge { .. } | Self::ZipTooBig(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Self::NoSpace { .. } | Self::ZipNoSpace { .. } => StatusCode::INSUFFICIENT_STORAGE,
            Self::InProgress => StatusCode::CONFLICT,
            Self::HashMismatch { .. } => StatusCode::UNPROCESSABLE_ENTITY,
            Self::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn detail(&self) -> serde_json::Value {
        match self {
            Self::HashMismatch { expected, actual } => {
                serde_json::json!({"expected": expected, "actual": actual})
            }
            Self::WrongLength { declared, received } => {
                serde_json::json!({"declared": declared, "received": received})
            }
            Self::TooLarge { length, max } => serde_json::json!({"length": length, "max": max}),
            Self::NoSpace { length, free } => serde_json::json!({"length": length, "free": free}),
            Self::ZipNoSpace { room } => serde_json::json!({"room": room}),
            _ => serde_json::json!({}),
        }
    }
}

impl IntoResponse for PutRefusal {
    fn into_response(self) -> Response {
        error_response_with_status(
            self.status(),
            self.kind(),
            self.to_string(),
            self.detail(),
            None,
        )
    }
}

/// Whether a file of `length` bytes may be written with `free` bytes free: it is at most `max`
/// ([`UPLOAD_MAX_BYTES`]) and leaves at least [`inbox_utils::FREE_RESERVE_BYTES`] free.
pub fn check_limits(length: u64, free: u64, max: u64) -> Result<(), PutRefusal> {
    if length > max {
        return Err(PutRefusal::TooLarge { length, max });
    }
    if !inbox_utils::leaves_reserve(length, free) {
        return Err(PutRefusal::NoSpace { length, free });
    }
    Ok(())
}

/// The paths being written now, so a second PUT of one is refused.
#[derive(Debug, Default)]
pub struct InFlight(Mutex<HashSet<PathBuf>>);

impl InFlight {
    /// Claim `target`, to be written through `part`: `None` when it is claimed already. The claim
    /// is held by the slot; dropping it removes `part` (a failed or dropped upload leaves none)
    /// and frees `target`.
    fn claim(self: &Arc<Self>, target: PathBuf, part: PathBuf) -> Option<Slot> {
        let mut paths = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !paths.insert(target.clone()) {
            return None;
        }
        Some(Slot {
            owner: Arc::clone(self),
            target,
            part,
        })
    }
}

/// A claim on a path that is being written.
struct Slot {
    owner: Arc<InFlight>,
    target: PathBuf,
    part: PathBuf,
}

impl Drop for Slot {
    fn drop(&mut self) {
        // (after a rename or link there is nothing to remove)
        let _ = std::fs::remove_file(&self.part);
        self.owner
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.target);
    }
}

fn content_length(headers: &HeaderMap) -> Result<u64, PutRefusal> {
    headers
        .get(axum::http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .ok_or(PutRefusal::LengthRequired)
}

/// The SHA-256 the client says the file has: 64 lowercase hex digits.
/// `None` when the client sent none (a browser cannot hash 600 MB without holding it); the node
/// hashes the body as it arrives either way, and holds a hash that was sent to it.
fn declared_sha256(headers: &HeaderMap) -> Result<Option<CanonicalHash>, PutRefusal> {
    let Some(value) = headers.get(SHA256_HEADER) else {
        return Ok(None);
    };
    value
        .to_str()
        .ok()
        .and_then(|v| CanonicalHash::try_from(ContentHash::new(format!("sha256:{v}"))).ok())
        .map(Some)
        .ok_or(PutRefusal::BadHashHeader)
}

/// Whether `name` is that of a ZIP of audio files.
fn is_zip_name(name: &str) -> bool {
    FsPath::new(name)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

fn io_refusal(e: std::io::Error) -> PutRefusal {
    PutRefusal::Io(e.to_string())
}

/// Whether `path` is a regular file (not a link) of `length` bytes with the SHA-256 `hash`.
fn holds(path: &FsPath, length: u64, hash: &CanonicalHash) -> bool {
    let read = || -> std::io::Result<bool> {
        if !std::fs::symlink_metadata(path)?.is_file() {
            return Ok(false);
        }
        let mut file = std::fs::File::open(path)?;
        if file.metadata()?.len() != length {
            return Ok(false);
        }
        let mut hasher = Sha256::new();
        std::io::copy(&mut file, &mut hasher)?;
        Ok(CanonicalHash::from_sha256(hasher.finalize().into()) == *hash)
    };
    read().unwrap_or(false)
}

/// The most names tried for one file (`a.flac`, `a_1.flac`, ...).
const MAX_SERIES: u32 = 10_000;

/// The nth name of the series of `name`: `name` itself, then `stem_1.ext`, `stem_2.ext`.
fn series_name(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_owned();
    }
    let path = FsPath::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("flac");
    format!("{stem}_{n}.{ext}")
}

/// Make `part` the file `name` in `dir` without overwriting anything, and remove `part`.
/// Each name of the series is tried in turn: one that holds the same bytes is that file (`false`:
/// nothing new, so a retry lands where it did before), one that holds others is passed by, the
/// first free one is taken. Returns the name it ended up as.
fn place(
    part: &FsPath,
    dir: &FsPath,
    name: &str,
    length: u64,
    hash: &CanonicalHash,
) -> std::io::Result<(String, bool)> {
    for n in 0..MAX_SERIES {
        let candidate = series_name(name, n);
        let target = dir.join(&candidate);
        // (a link, not a rename: it fails where the name exists, and never overwrites)
        match std::fs::hard_link(part, &target) {
            Ok(()) => {
                // The file is in place: a part that cannot be removed now is the sweep's.
                let _ = std::fs::remove_file(part);
                sync_dir(dir);
                return Ok((candidate, true));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if holds(&target, length, hash) {
                    let _ = std::fs::remove_file(part);
                    return Ok((candidate, false));
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("no free name for the file"))
}

/// Make the new name in `dir` durable (the file itself was synced already).
fn sync_dir(dir: &FsPath) {
    let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
}

/// What the PUT stored.
struct Stored {
    /// The file, or for a ZIP the folder its files went to.
    path: String,
    created: bool,
    /// The inbox paths of the files a ZIP was unpacked to (`None` for an audio file).
    unpacked: Option<Vec<String>>,
}

/// What a body that was stored turned out to be.
enum Placed {
    Audio { name: String, created: bool },
    Unpacked(Unpacked),
}

/// The files of a ZIP, placed in `folder`.
#[derive(Debug)]
struct Unpacked {
    folder: String,
    files: Vec<String>,
    created: bool,
}

/// A request that passed every check that needs no body: the file is open, the path claimed.
struct Admitted {
    path: InboxPath,
    length: u64,
    expected: Option<CanonicalHash>,
    dir: PathBuf,
    name: String,
    file: tokio::fs::File,
    slot: Slot,
}

/// The folder `folders` (`/`-separated, below the inbox `canon_inbox`), made as far as it is
/// not there, with every part checked as it is walked: a link to a folder outside the inbox is
/// refused before anything is made behind it. Returns the canonical folder.
fn safe_dir(canon_inbox: &FsPath, folders: Option<&str>) -> Result<PathBuf, PutRefusal> {
    let mut current = canon_inbox.to_path_buf();
    for part in folders.into_iter().flat_map(|f| f.split('/')) {
        let next = current.join(part);
        match std::fs::symlink_metadata(&next) {
            Ok(meta) if meta.is_dir() => current = next,
            Ok(meta) if meta.is_symlink() => {
                let target = next.canonicalize().map_err(io_refusal)?;
                if !target.starts_with(canon_inbox) || !target.is_dir() {
                    return Err(PutRefusal::BadPath(
                        "a folder of the path leads out of the inbox".to_owned(),
                    ));
                }
                current = target;
            }
            Ok(_) => {
                return Err(PutRefusal::BadPath(
                    "a folder of the path is a file".to_owned(),
                ))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&next).map_err(io_refusal)?;
                current = next;
            }
            Err(e) => return Err(io_refusal(e)),
        }
    }
    Ok(current)
}

/// Every check that needs no body: path, name, headers, limits, folders, the claim, and the
/// `.part` made new (a leftover one, or a link planted in its place, is removed first, and the
/// file is created exclusively, so nothing is ever written through a link).
async fn admit(state: &AppState, rel: &str, headers: &HeaderMap) -> Result<Admitted, PutRefusal> {
    let path = InboxPath::new(rel).map_err(|e| PutRefusal::BadPath(e.to_string()))?;
    if !inbox_utils::is_ingestible_audio(FsPath::new(path.as_str())) && !is_zip_name(path.as_str())
    {
        return Err(PutRefusal::NotAudioName);
    }
    let (folders, name) = match path.as_str().rsplit_once('/') {
        Some((folders, name)) => (Some(folders.to_owned()), name.to_owned()),
        None => (None, path.as_str().to_owned()),
    };
    // (the part's name is the file's with a dot before and `.part` after)
    if name.len() + ".".len() + ".part".len() > MAX_NAME_BYTES {
        return Err(PutRefusal::BadPath("the file name is too long".to_owned()));
    }
    let length = content_length(headers)?;
    let expected = declared_sha256(headers)?;
    let free = storage_primitives::fs::available_bytes(&state.music_root)
        .map_err(io_refusal)?
        .bytes();
    check_limits(length, free, state.upload_max_bytes)?;

    let inbox = state.music_root.join("inbox");
    let dir = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&inbox).map_err(io_refusal)?;
        let canon_inbox = inbox.canonicalize().map_err(io_refusal)?;
        safe_dir(&canon_inbox, folders.as_deref())
    })
    .await
    .map_err(|e| PutRefusal::Io(e.to_string()))??;

    let part = dir.join(format!(".{name}.part"));
    let slot = state
        .uploads
        .claim(dir.join(&name), part.clone())
        .ok_or(PutRefusal::InProgress)?;
    // (removes a link too, not what it points at)
    let _ = tokio::fs::remove_file(&part).await;
    let file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&part)
        .await
        .map_err(io_refusal)?;
    Ok(Admitted {
        path,
        length,
        expected,
        dir,
        name,
        file,
        slot,
    })
}

/// The longest name of a file in a folder, in bytes.
const MAX_NAME_BYTES: usize = 255;

/// Take the body into the `.part`, check it, and put it in place.
async fn store(state: &AppState, admitted: Admitted, body: Body) -> Result<Stored, PutRefusal> {
    let Admitted {
        path,
        length,
        expected,
        dir,
        name,
        mut file,
        slot,
    } = admitted;
    let mut hasher = Sha256::new();
    let mut received = 0u64;
    let mut stream = body.into_data_stream();
    // (every wait for a chunk is bounded: a client that went quiet gives the claim back)
    while let Some(chunk) = tokio::time::timeout(UPLOAD_IDLE, stream.next())
        .await
        .map_err(|_| PutRefusal::Stalled)?
    {
        let chunk = chunk.map_err(|e| PutRefusal::Interrupted(e.to_string()))?;
        received += chunk.len() as u64;
        if received > length {
            return Err(PutRefusal::WrongLength {
                declared: length,
                received,
            });
        }
        hasher.update(&chunk);
        file.write_all(&chunk).await.map_err(io_refusal)?;
    }
    if received != length {
        return Err(PutRefusal::WrongLength {
            declared: length,
            received,
        });
    }
    file.sync_all().await.map_err(io_refusal)?;
    drop(file);

    let actual = CanonicalHash::from_sha256(hasher.finalize().into());
    // A hash that was sent is a claim to hold the body to; one that was not is not one to make up.
    if let Some(expected) = expected.filter(|expected| *expected != actual) {
        return Err(PutRefusal::HashMismatch {
            expected: expected.hex().to_owned(),
            actual: actual.hex().to_owned(),
        });
    }

    let zip_name = is_zip_name(&name);
    let zip_rel = path.as_str().to_owned();
    // (what the archive may unpack to is what the volume can spare, asked now: the archive's own
    // length was counted at the start, and the disk is not what it was)
    let room = storage_primitives::fs::available_bytes(&state.music_root)
        .map_err(io_refusal)?
        .bytes()
        .saturating_sub(inbox_utils::FREE_RESERVE_BYTES);
    let uploads = Arc::clone(&state.uploads);
    let placed = tokio::task::spawn_blocking(move || {
        // (the whole claim moves in: it frees the path, and removes the part, when this ends)
        let slot = slot;
        match inbox_utils::detect_file_type(&slot.part) {
            Some(inbox_utils::Upload::Audio(_)) if !zip_name => {
                let (name, created) =
                    place(&slot.part, &dir, &name, length, &actual).map_err(io_refusal)?;
                Ok(Placed::Audio { name, created })
            }
            Some(inbox_utils::Upload::Zip) if zip_name => {
                unpack(&slot.part, &dir, &zip_rel, room, &uploads).map(Placed::Unpacked)
            }
            _ if zip_name => Err(PutRefusal::BadZip("it is not a ZIP archive".to_owned())),
            _ => Err(PutRefusal::NotAudio),
        }
    })
    .await
    .map_err(|e| PutRefusal::Io(e.to_string()))??;
    let beside = |name: &str| match path.as_str().rsplit_once('/') {
        Some((folders, _)) => format!("{folders}/{name}"),
        None => name.to_owned(),
    };
    Ok(match placed {
        Placed::Audio { name, created } => Stored {
            path: beside(&name),
            created,
            unpacked: None,
        },
        Placed::Unpacked(Unpacked {
            folder,
            files,
            created,
        }) => Stored {
            path: beside(&folder),
            created,
            unpacked: Some(
                files
                    .iter()
                    .map(|f| beside(&format!("{folder}/{f}")))
                    .collect(),
            ),
        },
    })
}

/// The files that one request made new, removed again when it fails, as is the folder it made.
struct Made {
    files: Vec<PathBuf>,
    folder: Option<PathBuf>,
}

impl Made {
    fn undo(&self) {
        for file in &self.files {
            let _ = std::fs::remove_file(file);
        }
        if let Some(folder) = &self.folder {
            // (only if it is empty: it is not removed with what others put in it meanwhile)
            let _ = std::fs::remove_dir(folder);
        }
    }
}

/// The refusal for what went wrong unpacking a ZIP, given what the unpacking was allowed:
/// `room` bytes, because that is what the volume has free beyond the reserve (when it is less
/// than the limit of an archive, going over it is a lack of space and not an archive too big).
fn zip_refusal(error: inbox_utils::ZipError, room: u64) -> PutRefusal {
    use inbox_utils::ZipError;
    match error {
        ZipError::Corrupt(why) => PutRefusal::BadZip(why),
        ZipError::TooLarge { .. } if room < inbox_utils::ZipLimits::DEFAULT.max_bytes => {
            PutRefusal::ZipNoSpace { room }
        }
        error @ (ZipError::TooLarge { .. } | ZipError::TooManyEntries { .. }) => {
            PutRefusal::ZipTooBig(error.to_string())
        }
        ZipError::Io(e) => io_refusal(e),
    }
}

/// Unpack the ZIP at `zip` (named `zip_name`) into the folder of its name in `dir`, using at most
/// `room` bytes (what the volume can spare beyond the reserve): each audio
/// entry is streamed into a new `.part`, hashed as it is written, checked, and placed by [`place`],
/// so what is there already is never overwritten (the same bytes are what they were). What the
/// request made is removed again if it fails or the ZIP held no audio.
fn unpack(
    zip: &FsPath,
    dir: &FsPath,
    zip_rel: &str,
    room: u64,
    uploads: &Arc<InFlight>,
) -> Result<Unpacked, PutRefusal> {
    use std::io::Write;

    let limits = inbox_utils::ZipLimits {
        max_bytes: inbox_utils::ZipLimits::DEFAULT.max_bytes.min(room),
        ..inbox_utils::ZipLimits::DEFAULT
    };

    // (the inbox scan reads folders only so deep: the folder, and each file in it, must be an
    // inbox path as a whole, checked before anything is made)
    let (folders, zip_name) = zip_rel.rsplit_once('/').unwrap_or(("", zip_rel));
    let stem = inbox_utils::zip_folder_name(FsPath::new(zip_name))
        .and_then(|s| s.to_str())
        .ok_or_else(|| PutRefusal::BadPath("the ZIP has no name".to_owned()))?;
    let folder_rel = if folders.is_empty() {
        stem.to_owned()
    } else {
        format!("{folders}/{stem}")
    };
    // (a folder no file could be in, as it is too deep, is refused here, not after an empty run)
    InboxPath::new(&format!("{folder_rel}/a")).map_err(|e| PutRefusal::BadPath(e.to_string()))?;
    let made_folder = std::fs::symlink_metadata(dir.join(stem)).is_err();
    let folder = safe_dir(dir, Some(stem))?;
    let mut made = Made {
        files: Vec::new(),
        folder: made_folder.then(|| folder.clone()),
    };
    let mut files = Vec::new();
    let mut created = false;

    let result = inbox_utils::for_each_audio_entry(zip, limits, |name, reader| {
        // (a name the inbox would not take, or too long to have a part, is passed by)
        if InboxPath::new(&format!("{folder_rel}/{name}")).is_err()
            || name.len() + ".".len() + ".part".len() > MAX_NAME_BYTES
        {
            return Ok(());
        }
        let part = folder.join(format!(".{name}.part"));
        let slot = uploads
            .claim(folder.join(name), part.clone())
            .ok_or(PutRefusal::InProgress)?;
        let _ = std::fs::remove_file(&part);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .map_err(io_refusal)?;
        let mut hasher = Sha256::new();
        let mut length = 0u64;
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            let n = reader.read(&mut buffer).map_err(io_refusal)?;
            if n == 0 {
                break;
            }
            length += n as u64;
            hasher.update(&buffer[..n]);
            file.write_all(&buffer[..n]).map_err(io_refusal)?;
        }
        file.sync_all().map_err(io_refusal)?;
        drop(file);
        if !matches!(
            inbox_utils::detect_file_type(&part),
            Some(inbox_utils::Upload::Audio(_))
        ) {
            return Ok(()); // (the slot removes the part)
        }
        let hash = CanonicalHash::from_sha256(hasher.finalize().into());
        let (placed, new) = place(&part, &folder, name, length, &hash).map_err(io_refusal)?;
        drop(slot);
        if new {
            made.files.push(folder.join(&placed));
            created = true;
        }
        files.push(placed);
        Ok(())
    });
    let outcome = match result {
        Ok(()) if files.is_empty() => Err(PutRefusal::ZipNoAudio),
        Ok(()) => Ok(()),
        Err(inbox_utils::UnpackStop::Stopped(refusal)) => Err(refusal),
        Err(inbox_utils::UnpackStop::Zip(error)) => Err(zip_refusal(error, room)),
    };
    if let Err(refusal) = outcome {
        made.undo();
        return Err(refusal);
    }
    Ok(Unpacked {
        folder: stem.to_owned(),
        files,
        created,
    })
}

/// Read and throw away what is left of the body of a request that was refused before it was
/// read, so a client still sending reads the refusal and not a broken connection. Only the
/// network is used, never the disk. At most `limit` bytes, and each wait is bounded as the
/// upload's are.
async fn drain(body: Body, limit: u64) {
    let mut stream = body.into_data_stream();
    let mut drained = 0u64;
    while let Ok(Some(Ok(chunk))) = tokio::time::timeout(UPLOAD_IDLE, stream.next()).await {
        drained += chunk.len() as u64;
        if drained >= limit {
            break;
        }
    }
}

/// How much of a refused request's body is read and thrown away: all of what it declared (the
/// client then reads the answer and not a broken connection), as far as it is within what an
/// upload may be; for a body over the cap, [`DRAIN_CAP`].
fn drain_limit(refusal: &PutRefusal, headers: &HeaderMap, max: u64) -> u64 {
    if matches!(refusal, PutRefusal::TooLarge { .. }) {
        return DRAIN_CAP;
    }
    content_length(headers).map_or(0, |declared| declared.min(max))
}

/// The answer to a request refused before its body was read, once the body is drained.
async fn refuse(refusal: PutRefusal, headers: &HeaderMap, max: u64, body: Body) -> Response {
    drain(body, drain_limit(&refusal, headers, max)).await;
    refusal.into_response()
}

/// `PUT /api/inbox/files/<rel>`: see the module.
pub async fn put_file(
    State(state): State<Arc<AppState>>,
    rel: Result<Path<String>, PathRejection>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let max = state.upload_max_bytes;
    let Path(rel) = match rel {
        Ok(rel) => rel,
        Err(e) => return refuse(PutRefusal::BadPath(e.to_string()), &headers, max, body).await,
    };
    let admitted = match admit(&state, &rel, &headers).await {
        Ok(admitted) => admitted,
        Err(refusal) => return refuse(refusal, &headers, max, body).await,
    };
    match store(&state, admitted, body).await {
        Ok(Stored {
            path,
            created,
            unpacked,
        }) => {
            let status = if created {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            let body = match unpacked {
                Some(files) => serde_json::json!({ "path": path, "files": files }),
                None => serde_json::json!({ "path": path }),
            };
            (status, Json(body)).into_response()
        }
        Err(refusal) => {
            if matches!(refusal, PutRefusal::Io(_)) {
                tracing::error!(error = %refusal, path = rel, "Inbox upload failed");
            }
            refusal.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{body_json, test_app_in, test_state_in};
    use axum::body::Bytes;
    use axum::http::Request;
    use inbox_utils::UPLOAD_MAX_BYTES;
    use pretty_assertions::assert_eq;
    use serde_json::{json, Value};
    use tower::ServiceExt;

    /// A body that is a FLAC as far as the sniffer can tell.
    fn flac(extra: &[u8]) -> Vec<u8> {
        let mut bytes = b"fLaC".to_vec();
        bytes.extend_from_slice(extra);
        bytes
    }

    fn sha(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    struct Put<'a> {
        uri: &'a str,
        body: Vec<u8>,
        length: Option<u64>,
        hash: Option<String>,
    }

    /// A well-formed PUT of `body` to `/api/inbox/files/<rel>`.
    fn put<'a>(rel: &'a str, body: &[u8]) -> Put<'a> {
        Put {
            uri: rel,
            body: body.to_vec(),
            length: Some(body.len() as u64),
            hash: Some(sha(body)),
        }
    }

    async fn send(app: axum::Router, put: Put<'_>) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method("PUT")
            .uri(format!("/api/inbox/files/{}", put.uri));
        if let Some(length) = put.length {
            request = request.header("content-length", length);
        }
        if let Some(hash) = put.hash {
            request = request.header(SHA256_HEADER, hash);
        }
        let response = app
            .oneshot(request.body(Body::from(put.body)).unwrap())
            .await
            .unwrap();
        let status = response.status();
        (status, body_json(response).await)
    }

    fn inbox(root: &tempfile::TempDir) -> PathBuf {
        root.path().join("inbox")
    }

    /// Every file under the inbox, relative, sorted: what is left behind.
    fn files(root: &tempfile::TempDir) -> Vec<String> {
        fn walk(dir: &FsPath, base: &FsPath, out: &mut Vec<String>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, base, out);
                } else {
                    out.push(path.strip_prefix(base).unwrap().display().to_string());
                }
            }
        }
        let mut out = Vec::new();
        walk(&inbox(root), &inbox(root), &mut out);
        out.sort();
        out
    }

    #[tokio::test]
    async fn a_file_is_streamed_checked_and_put_into_the_inbox() {
        let root = tempfile::tempdir().unwrap();
        let body = flac(b"some audio");
        let (status, json) = send(test_app_in(root.path()), put("a.flac", &body)).await;
        assert_eq!(
            (status, json),
            (StatusCode::CREATED, json!({"path": "a.flac"}))
        );
        assert_eq!(std::fs::read(inbox(&root).join("a.flac")).unwrap(), body);
        assert_eq!(files(&root), vec!["a.flac"], "no .part is left");
    }

    #[tokio::test]
    async fn a_nested_path_makes_its_folders() {
        let root = tempfile::tempdir().unwrap();
        let (status, json) = send(
            test_app_in(root.path()),
            put("Friday/Disc%201/01%20Track.flac", &flac(b"x")),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(json, json!({"path": "Friday/Disc 1/01 Track.flac"}));
        assert_eq!(files(&root), vec!["Friday/Disc 1/01 Track.flac"]);
    }

    #[tokio::test]
    async fn a_hash_mismatch_is_422_and_nothing_is_kept() {
        let root = tempfile::tempdir().unwrap();
        let body = flac(b"audio");
        let mut request = put("a.flac", &body);
        request.hash = Some(sha(b"something else"));
        let (status, json) = send(test_app_in(root.path()), request).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(json["kind"], json!("invalid"));
        assert_eq!(json["detail"]["expected"], json!(sha(b"something else")));
        assert_eq!(json["detail"]["actual"], json!(sha(&body)));
        assert!(json["error"].is_string());
        assert_eq!(files(&root), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_bad_path_is_400_and_nothing_is_made() {
        let root = tempfile::tempdir().unwrap();
        for bad in [
            "../x.flac",
            "%2e%2e/x.flac",
            "a/../b.flac",
            "a//b.flac",
            ".hidden/x.flac",
            "a/._x.flac",
            "a/%2e%2e/%2e%2e/etc/x.flac",
        ] {
            let (status, json) = send(test_app_in(root.path()), put(bad, &flac(b"x"))).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
            assert!(json["error"].is_string(), "{bad}");
        }
        assert_eq!(files(&root), Vec::<String>::new());
        assert!(!root.path().join("x.flac").exists());
    }

    #[tokio::test]
    async fn a_name_that_is_no_audio_is_415_before_the_body_is_read() {
        let root = tempfile::tempdir().unwrap();
        for name in ["notes.txt", "cover.jpg"] {
            let (status, _) = send(test_app_in(root.path()), put(name, b"data")).await;
            assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{name}");
        }
        assert_eq!(files(&root), Vec::<String>::new());
    }

    /// A ZIP of `(name, bytes)` entries.
    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut cursor = std::io::Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        cursor.into_inner()
    }

    fn sorted_files(json: &Value) -> Vec<String> {
        let mut names: Vec<String> = json["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f.as_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn a_zip_is_unpacked_into_the_folder_of_its_name_in_the_zips_folder() {
        let root = tempfile::tempdir().unwrap();
        let archive = zip_of(&[
            ("Album/01 One.flac", &flac(b"one")),
            ("Album/cover.jpg", b"not audio"),
            ("Album/02 Two.flac", &flac(b"two")),
        ]);
        let (status, json) = send(test_app_in(root.path()), put("Album.zip", &archive)).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(json["path"], json!("Album"));
        assert_eq!(
            sorted_files(&json),
            vec!["Album/01 One.flac", "Album/02 Two.flac"]
        );
        assert_eq!(
            files(&root),
            vec!["Album/01 One.flac", "Album/02 Two.flac"],
            "no .part and no ZIP is left"
        );

        // in a subfolder: below that folder
        let (status, json) = send(test_app_in(root.path()), put("Fri/Mix.zip", &archive)).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(json["path"], json!("Fri/Mix"));
        assert_eq!(
            sorted_files(&json),
            vec!["Fri/Mix/01 One.flac", "Fri/Mix/02 Two.flac"]
        );
    }

    #[tokio::test]
    async fn a_zip_at_the_deepest_folder_is_refused_when_its_files_would_be_too_deep() {
        let root = tempfile::tempdir().unwrap();
        let archive = zip_of(&[("a.flac", &flac(b"one"))]);
        let deep = |n: usize| format!("{}A.zip", "d/".repeat(n));

        // the ZIP itself may stand at MAX_DEPTH folders; its folder is one deeper, so nothing
        // could be read from there: 400, and nothing is made
        let max = InboxPath::MAX_DEPTH;
        let (status, json) = send(test_app_in(root.path()), put(&deep(max), &archive)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
        assert_eq!(json["kind"], json!("invalid"));
        assert_eq!(
            files(&root),
            Vec::<String>::new(),
            "no file and no ZIP is left"
        );
        assert!(!inbox(&root)
            .join(deep(max).trim_end_matches("A.zip"))
            .join("A")
            .exists());

        // one level up, the files are at MAX_DEPTH folders: fine
        let (status, json) = send(test_app_in(root.path()), put(&deep(max - 1), &archive)).await;
        assert_eq!(status, StatusCode::CREATED, "{json}");
        assert_eq!(files(&root).len(), 1);
    }

    #[tokio::test]
    async fn the_same_zip_twice_is_200_and_changes_nothing() {
        let root = tempfile::tempdir().unwrap();
        let archive = zip_of(&[("a.flac", &flac(b"one")), ("b.flac", &flac(b"two"))]);
        let (status, _) = send(test_app_in(root.path()), put("A.zip", &archive)).await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, json) = send(test_app_in(root.path()), put("A.zip", &archive)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(sorted_files(&json), vec!["A/a.flac", "A/b.flac"]);
        assert_eq!(files(&root), vec!["A/a.flac", "A/b.flac"]);

        // one new file in it: 201, and the others are as they were
        let more = zip_of(&[("a.flac", &flac(b"one")), ("c.flac", &flac(b"three"))]);
        let (status, _) = send(test_app_in(root.path()), put("A.zip", &more)).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(files(&root), vec!["A/a.flac", "A/b.flac", "A/c.flac"]);
    }

    #[tokio::test]
    async fn a_zip_never_overwrites_and_never_goes_through_a_link() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(inbox(&root).join("A")).unwrap();
        std::fs::write(inbox(&root).join("A/a.flac"), flac(b"mine")).unwrap();
        let outside = root.path().join("outside.flac");
        std::os::unix::fs::symlink(&outside, inbox(&root).join("A/b.flac")).unwrap();
        let archive = zip_of(&[("a.flac", &flac(b"theirs")), ("b.flac", &flac(b"theirs"))]);
        let (status, json) = send(test_app_in(root.path()), put("A.zip", &archive)).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(sorted_files(&json), vec!["A/a_1.flac", "A/b_1.flac"]);
        assert_eq!(
            std::fs::read(inbox(&root).join("A/a.flac")).unwrap(),
            flac(b"mine")
        );
        assert!(!outside.exists(), "nothing is written through a link");
    }

    #[tokio::test]
    async fn a_zip_leaves_out_dot_files_and_what_is_no_audio() {
        let root = tempfile::tempdir().unwrap();
        let archive = zip_of(&[
            ("Album/01.flac", &flac(b"one")),
            ("__MACOSX/Album/._01.flac", b"resource fork"),
            ("Album/._02.flac", b"resource fork"),
            ("Album/fake.flac", b"this is just text"),
        ]);
        let (status, json) = send(test_app_in(root.path()), put("Album.zip", &archive)).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(sorted_files(&json), vec!["Album/01.flac"]);
        assert_eq!(files(&root), vec!["Album/01.flac"]);
    }

    #[tokio::test]
    async fn a_zip_with_no_audio_is_415_and_leaves_nothing_not_even_its_folder() {
        let root = tempfile::tempdir().unwrap();
        let archive = zip_of(&[("cover.jpg", b"img"), ("notes.txt", b"text")]);
        let (status, json) = send(test_app_in(root.path()), put("Empty.zip", &archive)).await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(json["kind"], json!("invalid"));
        assert_eq!(
            json["error"],
            json!("the ZIP holds no audio file the library takes")
        );
        assert_eq!(files(&root), Vec::<String>::new());
        assert!(!inbox(&root).join("Empty").exists());
    }

    #[tokio::test]
    async fn a_zip_that_is_none_is_415_and_nothing_is_kept() {
        let root = tempfile::tempdir().unwrap();
        let (status, json) =
            send(test_app_in(root.path()), put("a.zip", b"this is just text")).await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert!(json["error"].is_string());
        assert_eq!(files(&root), Vec::<String>::new());

        // a ZIP under an audio name is no audio
        let archive = zip_of(&[("a.flac", &flac(b"one"))]);
        let (status, _) = send(test_app_in(root.path()), put("a.flac", &archive)).await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(files(&root), Vec::<String>::new());
    }

    #[test]
    fn unpacking_into_less_room_than_the_files_need_is_507_and_removes_what_it_made() {
        let root = tempfile::tempdir().unwrap();
        let first = flac(b"one");
        let second = flac(&[0u8; 5000]);
        let zip = root.path().join("Big.zip");
        std::fs::write(&zip, zip_of(&[("a.flac", &first), ("b.flac", &second)])).unwrap();
        let inbox = root.path().join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let uploads = Arc::new(InFlight::default());
        let left = || std::fs::read_dir(&inbox).unwrap().count();

        // no room at all, and room for the first file only: the second goes over, and the first
        // (and the folder) are removed again
        for room in [0, first.len() as u64] {
            let refusal = unpack(&zip, &inbox, "Big.zip", room, &uploads).unwrap_err();
            assert_eq!(refusal, PutRefusal::ZipNoSpace { room });
            assert_eq!(refusal.status(), StatusCode::INSUFFICIENT_STORAGE);
            assert_eq!(refusal.kind(), RefusalKind::NoSpace);
            assert_eq!(left(), 0, "room {room}: nothing is left, not the folder");
        }

        // room for both
        let room = (first.len() + second.len()) as u64;
        let unpacked = unpack(&zip, &inbox, "Big.zip", room, &uploads).unwrap();
        assert_eq!(unpacked.files, vec!["a.flac", "b.flac"]);
    }

    #[test]
    fn what_goes_wrong_unpacking_has_its_kind_status_and_own_words() {
        use inbox_utils::ZipError;
        let cases = [
            (
                ZipError::Corrupt("bad crc".into()),
                415,
                "invalid",
                u64::MAX,
            ),
            (
                ZipError::TooManyEntries { max: 3 },
                413,
                "too_large",
                u64::MAX,
            ),
            (
                ZipError::TooLarge { max_bytes: 9 },
                413,
                "too_large",
                u64::MAX,
            ),
            (ZipError::TooLarge { max_bytes: 9 }, 507, "no_space", 9),
        ];
        for (error, status, kind, room) in cases {
            let refusal = zip_refusal(error, room);
            assert_eq!(refusal.status().as_u16(), status, "{refusal:?}");
            assert_eq!(serde_json::to_value(refusal.kind()).unwrap(), json!(kind));
        }
        assert!(zip_refusal(ZipError::TooManyEntries { max: 3 }, u64::MAX)
            .to_string()
            .contains("more than 3 entries"));
        assert!(zip_refusal(ZipError::Corrupt("bad crc".into()), 0)
            .to_string()
            .contains("bad crc"));
    }

    #[tokio::test]
    async fn a_wrong_hash_on_a_zip_is_422_and_nothing_is_unpacked() {
        let root = tempfile::tempdir().unwrap();
        let archive = zip_of(&[("a.flac", &flac(b"one"))]);
        let mut request = put("A.zip", &archive);
        request.hash = Some(sha(b"something else"));
        let (status, json) = send(test_app_in(root.path()), request).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(json["detail"]["actual"], json!(sha(&archive)));
        assert_eq!(files(&root), Vec::<String>::new());

        // none sent, or the right one: it is unpacked
        let mut none = put("A.zip", &archive);
        none.hash = None;
        let (status, _) = send(test_app_in(root.path()), none).await;
        assert_eq!(status, StatusCode::CREATED);
    }

    /// A corrupt entry (a bad checksum) is 415, not a 200 with part of the files.
    #[tokio::test]
    async fn a_zip_with_a_corrupt_entry_is_415_and_removes_what_it_unpacked() {
        let root = tempfile::tempdir().unwrap();
        let mut archive = zip_of(&[("a.flac", &flac(b"one")), ("b.flac", &flac(b"twotwotwo"))]);
        // flip a byte of the second file's data (stored, so the bytes are there as they are)
        let needle = flac(b"twotwotwo");
        let at = archive
            .windows(needle.len())
            .position(|w| w == needle.as_slice())
            .unwrap();
        archive[at + 6] ^= 0xFF;
        let (status, json) = send(test_app_in(root.path()), put("C.zip", &archive)).await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{json}");
        assert_eq!(files(&root), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_body_over_the_default_body_limit_streams_in() {
        // axum's default cap (2 MiB) is for extractors that buffer; this route never buffers.
        let root = tempfile::tempdir().unwrap();
        let body = flac(&vec![7u8; 3 * 1024 * 1024]);
        let (status, json) = send(test_app_in(root.path()), put("big.flac", &body)).await;
        assert_eq!(
            (status, json),
            (StatusCode::CREATED, json!({"path": "big.flac"}))
        );
        assert_eq!(
            std::fs::metadata(inbox(&root).join("big.flac"))
                .unwrap()
                .len(),
            body.len() as u64
        );
    }

    #[tokio::test]
    async fn the_hash_header_is_optional_but_checked_when_sent() {
        let root = tempfile::tempdir().unwrap();
        let mut without = put("a.flac", &flac(b"x"));
        without.hash = None;
        let (status, json) = send(test_app_in(root.path()), without).await;
        assert_eq!(
            (status, json),
            (StatusCode::CREATED, json!({"path": "a.flac"}))
        );
    }

    #[tokio::test]
    async fn a_body_that_is_no_audio_is_415_and_its_part_is_removed() {
        let root = tempfile::tempdir().unwrap();
        let (status, json) = send(
            test_app_in(root.path()),
            put("a.flac", b"this is just text"),
        )
        .await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(json["kind"], json!("invalid"));
        assert_eq!(files(&root), Vec::<String>::new());
    }

    #[tokio::test]
    async fn the_length_is_required_and_a_hash_sent_must_be_well_formed() {
        let root = tempfile::tempdir().unwrap();
        let mut no_length = put("a.flac", &flac(b"x"));
        no_length.length = None;
        let (status, _) = send(test_app_in(root.path()), no_length).await;
        assert_eq!(status, StatusCode::LENGTH_REQUIRED);

        for hash in [Some("ABC".to_string()), Some(sha(b"x").to_uppercase())] {
            let mut request = put("a.flac", &flac(b"x"));
            request.hash = hash.clone();
            let (status, _) = send(test_app_in(root.path()), request).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{hash:?}");
        }
        assert_eq!(files(&root), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_body_of_another_length_than_declared_is_400_and_nothing_is_kept() {
        let root = tempfile::tempdir().unwrap();
        let body = flac(b"audio");
        for declared in [body.len() as u64 - 1, body.len() as u64 + 1] {
            let mut request = put("a.flac", &body);
            request.length = Some(declared);
            let (status, json) = send(test_app_in(root.path()), request).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{declared}");
            assert_eq!(json["kind"], json!("invalid"));
        }
        assert_eq!(files(&root), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_file_over_the_cap_is_413_before_anything_is_written() {
        let root = tempfile::tempdir().unwrap();
        let mut request = put("a.flac", &flac(b"x"));
        request.length = Some(UPLOAD_MAX_BYTES + 1);
        let (status, json) = send(test_app_in(root.path()), request).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(json["kind"], json!("too_large"));
        assert_eq!(files(&root), Vec::<String>::new());
    }

    #[test]
    fn the_limits_are_the_cap_and_the_free_space_reserve() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let cap = UPLOAD_MAX_BYTES;
        assert_eq!(check_limits(cap, 100 * GIB, cap), Ok(()));
        assert_eq!(
            check_limits(UPLOAD_MAX_BYTES + 1, 100 * GIB, cap),
            Err(PutRefusal::TooLarge {
                length: UPLOAD_MAX_BYTES + 1,
                max: UPLOAD_MAX_BYTES
            })
        );
        // exactly the reserve is left: fine; one byte less: refused
        assert_eq!(check_limits(GIB, 2 * GIB, cap), Ok(()));
        assert_eq!(
            check_limits(GIB + 1, 2 * GIB, cap),
            Err(PutRefusal::NoSpace {
                length: GIB + 1,
                free: 2 * GIB
            })
        );
        assert!(matches!(
            check_limits(1, 0, cap),
            Err(PutRefusal::NoSpace { .. })
        ));
    }

    #[test]
    fn every_refusal_has_its_kind_and_status() {
        let table = [
            (PutRefusal::BadPath("x".into()), "invalid", 400),
            (PutRefusal::NotAudioName, "invalid", 415),
            (PutRefusal::LengthRequired, "invalid", 411),
            (PutRefusal::BadHashHeader, "invalid", 400),
            (PutRefusal::TooLarge { length: 2, max: 1 }, "too_large", 413),
            (PutRefusal::NoSpace { length: 2, free: 1 }, "no_space", 507),
            (PutRefusal::InProgress, "busy", 409),
            (
                PutRefusal::WrongLength {
                    declared: 1,
                    received: 2,
                },
                "invalid",
                400,
            ),
            (
                PutRefusal::HashMismatch {
                    expected: "a".into(),
                    actual: "b".into(),
                },
                "invalid",
                422,
            ),
            (PutRefusal::NotAudio, "invalid", 415),
            (PutRefusal::Interrupted("x".into()), "invalid", 400),
            (PutRefusal::Stalled, "failed", 408),
            (PutRefusal::Io("x".into()), "failed", 500),
        ];
        for (refusal, kind, status) in table {
            assert_eq!(
                serde_json::to_value(refusal.kind()).unwrap(),
                json!(kind),
                "{refusal:?}"
            );
            assert_eq!(refusal.status().as_u16(), status, "{refusal:?}");
        }
    }

    #[tokio::test]
    async fn the_same_bytes_again_is_200_and_a_different_file_gets_the_next_name() {
        let root = tempfile::tempdir().unwrap();
        let app = || test_app_in(root.path());
        let (status, _) = send(app(), put("d/a.flac", &flac(b"one"))).await;
        assert_eq!(status, StatusCode::CREATED);

        // a retry
        let (status, json) = send(app(), put("d/a.flac", &flac(b"one"))).await;
        assert_eq!(
            (status, json),
            (StatusCode::OK, json!({"path": "d/a.flac"}))
        );
        assert_eq!(files(&root), vec!["d/a.flac"]);

        // another file under that name: nothing is overwritten
        let (status, json) = send(app(), put("d/a.flac", &flac(b"two"))).await;
        assert_eq!(
            (status, json),
            (StatusCode::CREATED, json!({"path": "d/a_1.flac"}))
        );
        assert_eq!(
            std::fs::read(inbox(&root).join("d/a.flac")).unwrap(),
            flac(b"one")
        );
        assert_eq!(
            std::fs::read(inbox(&root).join("d/a_1.flac")).unwrap(),
            flac(b"two")
        );
        assert_eq!(files(&root), vec!["d/a.flac", "d/a_1.flac"]);
    }

    #[tokio::test]
    async fn a_second_put_of_a_path_in_flight_is_409() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state_in("ipc:///nonexistent/gateway.sock", root.path().to_path_buf());
        // (claims are by the canonical folder)
        std::fs::create_dir_all(inbox(&root)).unwrap();
        let folder = inbox(&root).canonicalize().unwrap();
        let claim = state
            .uploads
            .claim(folder.join("a.flac"), folder.join(".a.flac.part"))
            .unwrap();

        let (status, json) = send(crate::app(state.clone()), put("a.flac", &flac(b"x"))).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(json["kind"], json!("busy"));

        // another path is not held up, and the first is free again when its upload ends
        let (status, _) = send(crate::app(state.clone()), put("b.flac", &flac(b"x"))).await;
        assert_eq!(status, StatusCode::CREATED);
        drop(claim);
        let (status, _) = send(crate::app(state), put("a.flac", &flac(b"x"))).await;
        assert_eq!(status, StatusCode::CREATED);
    }

    #[test]
    fn dropping_a_claim_removes_its_part_and_frees_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let owner = Arc::new(InFlight::default());
        let (target, part) = (dir.path().join("a.flac"), dir.path().join(".a.flac.part"));
        std::fs::write(&part, b"half").unwrap();
        let claim = owner.claim(target.clone(), part.clone()).unwrap();
        assert!(owner.claim(target.clone(), part.clone()).is_none());
        drop(claim);
        assert!(!part.exists());
        assert!(owner.claim(target, part).is_some());
    }

    #[tokio::test]
    async fn a_body_that_breaks_off_leaves_no_part_and_no_file() {
        let root = tempfile::tempdir().unwrap();
        let chunks: Vec<Result<Bytes, std::io::Error>> = vec![
            Ok(Bytes::from_static(b"fLaC half of the aud")),
            Err(std::io::Error::other("connection reset")),
        ];
        let request = Request::builder()
            .method("PUT")
            .uri("/api/inbox/files/a.flac")
            .header("content-length", 100)
            .header(SHA256_HEADER, sha(b"whole"))
            .body(Body::from_stream(futures::stream::iter(chunks)))
            .unwrap();
        let response = test_app_in(root.path()).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(files(&root), Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_rename_waits_for_the_hash_a_part_is_never_the_final_name() {
        // While the body is still arriving, the final name does not exist: only the hidden part.
        let root = tempfile::tempdir().unwrap();
        let (sender, receiver) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(1);
        let request = Request::builder()
            .method("PUT")
            .uri("/api/inbox/files/a.flac")
            .header("content-length", 10)
            .header(SHA256_HEADER, sha(b"fLaC012345"))
            .body(Body::from_stream(tokio_stream_of(receiver)))
            .unwrap();
        let app = test_app_in(root.path());
        let pending = tokio::spawn(app.oneshot(request));
        sender.send(Ok(Bytes::from_static(b"fLaC"))).await.unwrap();
        // wait until the part holds the first chunk (no clock: the sender's channel is
        // bounded, so the second send returns only after the handler took the first)
        sender.send(Ok(Bytes::from_static(b"01"))).await.unwrap();
        assert!(!inbox(&root).join("a.flac").exists());
        assert!(inbox(&root).join(".a.flac.part").exists());
        sender.send(Ok(Bytes::from_static(b"2345"))).await.unwrap();
        drop(sender);
        let response = pending.await.unwrap().unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(files(&root), vec!["a.flac"]);
    }

    fn tokio_stream_of(
        mut receiver: tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>,
    ) -> impl futures::Stream<Item = Result<Bytes, std::io::Error>> {
        futures::stream::poll_fn(move |cx| receiver.poll_recv(cx))
    }

    #[tokio::test]
    async fn a_retry_lands_where_it_did_before_down_the_whole_series_of_names() {
        let root = tempfile::tempdir().unwrap();
        let app = || test_app_in(root.path());
        let path = |s: StatusCode, p: &str| (s, json!({ "path": p }));
        let created = StatusCode::CREATED;
        let ok = StatusCode::OK;
        for (body, expected) in [
            (&b"one"[..], path(created, "a.flac")),
            (b"two", path(created, "a_1.flac")),
            // the same bytes again are the file they already are, whichever name it has
            (b"one", path(ok, "a.flac")),
            (b"two", path(ok, "a_1.flac")),
            (b"three", path(created, "a_2.flac")),
            (b"two", path(ok, "a_1.flac")),
        ] {
            assert_eq!(send(app(), put("a.flac", &flac(body))).await, expected);
        }
        assert_eq!(files(&root), vec!["a.flac", "a_1.flac", "a_2.flac"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_body_that_goes_quiet_is_408_and_gives_the_claim_and_the_part_back() {
        let root = tempfile::tempdir().unwrap();
        let state = test_state_in("ipc:///nonexistent/gateway.sock", root.path().to_path_buf());
        let request = Request::builder()
            .method("PUT")
            .uri("/api/inbox/files/a.flac")
            .header("content-length", 10)
            .header(SHA256_HEADER, sha(b"fLaC012345"))
            .body(Body::from_stream(futures::stream::pending::<
                Result<Bytes, std::io::Error>,
            >()))
            .unwrap();
        let pending = tokio::spawn(crate::app(state.clone()).oneshot(request));
        // (the clock is paused: it moves only when this says so, or when nothing else can run)
        tokio::time::advance(UPLOAD_IDLE + Duration::from_secs(1)).await;
        let response = pending.await.unwrap().unwrap();
        assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);
        let json = body_json(response).await;
        assert_eq!(json["kind"], json!("failed"));
        assert_eq!(files(&root), Vec::<String>::new());
        // the path is free again
        let (status, _) = send(crate::app(state), put("a.flac", &flac(b"x"))).await;
        assert_eq!(status, StatusCode::CREATED);
    }

    #[tokio::test]
    async fn a_folder_that_is_a_link_out_of_the_inbox_is_400_and_nothing_is_made_behind_it() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(inbox(&root)).unwrap();
        std::os::unix::fs::symlink(outside.path(), inbox(&root).join("evil")).unwrap();
        for rel in ["evil/a.flac", "evil/deeper/a.flac"] {
            let (status, json) = send(test_app_in(root.path()), put(rel, &flac(b"x"))).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{rel}");
            assert_eq!(json["kind"], json!("invalid"));
        }
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn a_link_to_a_folder_inside_the_inbox_is_followed() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(inbox(&root).join("real")).unwrap();
        std::os::unix::fs::symlink(inbox(&root).join("real"), inbox(&root).join("alias")).unwrap();
        let (status, _) = send(test_app_in(root.path()), put("alias/a.flac", &flac(b"x"))).await;
        assert_eq!(status, StatusCode::CREATED);
        assert!(inbox(&root).join("real/a.flac").is_file());
    }

    #[tokio::test]
    async fn a_planted_link_in_the_place_of_the_part_is_not_written_through() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("victim.txt");
        std::fs::write(&victim, b"keep me").unwrap();
        std::fs::create_dir_all(inbox(&root)).unwrap();
        std::os::unix::fs::symlink(&victim, inbox(&root).join(".a.flac.part")).unwrap();
        let (status, _) = send(test_app_in(root.path()), put("a.flac", &flac(b"x"))).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep me");
        assert_eq!(files(&root), vec!["a.flac"]);
    }

    #[tokio::test]
    async fn a_name_too_long_for_its_part_is_400_and_not_500() {
        let root = tempfile::tempdir().unwrap();
        let long = format!("{}.flac", "a".repeat(251));
        let (status, json) = send(test_app_in(root.path()), put(&long, &flac(b"x"))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(
            json["error"].as_str().unwrap().contains("too long"),
            "{json}"
        );
    }

    #[tokio::test]
    async fn a_path_that_does_not_decode_is_400_in_the_error_contract() {
        let root = tempfile::tempdir().unwrap();
        let (status, json) = send(test_app_in(root.path()), put("%ff.flac", &flac(b"x"))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["kind"], json!("invalid"));
        assert!(json["error"].is_string());
    }

    /// B2: a refusal before the body is read must reach a client that is still sending several
    /// MiB: the real route on a real port, and the real reqwest client the CLI uses.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refusal_before_the_body_is_read_reaches_a_client_still_sending() {
        const MIB: usize = 1024 * 1024;
        let root = tempfile::tempdir().unwrap();
        let mut state = test_state_in("ipc:///nonexistent/gateway.sock", root.path().to_path_buf());
        Arc::get_mut(&mut state).unwrap().upload_max_bytes = 8 * MIB as u64;
        std::fs::create_dir_all(inbox(&root)).unwrap();
        let folder = inbox(&root).canonicalize().unwrap();
        let _held = state
            .uploads
            .claim(folder.join("held.flac"), folder.join(".held.flac.part"))
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, crate::app(state)).await });

        let put_big = move |name: &'static str, size: usize| {
            let mut body = vec![0u8; size];
            body[..4].copy_from_slice(b"fLaC");
            let hash = sha(&body);
            let client = reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(120))
                .build()
                .unwrap();
            let response = client
                .put(format!("http://{addr}/api/inbox/files/{name}"))
                .header(SHA256_HEADER, hash)
                .body(reqwest::blocking::Body::sized(
                    std::io::Cursor::new(body),
                    size as u64,
                ))
                .send()
                .expect("the refusal, not a broken connection");
            let status = response.status().as_u16();
            (status, response.json::<Value>().unwrap())
        };
        // a path in flight (409), a file over the cap (413): each with a body of MiBs behind
        let (status, json) = tokio::task::spawn_blocking(move || put_big("held.flac", 6 * MIB))
            .await
            .unwrap();
        assert_eq!((status, &json["kind"]), (409, &json!("busy")), "{json}");
        let (status, json) = tokio::task::spawn_blocking(move || put_big("big.flac", 9 * MIB))
            .await
            .unwrap();
        assert_eq!(
            (status, &json["kind"]),
            (413, &json!("too_large")),
            "{json}"
        );
        // (and one that is taken: the same server, a body of several MiB, all of it written)
        let (status, json) = tokio::task::spawn_blocking(move || put_big("fine.flac", 6 * MIB))
            .await
            .unwrap();
        assert_eq!(status, 201, "{json}");
        assert_eq!(files(&root), vec!["fine.flac"]);
    }
}
