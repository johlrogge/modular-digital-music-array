//! `mdma recordings set`: state what a recording is called and described as (ADR-039, slice E4).
//!
//! The words and the date become facts of the recording, written by the node's recordings source
//! (`RecordingsRequest::SetMetadata`). A cover image is sent first to the node's console, which
//! holds it under its hash (`PUT /api/recordings/covers`); the hash is what the fact carries. The
//! recording is named by the start of its id, as `mdma recordings list` shows it, and resolved
//! against the library's own list: the CLI counts no facts.

use crate::ctx::Ctx;
use crate::output::library_error;
use crate::source::{recordings_call, source_with};
use color_eyre::eyre::eyre;
use color_eyre::Result;
use hicli::Arg;
use library_ipc_client::{
    CanonicalHash, ContentHash, RecordingId, RecordingInfo, RecordingMetadata,
};
use mdma_client::{SourceClient, SourceName};
use recordings_facts::{
    CoverKind, RecordingArtist, RecordingCover, RecordingDate, RecordingDescription,
    RecordingGenre, RecordingTitle,
};
use recordings_protocol::{RecordingsRequest, RecordingsResponse};
use source_protocol::Capability;
use std::io::Read;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

/// How long the recordings source may take to write the facts. The source asks the library for
/// the recordings and then writes the batch, each a request that may take the library's 60 s
/// (`REQUEST_TIMEOUT` in mdma-usb), so this is twice that. Asking again after a timeout is
/// harmless: each fact is latest-wins, so the same fields fold to what once did.
const SET_TIMEOUT: Duration = Duration::from_secs(120);

/// The fewest characters of an id that name a recording.
const MIN_ID_CHARS: usize = 4;

/// The start of a recording's id: hex digits and dashes, as `mdma recordings list` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecordingIdPrefix(String);

impl RecordingIdPrefix {
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for RecordingIdPrefix {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let text = text.to_ascii_lowercase();
        let fits = text.len() >= MIN_ID_CHARS
            && text.len() <= 36
            && text.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
        if fits {
            Ok(Self(text))
        } else {
            Err(format!(
                "must be the first {MIN_ID_CHARS} or more characters of a recording's id, as `mdma recordings list` shows it"
            ))
        }
    }
}

/// The recording: its id from `mdma recordings list` (the 8 characters after `id`), or enough of its start to be unique
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(positional = "ID")]
pub(crate) struct RecordingRefArg(pub RecordingIdPrefix);

/// What the recording is called
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "title", metavar = "TITLE")]
pub(crate) struct TitleArg(pub Option<RecordingTitle>);

/// Who made it
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "artist", metavar = "ARTIST")]
pub(crate) struct ArtistArg(pub Option<RecordingArtist>);

/// Its genre
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "genre", metavar = "GENRE")]
pub(crate) struct GenreArg(pub Option<RecordingGenre>);

/// The day it is published under, as YYYY-MM-DD (the recorder's own day until stated)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Arg)]
#[arg(long = "date", metavar = "DATE")]
pub(crate) struct DateArg(pub Option<RecordingDate>);

/// A description, which may run over lines
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "description", metavar = "TEXT")]
pub(crate) struct DescriptionArg(pub Option<RecordingDescription>);

/// A cover image: a JPEG or PNG of at most 20 MB
#[derive(Debug, Clone, PartialEq, Eq, Arg)]
#[arg(long = "cover", metavar = "FILE", complete = files)]
pub(crate) struct CoverArg(pub Option<CoverFile>);

/// An image file that is a JPEG or a PNG by its first bytes, whatever its name says, and is no
/// larger than a cover may be. Looked at when the argument is parsed, so a file that cannot be a
/// cover is a usage error before anything is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CoverFile {
    path: PathBuf,
    kind: CoverKind,
}

impl CoverFile {
    pub(crate) fn kind(&self) -> CoverKind {
        self.kind
    }

    /// The image's bytes.
    fn read(&self) -> Result<Vec<u8>> {
        let bytes = std::fs::read(&self.path)
            .map_err(|e| eyre!("cannot read {}: {e}", self.path.display()))?;
        match CoverKind::detect(&bytes) {
            Some(kind) if kind == self.kind && bytes.len() <= CoverKind::MAX_BYTES => Ok(bytes),
            _ => Err(eyre!(
                "{} changed while it was being read; run the command again",
                self.path.display()
            )),
        }
    }
}

impl FromStr for CoverFile {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let path = PathBuf::from(text);
        let mut file = std::fs::File::open(&path).map_err(|e| format!("cannot be read: {e}"))?;
        let metadata = file
            .metadata()
            .map_err(|e| format!("cannot be read: {e}"))?;
        if !metadata.is_file() {
            return Err("is not a file".to_string());
        }
        if metadata.len() > CoverKind::MAX_BYTES as u64 {
            return Err(format!(
                "is larger than {} MB",
                CoverKind::MAX_BYTES / (1024 * 1024)
            ));
        }
        let mut signature = [0u8; 8];
        let mut filled = 0;
        while filled < signature.len() {
            match file.read(&mut signature[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) => return Err(format!("cannot be read: {e}")),
            }
        }
        let kind = CoverKind::detect(&signature[..filled])
            .ok_or_else(|| "is not a JPEG or PNG image".to_string())?;
        Ok(Self { path, kind })
    }
}

// No doc comment: a composed struct's doc is a heading above its rows, which would take them out
// of "Available options" and leave only `--help` there.
#[derive(Debug, PartialEq, Arg)]
pub(crate) struct SetArgs {
    title: TitleArg,
    artist: ArtistArg,
    genre: GenreArg,
    date: DateArg,
    description: DescriptionArg,
    cover: CoverArg,
    id: RecordingRefArg,
}

/// What `set` is asked to state about which recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SetRequest {
    pub(crate) recording: RecordingIdPrefix,
    /// Every field but the cover, which is a hash only once the image is uploaded.
    pub(crate) fields: RecordingMetadata,
    pub(crate) cover: Option<CoverFile>,
}

impl SetArgs {
    /// The request the arguments make; a usage error when they state nothing.
    pub(crate) fn request(self) -> Result<SetRequest> {
        let request = SetRequest {
            recording: self.id.0,
            fields: RecordingMetadata {
                title: self.title.0,
                artist: self.artist.0,
                genre: self.genre.0,
                date: self.date.0,
                description: self.description.0,
                cover: None,
            },
            cover: self.cover.0,
        };
        if request.fields.is_empty() && request.cover.is_none() {
            return Err(eyre!(
                "nothing to set: give at least one of --title, --artist, --genre, --date, --description, --cover"
            ));
        }
        Ok(request)
    }
}

/// The one recording whose id starts with `prefix`.
pub(crate) fn resolve(
    recordings: &[RecordingInfo],
    prefix: &RecordingIdPrefix,
) -> Result<RecordingId> {
    let matching: Vec<RecordingId> = recordings
        .iter()
        .map(|recording| recording.id)
        .filter(|id| id.to_string().starts_with(prefix.as_str()))
        .collect();
    match matching.as_slice() {
        [only] => Ok(*only),
        [] => Err(eyre!(
            "no recording has an id starting with {}; `mdma recordings list` shows them",
            prefix.as_str()
        )),
        several => Err(eyre!(
            "{} starts {} recordings ({}); give more of the id, as `mdma recordings list` shows it",
            prefix.as_str(),
            several.len(),
            several
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// Where the console takes a cover.
fn cover_url(node: &str) -> String {
    format!("http://{node}/api/recordings/covers")
}

/// Send `cover` to the console of `node`, which holds it; the hash it answers is the recording's
/// `cover` fact.
pub(crate) fn upload_cover(
    http: &reqwest::blocking::Client,
    node: &str,
    cover: &CoverFile,
) -> Result<RecordingCover> {
    let bytes = cover.read()?;
    let response = http
        .put(cover_url(node))
        .header("content-type", cover.kind().media_type())
        .body(bytes)
        .send()
        .map_err(|e| eyre!("cannot send the cover to {node}: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        // A console that predates the route has no PUT there: 404, or 405 where the path is a
        // known one with another method.
        if matches!(status.as_u16(), 404 | 405) {
            return Err(eyre!(
                "the node's console does not take covers (HTTP {status}); update it"
            ));
        }
        // The reason is the console's `{"error": ...}` when it gave one; the status when not.
        let said = response
            .json::<serde_json::Value>()
            .ok()
            .and_then(|body| body["error"].as_str().map(str::to_string));
        return Err(match said {
            Some(said) => eyre!("the console refused the cover (HTTP {status}): {said}"),
            None => eyre!("the console refused the cover (HTTP {status})"),
        });
    }
    let body: serde_json::Value = response
        .json()
        .map_err(|e| eyre!("the console's answer to the cover was not JSON: {e}"))?;
    let hash = body["hash"]
        .as_str()
        .ok_or_else(|| eyre!("the console's answer to the cover names no hash"))?;
    CanonicalHash::try_from(ContentHash::new(hash))
        .map(RecordingCover)
        .map_err(|e| eyre!("the console answered with {e}"))
}

/// Ask the source `name` to state `fields` about `id`: a refusal is the failure.
pub(crate) fn set_on_node(
    source: &SourceClient,
    name: &SourceName,
    id: RecordingId,
    fields: RecordingMetadata,
) -> Result<()> {
    let response = recordings_call(source, name, RecordingsRequest::SetMetadata { id, fields })?;
    match response {
        RecordingsResponse::MetadataSet { .. } => Ok(()),
        RecordingsResponse::MetadataRefused { error } => Err(eyre!("{error}")),
        RecordingsResponse::ImportStatus { .. }
        | RecordingsResponse::Error { .. }
        | RecordingsResponse::RenderStatus { .. }
        | RecordingsResponse::RenderRefused { .. } => Err(eyre!(
            "the node answered a metadata request with the answer to another kind of request"
        )),
    }
}

/// The fields a request states, by the name of their option: `title, genre, cover`.
pub(crate) fn stated(fields: &RecordingMetadata) -> String {
    fields.set_fields().join(", ")
}

/// Do what `request` says: find the recording, hold the cover, state the facts. Says what was
/// stated, on stdout.
pub(crate) fn run(ctx: &Ctx, request: SetRequest) -> Result<()> {
    let library = ctx.node().library()?;
    let recordings = library.list_recordings().map_err(library_error)?;
    let id = resolve(&recordings, &request.recording)?;

    let mut fields = request.fields;
    if let Some(cover) = &request.cover {
        let (node, node_ip) = ctx.node().require_node()?;
        let http = crate::transfer::build_http_client(&node, node_ip)?;
        fields.cover = Some(upload_cover(&http, &node, cover)?);
    }

    let (name, source) = source_with(ctx, Capability::Recordings, Some(SET_TIMEOUT))?;
    let said = stated(&fields);
    set_on_node(&source, &name, id, fields)?;
    println!("Updated {id}: {said}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{
        ctx_with_sources, failure_text, fake_source_answering, help, parses, run_arg, usage_error,
    };
    use pretty_assertions::assert_eq;
    use source_protocol::{SourceRequest, SourceResponse};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];
    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 9];

    fn id(n: u128) -> RecordingId {
        RecordingId::new(uuid::Uuid::from_u128(n))
    }

    fn prefix(text: &str) -> RecordingIdPrefix {
        text.parse().unwrap()
    }

    /// A recording as the library answers it, with nothing but its id.
    fn recording(id: RecordingId) -> RecordingInfo {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "recorded": null,
            "origin": null,
            "parts": [],
            "duration_ms": null,
            "continuation_missing": false,
        }))
        .unwrap()
    }

    fn image(dir: &std::path::Path, name: &str, bytes: &[u8]) -> String {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_str().unwrap().to_string()
    }

    // ---- parsing ---------------------------------------------------------------------------

    #[test]
    fn the_set_command_parses_with_any_of_its_options() {
        assert_eq!(
            parses(&["recordings", "set", "1b2c3d4e"]),
            ["recordings", "set"]
        );
        let dir = tempfile::tempdir().unwrap();
        let cover = image(dir.path(), "cover.jpg", JPEG);
        assert_eq!(
            parses(&[
                "recordings",
                "set",
                "--title",
                "Friday night",
                "--artist",
                "DJ Roger",
                "--genre",
                "Techno",
                "--date",
                "2026-03-14",
                "--description",
                "Two hours live",
                "--cover",
                &cover,
                "1b2c3d4e",
            ]),
            ["recordings", "set"]
        );
        // Options may follow the id.
        assert_eq!(
            parses(&["recordings", "set", "1b2c3d4e", "--title", "Friday"]),
            ["recordings", "set"]
        );
    }

    #[test]
    fn the_id_is_required_and_a_bad_one_says_what_it_should_be() {
        usage_error(&["recordings", "set"]);
        usage_error(&["recordings", "set", "--title", "x"]);
        for bad in ["1b2", "zzzzzzzz", "1b2c3d4e-5f60-4718-8293-a4b5c6d7e8f9a"] {
            let text = usage_error(&["recordings", "set", bad]);
            assert!(text.contains("recording's id"), "{bad}: {text}");
        }
        assert_eq!(
            run_arg::<RecordingRefArg>(&["1B2C3D4E"]),
            Ok(RecordingRefArg(prefix("1b2c3d4e"))),
            "upper case is the same id"
        );
        assert!(prefix("1b2c-3d4e").as_str().contains('-'));
    }

    #[test]
    fn a_value_that_does_not_fit_is_a_usage_error_naming_the_option() {
        for (args, wanted) in [
            (&["--title", "  "][..], "must not be empty"),
            (
                &["--title", "two\nlines"],
                "must not hold control characters",
            ),
            (
                &["--date", "14/03/2026"],
                "must be a date written YYYY-MM-DD",
            ),
            (
                &["--date", "2026-3-14"],
                "must be a date written YYYY-MM-DD",
            ),
            (&["--genre", ""], "must not be empty"),
        ] {
            let mut command = vec!["recordings", "set"];
            command.extend_from_slice(args);
            command.push("1b2c3d4e");
            let text = usage_error(&command);
            assert!(text.contains(wanted), "{args:?}: {text}");
        }
        let long = "x".repeat(201);
        let text = usage_error(&["recordings", "set", "--title", &long, "1b2c3d4e"]);
        assert!(text.contains("at most 200 characters"), "{text}");
    }

    #[test]
    fn a_cover_is_a_jpeg_or_png_by_its_bytes_and_not_by_its_name() {
        let dir = tempfile::tempdir().unwrap();
        // The name lies both ways.
        let png_named_jpg = image(dir.path(), "cover.jpg", PNG);
        let jpeg_named_png = image(dir.path(), "cover.png", JPEG);
        assert_eq!(
            run_arg::<CoverArg>(&["--cover", &png_named_jpg])
                .unwrap()
                .0
                .unwrap()
                .kind(),
            CoverKind::Png
        );
        assert_eq!(
            run_arg::<CoverArg>(&["--cover", &jpeg_named_png])
                .unwrap()
                .0
                .unwrap()
                .kind(),
            CoverKind::Jpeg
        );
        assert_eq!(run_arg::<CoverArg>(&[]), Ok(CoverArg(None)));
    }

    #[test]
    fn a_file_that_cannot_be_a_cover_is_a_usage_error_before_anything_is_sent() {
        let dir = tempfile::tempdir().unwrap();
        let gif = image(dir.path(), "cover.jpg", b"GIF89a....");
        let empty = image(dir.path(), "empty.png", b"");
        let missing = dir.path().join("nope.jpg");
        let missing = missing.to_str().unwrap();
        let directory = dir.path().to_str().unwrap();
        for (path, wanted) in [
            (gif.as_str(), "is not a JPEG or PNG image"),
            (empty.as_str(), "is not a JPEG or PNG image"),
            (missing, "cannot be read"),
            (directory, "is not a file"),
        ] {
            let text = usage_error(&["recordings", "set", "--cover", path, "1b2c3d4e"]);
            assert!(text.contains(wanted), "{path}: {text}");
        }
    }

    #[test]
    fn a_cover_over_the_cap_is_refused_at_parse_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.jpg");
        let file = std::fs::File::create(&path).unwrap();
        let mut head = JPEG.to_vec();
        head.resize(8, 0);
        (&file).write_all(&head).unwrap();
        file.set_len(CoverKind::MAX_BYTES as u64 + 1).unwrap();
        let text = usage_error(&[
            "recordings",
            "set",
            "--cover",
            path.to_str().unwrap(),
            "1b2c3d4e",
        ]);
        assert!(text.contains("is larger than 20 MB"), "{text}");
        // At the cap it is a cover.
        file.set_len(CoverKind::MAX_BYTES as u64).unwrap();
        assert!(run_arg::<CoverArg>(&["--cover", path.to_str().unwrap()]).is_ok());
    }

    #[test]
    fn the_help_says_what_each_option_is_and_how_to_name_the_recording() {
        let text = help(&["recordings", "set", "--help"]);
        // The id under "Available positional items", the options (with `--help`) under
        // "Available options": not under a heading made of a struct's doc comment.
        for heading in ["Available positional items:", "Available options:"] {
            assert!(text.contains(heading), "{heading}: {text}");
        }
        let rows = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for wanted in [
            "--title=TITLE What the recording is called",
            "--artist=ARTIST Who made it",
            "--genre=GENRE Its genre",
            "--date=DATE The day it is published under, as YYYY-MM-DD",
            "--description=TEXT A description, which may run over lines",
            "--cover=FILE A cover image: a JPEG or PNG of at most 20 MB",
            "ID The recording: its id from `mdma recordings list` (the 8 characters after `id`), or enough of its start to be unique",
            "-h, --help",
        ] {
            assert!(rows.contains(wanted), "{wanted}: {text}");
        }
        for wanted in ["mdma recordings list", "mdma recordings set"] {
            assert!(text.contains(wanted), "{wanted}: {text}");
        }
    }

    // ---- the request -----------------------------------------------------------------------

    fn args(build: impl FnOnce(&mut SetArgs)) -> SetArgs {
        let mut args = SetArgs {
            title: TitleArg(None),
            artist: ArtistArg(None),
            genre: GenreArg(None),
            date: DateArg(None),
            description: DescriptionArg(None),
            cover: CoverArg(None),
            id: RecordingRefArg(prefix("1b2c3d4e")),
        };
        build(&mut args);
        args
    }

    #[test]
    fn the_arguments_make_a_request_of_the_fields_given_and_the_cover_apart() {
        let dir = tempfile::tempdir().unwrap();
        let cover: CoverFile = image(dir.path(), "c.png", PNG).parse().unwrap();
        let request = args(|a| {
            a.title = TitleArg(Some("Friday".parse().unwrap()));
            a.date = DateArg(Some("2026-03-14".parse().unwrap()));
            a.cover = CoverArg(Some(cover.clone()));
        })
        .request()
        .unwrap();
        assert_eq!(request.recording, prefix("1b2c3d4e"));
        assert_eq!(request.fields.title, Some("Friday".parse().unwrap()));
        assert_eq!(request.fields.date, Some("2026-03-14".parse().unwrap()));
        assert_eq!(request.fields.artist, None);
        assert_eq!(request.fields.cover, None, "a hash only once uploaded");
        assert_eq!(request.cover, Some(cover));
    }

    #[test]
    fn a_cover_alone_is_a_request_and_nothing_at_all_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let cover: CoverFile = image(dir.path(), "c.jpg", JPEG).parse().unwrap();
        assert!(args(|a| a.cover = CoverArg(Some(cover))).request().is_ok());
        assert_eq!(
            failure_text(args(|_| {}).request()),
            "nothing to set: give at least one of --title, --artist, --genre, --date, --description, --cover"
        );
    }

    // ---- naming the recording --------------------------------------------------------------

    #[test]
    fn an_id_prefix_names_the_one_recording_it_starts() {
        let (one, two) = (
            id(0x1b2c_3d4e_0000_4000_8000_0000_0000_0001),
            id(0xaa00_0000_0000_4000_8000_0000_0000_0002),
        );
        let recordings = [recording(one), recording(two)];
        assert_eq!(resolve(&recordings, &prefix("1b2c3d4e")).unwrap(), one);
        assert_eq!(resolve(&recordings, &prefix("1b2c")).unwrap(), one);
        assert_eq!(
            resolve(&recordings, &one.to_string().parse().unwrap()).unwrap(),
            one,
            "the whole id"
        );
        assert_eq!(resolve(&recordings, &prefix("aa00")).unwrap(), two);
    }

    #[test]
    fn a_prefix_that_starts_none_or_several_says_so() {
        let (one, two) = (
            id(0x1b2c_3d4e_0000_4000_8000_0000_0000_0001),
            id(0x1b2c_3d4f_0000_4000_8000_0000_0000_0002),
        );
        let recordings = [recording(one), recording(two)];
        assert_eq!(
            failure_text(resolve(&recordings, &prefix("ffff"))),
            "no recording has an id starting with ffff; `mdma recordings list` shows them"
        );
        let text = failure_text(resolve(&recordings, &prefix("1b2c")));
        assert_eq!(
            text,
            format!(
                "1b2c starts 2 recordings ({one}, {two}); give more of the id, as `mdma recordings list` shows it"
            )
        );
        assert_eq!(
            failure_text(resolve(&[], &prefix("1b2c"))),
            "no recording has an id starting with 1b2c; `mdma recordings list` shows them"
        );
    }

    // ---- the node --------------------------------------------------------------------------

    fn fields() -> RecordingMetadata {
        RecordingMetadata {
            title: Some("Friday".parse().unwrap()),
            cover: Some(RecordingCover(
                CanonicalHash::try_from(ContentHash::new(format!("sha256:{}", "cd".repeat(32))))
                    .unwrap(),
            )),
            ..RecordingMetadata::default()
        }
    }

    /// Ask a fake recordings source, which answers with `answer`, to state `fields` about `id(7)`;
    /// the outcome and the requests the source got.
    fn set_against(
        answer: impl Fn(RecordingsRequest) -> SourceResponse + Send + 'static,
    ) -> (Result<()>, Vec<RecordingsRequest>) {
        let dir = tempfile::tempdir().unwrap();
        let received = fake_source_answering(
            dir.path(),
            "usb",
            &[Capability::Recordings],
            move |request| match request {
                SourceRequest::Recordings(request) => answer(request),
                other => panic!("the CLI asked for something else: {other:?}"),
            },
        );
        let (name, source) = source_with(
            &ctx_with_sources(dir.path()),
            Capability::Recordings,
            Some(SET_TIMEOUT),
        )
        .unwrap();
        let outcome = set_on_node(&source, &name, id(7), fields());
        let requests = received
            .try_iter()
            .map(|bytes| match serde_json::from_slice(&bytes).unwrap() {
                SourceRequest::Recordings(request) => request,
                other => panic!("not a recordings request: {other:?}"),
            })
            .collect();
        (outcome, requests)
    }

    #[test]
    fn the_fields_go_to_the_recordings_source_as_one_set_metadata() {
        let (outcome, requests) = set_against(|request| match request {
            RecordingsRequest::SetMetadata { id, .. } => {
                SourceResponse::Recordings(RecordingsResponse::MetadataSet { id })
            }
            other => panic!("unexpected {other:?}"),
        });
        outcome.unwrap();
        assert_eq!(
            requests,
            [RecordingsRequest::SetMetadata {
                id: id(7),
                fields: fields()
            }]
        );
    }

    #[test]
    fn a_refusal_from_the_node_is_the_failure_and_says_why() {
        let (outcome, _) = set_against(|_| {
            SourceResponse::Recordings(RecordingsResponse::MetadataRefused {
                error: recordings_protocol::MetadataError::RecordingNotFound { id: id(7) },
            })
        });
        assert_eq!(
            failure_text(outcome),
            format!("no recording has the id {}", id(7))
        );
    }

    #[test]
    fn a_node_that_predates_set_metadata_refuses_it_as_unsupported() {
        let (outcome, _) = set_against(|_| {
            SourceResponse::Error(source_protocol::SourceError::unsupported(
                "unparseable request: unknown variant `SetMetadata`",
            ))
        });
        let text = failure_text(outcome);
        assert!(text.contains("SetMetadata"), "{text}");
    }

    #[test]
    fn what_was_stated_is_named_by_its_options() {
        assert_eq!(stated(&fields()), "title, cover");
        assert_eq!(stated(&RecordingMetadata::default()), "");
    }

    // ---- the cover upload ------------------------------------------------------------------

    /// A console that answers one request with `status` and `body`; the address to ask it at
    /// (as `node`) and the request it read, head and body.
    fn console_answering(
        status: &'static str,
        body: String,
    ) -> (String, std::thread::JoinHandle<(String, Vec<u8>)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let node = listener.local_addr().unwrap().to_string();
        let served = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut received = Vec::new();
            let mut chunk = [0u8; 4096];
            let (head, length) = loop {
                let n = stream.read(&mut chunk).unwrap();
                received.extend_from_slice(&chunk[..n]);
                if let Some(end) = received.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&received[..end]).to_string();
                    let length = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    break (head, length);
                }
            };
            let body_start = received.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
            while received.len() < body_start + length {
                let n = stream.read(&mut chunk).unwrap();
                received.extend_from_slice(&chunk[..n]);
            }
            let reply = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
            (head, received[body_start..].to_vec())
        });
        (node, served)
    }

    fn client() -> reqwest::blocking::Client {
        // The console is on this machine: no proxy from the environment may stand in between.
        reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
    }

    #[test]
    fn a_console_that_predates_the_route_is_told_to_be_updated() {
        let dir = tempfile::tempdir().unwrap();
        let cover: CoverFile = image(dir.path(), "c.jpg", JPEG).parse().unwrap();
        for status in ["404 Not Found", "405 Method Not Allowed"] {
            // Not JSON, as an old console's fallback page is.
            let (node, served) = console_answering(status, "<html>no</html>".to_string());
            let text = failure_text(upload_cover(&client(), &node, &cover));
            served.join().unwrap();
            assert_eq!(
                text,
                format!("the node's console does not take covers (HTTP {status}); update it")
            );
        }
    }

    #[test]
    fn a_refusal_that_is_not_json_says_the_status() {
        let dir = tempfile::tempdir().unwrap();
        let cover: CoverFile = image(dir.path(), "c.jpg", JPEG).parse().unwrap();
        let (node, served) = console_answering("502 Bad Gateway", "upstream down".to_string());
        let text = failure_text(upload_cover(&client(), &node, &cover));
        served.join().unwrap();
        assert_eq!(text, "the console refused the cover (HTTP 502 Bad Gateway)");
    }

    #[test]
    fn the_cover_is_put_to_the_console_and_the_hash_it_answers_is_the_fact() {
        let dir = tempfile::tempdir().unwrap();
        let cover: CoverFile = image(dir.path(), "c.png", PNG).parse().unwrap();
        let hash = format!("sha256:{}", "ab".repeat(32));
        let (node, served) = console_answering(
            "201 Created",
            serde_json::json!({"hash": hash, "kind": "image/png", "created": true}).to_string(),
        );
        let fact = upload_cover(&client(), &node, &cover).unwrap();
        assert_eq!(fact.0.as_str(), hash);
        let (head, body) = served.join().unwrap();
        assert!(
            head.starts_with("PUT /api/recordings/covers HTTP/1.1"),
            "{head}"
        );
        assert!(
            head.to_ascii_lowercase()
                .contains("content-type: image/png"),
            "{head}"
        );
        assert_eq!(body, PNG);
    }

    #[test]
    fn a_refusal_from_the_console_is_the_failure_with_its_reason() {
        let dir = tempfile::tempdir().unwrap();
        let cover: CoverFile = image(dir.path(), "c.jpg", JPEG).parse().unwrap();
        let (node, served) = console_answering(
            "415 Unsupported Media Type",
            serde_json::json!({"error": "a cover must be a JPEG or a PNG image"}).to_string(),
        );
        let text = failure_text(upload_cover(&client(), &node, &cover));
        served.join().unwrap();
        assert_eq!(
            text,
            "the console refused the cover (HTTP 415 Unsupported Media Type): a cover must be a JPEG or a PNG image"
        );
    }

    #[test]
    fn an_answer_without_a_full_hash_is_an_error_not_a_fact() {
        let dir = tempfile::tempdir().unwrap();
        let cover: CoverFile = image(dir.path(), "c.jpg", JPEG).parse().unwrap();
        for body in [
            serde_json::json!({"hash": "sha256:9fb4105e"}),
            serde_json::json!({"nothing": 1}),
        ] {
            let (node, served) = console_answering("200 OK", body.to_string());
            assert!(upload_cover(&client(), &node, &cover).is_err());
            served.join().unwrap();
        }
    }

    #[test]
    fn a_cover_that_changed_after_it_was_looked_at_is_not_sent() {
        let dir = tempfile::tempdir().unwrap();
        let path = image(dir.path(), "c.jpg", JPEG);
        let cover: CoverFile = path.parse().unwrap();
        std::fs::write(&path, b"GIF89a").unwrap();
        let text = failure_text(cover.read().map(|_| ()));
        assert!(text.contains("changed while it was being read"), "{text}");
    }
}
