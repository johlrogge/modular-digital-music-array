//! MDMA CLI - Command line interface for mdma services
//!
//! Connects to services via gateway (single address) or direct IPC.

#![deny(clippy::exit)]

/// Admin commands (service mode, reboot)
#[hicli::group]
mod admin;
mod args;
mod backfill;
mod background;
/// The bin: tracks, playlists and recordings you removed, in one list
///
/// `ls` shows what is in it; `restore` takes an item out, `purge` deletes one for good and
/// `empty` deletes everything for good. A track's audio is deleted but its facts are kept.
///
/// # Examples
///
/// ```sh
/// mdma bin ls
/// mdma bin restore 3fa9c1
/// mdma bin purge 3fa9c1
/// mdma bin empty --yes
/// ```
#[hicli::group]
mod bin;
/// Pioneer CDJ sticks
///
/// Makes USB sticks the CDJ-2000/NXS players play without rekordbox.
///
/// # Examples
///
/// ```sh
/// mdma cdj stick friday-set --to /run/media/me/CDJ
/// ```
#[hicli::group]
mod cdj;
mod completions;
mod ctx;
mod duration;
mod editor;
/// Add or retract metadata facts on a track
#[hicli::group]
mod fact;
mod fact_filter;
mod import_view;
/// Inbox management commands
#[hicli::group]
mod inbox;
mod interrupt;
/// Library maintenance commands
#[hicli::group]
mod library;
mod local_complete;
/// Find and choose the MDMA node to talk to
#[hicli::group]
mod node;
mod origins;
mod output;
/// Playback control commands
#[hicli::group]
mod playback;
/// Manage playlists
#[hicli::group]
mod playlist;
mod plays;
mod preview;
/// Queue management (feeds deck A)
#[hicli::group]
mod queue;
mod recording_bin;
mod recording_card;
mod recording_export;
mod recording_set;
/// Recordings the node holds, imported from recorders
///
/// Lists the recordings and their files, imports a recorder's card, names and describes a
/// recording, exports one as a normalized file for sharing, and moves one to the bin and back.
/// `list` shows each recording's id, which `set`, `export`, `delete` and `restore` take.
///
/// # Examples
///
/// ```sh
/// mdma recordings list
/// mdma recordings import
/// mdma recordings set 1b2c3d4e --title "Friday night"
/// mdma recordings export 1b2c3d4e
/// mdma recordings delete 1b2c3d4e
/// mdma recordings restore 1b2c3d4e
/// ```
#[hicli::group]
mod recordings;
/// Export tracks for Pioneer Rekordbox
///
/// Downloads audio files and generates rekordbox.xml for import
/// via Rekordbox File -> Import Library.
///
/// # Examples
///
/// ```sh
/// mdma rekordbox export --playlist my-set
/// mdma search --artist CBL | mdma rekordbox export
/// ```
#[hicli::group]
mod rekordbox;
mod rekordbox_exchange;
mod rekordbox_stick;
/// Local copy of the node's facts, kept for offline use
///
/// Synced in the background; `status` shows it and `reset` deletes it.
#[hicli::group]
mod replica;
/// Search for tracks
///
/// Filter with options such as --artist, --bpm or --key, or give a free-text query
/// that is applied to all text fields. Give `-` to read hashes from stdin and keep
/// only the tracks among them (stdin is read only for `-`; no hashes on stdin matches
/// nothing, or everything with --not); --not inverts the result.
///
/// # Examples
///
/// ```sh
/// mdma search --bpm 120..130
/// mdma search --bpm 120..130 | mdma mark -
/// mdma playlist get friday | mdma search --genre=Techno -
/// ```
#[hicli::group]
mod search;
mod seek;
mod self_update;
/// Music source management
///
/// Per-source commands: mdma source <SOURCE-NAME> <COMMAND>
///
/// Run 'mdma source <SOURCE-NAME> --help' for the commands.
/// 'list' is reserved and cannot be a source name.
///
/// # Examples
///
/// ```sh
/// mdma source list
/// mdma source bandcamp sync
/// ```
#[hicli::group(args = crate::source::SourceArg)]
mod source;
mod stdin;
mod subscribe;
#[cfg(test)]
mod test_support;
mod tracks;
mod transfer;
mod upload_plan;
mod upload_send;
/// Removable media: USB devices and recorder cards
///
/// Lists what is attached and what a recorder's card holds, registers a card, imports the music
/// of a drive (plan first, then copy) and makes a medium safe to unplug.
///
/// # Examples
///
/// ```sh
/// mdma usb devices
/// mdma usb show DR-40X
/// mdma usb import MUSIC --dry-run
/// mdma usb eject MUSIC
/// ```
#[hicli::group]
mod usb;
mod usb_import;
/// Waveform envelopes for cdj-media
///
/// Computed locally from audio files; no node is needed.
///
/// # Examples
///
/// ```sh
/// mdma waveform analyse track.aiff --out waveforms
/// ```
#[hicli::group]
mod waveform;

use ctx::Ctx;

// The hicli command tree.
fn app() -> hicli::App<ctx::Globals, ctx::Ctx> {
    hicli::app! {
        globals: ctx::globals(),
        commands: [
            tracks::ping, tracks::status, tracks::list, tracks::get, tracks::facts,
            search, inbox, source, playback, queue, tracks::sort, subscribe::subscribe,
            transfer::upload, transfer::export, rekordbox, playlist, library,
            tracks::mark, tracks::unmark, tracks::marked, fact, tracks::view,
            completions::generate_completions, admin, node, replica, plays::plays, usb,
            recordings, self_update::self_update, waveform, cdj, bin,
        ]
    }
    // Fixed, so usage reads `mdma ...` however the binary was invoked (a
    // symlink, `cargo test`) and the tests see what `run` prints.
    .bin_name("mdma")
    .about("MDMA CLI - Control the music services")
    .version(env!("CARGO_PKG_VERSION"))
}

fn main() -> std::process::ExitCode {
    cli_base::init();

    // What `App::run` does with the process arguments, spelled out so the command
    // that ran is known afterwards.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = background::parse_command(&args);
    // What a failure to reach the node says needed it: the command path as typed.
    let needed_by = ctx::needed_by(command.as_ref().map(|ran| ran.path.as_slice()));
    // The node is resolved once, on first use, so only commands that talk to
    // one resolve it.
    // The environment is read once, here.
    let env = mdma_client::ClientEnv::from_process();
    let code = app().run_with_args(args, |globals| {
        Ok(Ctx::needed_by(needed_by.clone(), globals, env.clone()))
    });
    // Once, here, for every command that ran (any exit code but 2, a usage error):
    // start a detached sync if the replica is stale or the command wrote. It never
    // waits, and never runs inside a command.
    if let (true, Some(command)) = (code != 2, command) {
        background::after_command(&command, &env);
    }
    std::process::ExitCode::from(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{help, parse, parse_cli, parses, usage_error};

    /// Stdin is read only when `-` is given, by every command that reads it: each of
    /// these is a usage error without the `-`, and parses with it.
    #[test]
    fn stdin_only_commands_need_a_dash() {
        let cases: [&[&str]; 9] = [
            &["sort", "title", "-a"],
            &["view", "--hash"],
            &["queue", "replace"],
            &["export", "--format", "wav"],
            &["playlist", "contains"],
            &["playlist", "contains", "--all"],
            &["playlist", "new", "set"],
            &["playlist", "append", "set"],
            &["playlist", "replace", "set"],
        ];
        for argv in cases {
            let err = usage_error(argv);
            assert!(err.contains('-'), "{argv:?}: {err}");
            let mut with_dash = argv.to_vec();
            with_dash.push("-");
            parses(&with_dash);
        }
    }

    /// Every command that takes track hashes accepts `-` for hashes on stdin.
    #[test]
    fn hash_commands_accept_a_dash_for_stdin() {
        let cases: [&[&str]; 10] = [
            &["get", "-"],
            &["facts", "-"],
            &["facts", "--include=BPM", "-"],
            &["facts", "-", "--exclude=TrackStarted"],
            &["library", "track", "delete", "-"],
            &["library", "track", "restore", "-"],
            &["fact", "add", "--field", "title", "--value", "x", "-"],
            &["fact", "retract", "--field", "title", "--value", "x", "-"],
            &["fact", "add", "-", "--field", "title", "--value", "x"],
            &["queue", "remove", "-"],
        ];
        for argv in cases {
            parses(argv);
        }
        // Still a hash, still validated.
        usage_error(&["get", "xyz"]);
        // Nothing at all is a usage error that names both spellings and says how to
        // read stdin, for every command that takes a hash.
        for argv in [
            &["get"][..],
            &["facts"],
            &["fact", "add", "--field", "title", "--value", "x"],
        ] {
            let err = usage_error(argv);
            let hint = "`-` reads hashes from stdin";
            assert!(err.contains(hint), "{argv:?}: {err}");
        }
        // The hint is shared, so it names no one command.
        let err = usage_error(&["queue", "next"]);
        assert!(!err.contains("mdma facts"), "{err}");
    }

    /// The hash is required, so the usage line must not show it as optional.
    #[test]
    fn facts_help_shows_the_hash_as_required() {
        let text = crate::test_support::help(&["facts", "--help"]);
        assert!(text.contains("<HASH|->"), "{text}");
        assert!(!text.contains("[<HASH|->]"), "{text}");
    }

    #[test]
    fn socket_flags_are_parsed_as_options() {
        // A flag wins over any variable, so the environment cannot change these.
        let socket = parse_cli(&["--socket", "ipc:///tmp/lib.sock", "ping"])
            .expect("valid args")
            .0
            .socket;
        assert_eq!(socket.0.as_deref(), Some("ipc:///tmp/lib.sock"));
        let playback = parse_cli(&["--playback-socket", "ipc:///tmp/pb.sock", "ping"])
            .expect("valid args")
            .0
            .playback_socket;
        assert_eq!(playback.0.as_deref(), Some("ipc:///tmp/pb.sock"));
        let sources = parse_cli(&["--sources-dir", "/tmp/sources", "ping"])
            .expect("valid args")
            .0
            .sources_dir;
        assert_eq!(sources.0, Some(std::path::PathBuf::from("/tmp/sources")));
    }

    #[test]
    fn hash_arguments_are_validated_at_parse_time() {
        for cmd in ["get", "facts"] {
            for bad in ["abcd123", "ABCD1234", "sha256:abc", "xyz"] {
                let e = usage_error(&[cmd, bad]);
                assert!(e.contains("not a content hash"), "{cmd} {bad}: {e}");
            }
            for good in ["abcd1234", "sha256:abcd1234", "0123456789abcdef"] {
                assert!(parse(&[cmd, good]).is_ok(), "{cmd} {good}");
            }
        }
    }

    #[test]
    fn node_flag_is_checked_at_parse_time() {
        for bad in ["host:notaport", "host:0", "host:99999", "", ":5555"] {
            usage_error(&["--node", bad, "node", "show"]);
        }
        for (good, port) in [("host", None), ("host:5555", Some(5555))] {
            let (globals, _) = parse_cli(&["--node", good, "node", "show"]).unwrap();
            let spec = globals.node.0.unwrap();
            assert_eq!((spec.host(), spec.port()), ("host", port), "{good}");
        }
    }

    #[test]
    fn app_parses_the_smoke_list() {
        let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let zip = tempfile::NamedTempFile::new().expect("temp file");
        std::fs::write(zip.path(), b"PK\x03\x04").expect("write zip magic");
        let zip = zip.path().to_str().expect("utf-8 path").to_string();

        let smoke: Vec<(Vec<&str>, Vec<&str>)> = vec![
            (vec!["ping"], vec!["ping"]),
            (vec!["status"], vec!["status"]),
            (vec!["list"], vec!["list"]),
            (vec!["list", "--limit", "3"], vec!["list"]),
            (vec!["--facts=node", "list"], vec!["list"]),
            (vec!["search", "--facts", "replica", "jazz"], vec!["search"]),
            (vec!["get", "abcd1234"], vec!["get"]),
            (vec!["facts", "abcd1234"], vec!["facts"]),
            (vec!["search"], vec!["search"]),
            (vec!["search", "--artist", "CBL", "jazz"], vec!["search"]),
            (
                vec!["search", "fact-values-for", "genre"],
                vec!["search", "fact-values-for"],
            ),
            (vec!["inbox", "list"], vec!["inbox", "list"]),
            (vec!["inbox", "delete", "a.mp3"], vec!["inbox", "delete"]),
            (vec!["inbox", "ingest", "a.mp3"], vec!["inbox", "ingest"]),
            (vec!["inbox", "ingest-all"], vec!["inbox", "ingest-all"]),
            (vec!["source", "list"], vec!["source", "list"]),
            (vec!["source", "bandcamp", "sync"], vec!["source", "sync"]),
            (
                vec!["source", "bandcamp", "import-playlist", "--dry-run", "slug"],
                vec!["source", "import-playlist"],
            ),
            (vec!["playback", "start"], vec!["playback", "start"]),
            (vec!["playback", "stop"], vec!["playback", "stop"]),
            (vec!["playback", "pause"], vec!["playback", "pause"]),
            (vec!["playback", "resume"], vec!["playback", "resume"]),
            (vec!["playback", "skip"], vec!["playback", "skip"]),
            (vec!["playback", "now"], vec!["playback", "now"]),
            (vec!["playback", "session"], vec!["playback", "session"]),
            (vec!["playback", "outputs"], vec!["playback", "outputs"]),
            (
                vec!["playback", "set-output", "dev"],
                vec!["playback", "set-output"],
            ),
            (
                vec!["playback", "get-output"],
                vec!["playback", "get-output"],
            ),
            (vec!["playback", "mute"], vec!["playback", "mute"]),
            (vec!["playback", "unmute"], vec!["playback", "unmute"]),
            (vec!["queue", "next", "-"], vec!["queue", "next"]),
            (vec!["queue", "append", "abcd1234"], vec!["queue", "append"]),
            (vec!["queue", "list"], vec!["queue", "list"]),
            (vec!["queue", "clear"], vec!["queue", "clear"]),
            (vec!["queue", "remove", "-"], vec!["queue", "remove"]),
            (vec!["queue", "replace", "-"], vec!["queue", "replace"]),
            (vec!["queue", "edit"], vec!["queue", "edit"]),
            (vec!["sort", "title", "-a", "-"], vec!["sort"]),
            (vec!["subscribe"], vec!["subscribe"]),
            (vec!["upload", zip.as_str()], vec!["upload"]),
            (
                vec!["export", "--format", "wav", "--output", "out", "-"],
                vec!["export"],
            ),
            (
                vec!["rekordbox", "export", "--playlist", "set"],
                vec!["rekordbox", "export"],
            ),
            (
                vec!["rekordbox", "export", "-"],
                vec!["rekordbox", "export"],
            ),
            (
                vec!["rekordbox", "import", manifest],
                vec!["rekordbox", "import"],
            ),
            (vec!["playlist", "list"], vec!["playlist", "list"]),
            (vec!["playlist", "get", "-"], vec!["playlist", "get"]),
            (
                vec!["playlist", "contains", "--all", "-"],
                vec!["playlist", "contains"],
            ),
            (vec!["playlist", "new", "set", "-"], vec!["playlist", "new"]),
            (
                vec!["playlist", "append", "set", "-"],
                vec!["playlist", "append"],
            ),
            (
                vec!["playlist", "replace", "set", "-"],
                vec!["playlist", "replace"],
            ),
            (vec!["playlist", "edit", "set"], vec!["playlist", "edit"]),
            (
                vec!["playlist", "remove", "set"],
                vec!["playlist", "remove"],
            ),
            (
                vec!["playlist", "rename", "old", "new"],
                vec!["playlist", "rename"],
            ),
            (
                vec!["library", "reindex-covers"],
                vec!["library", "reindex-covers"],
            ),
            (
                vec!["library", "track", "delete", "abcd1234"],
                vec!["library", "track", "delete"],
            ),
            (
                vec!["library", "track", "restore", "abcd1234"],
                vec!["library", "track", "restore"],
            ),
            (
                vec!["library", "track", "replace", "abcd1234", "/tmp/new.flac"],
                vec!["library", "track", "replace"],
            ),
            (
                vec!["library", "track", "orphans"],
                vec!["library", "track", "orphans"],
            ),
            (
                vec!["library", "identity", "backfill", "--pcm"],
                vec!["library", "identity", "backfill"],
            ),
            (
                vec!["library", "identity", "status"],
                vec!["library", "identity", "status"],
            ),
            (
                vec!["library", "identity", "cancel"],
                vec!["library", "identity", "cancel"],
            ),
            (vec!["library", "dedup"], vec!["library", "dedup"]),
            (
                vec!["library", "dedup", "--apply"],
                vec!["library", "dedup"],
            ),
            (
                vec!["library", "dedup", "merge", "abcd1234", "bcde2345"],
                vec!["library", "dedup", "merge"],
            ),
            (vec!["library", "archive"], vec!["library", "archive"]),
            (
                vec!["library", "archive", "empty", "-y"],
                vec!["library", "archive", "empty"],
            ),
            (vec!["mark"], vec!["mark"]),
            (vec!["mark", "banger"], vec!["mark"]),
            (vec!["mark", "liked"], vec!["mark"]),
            (vec!["unmark"], vec!["unmark"]),
            (vec!["unmark", "banger"], vec!["unmark"]),
            (vec!["marked"], vec!["marked"]),
            (vec!["marked", "banger"], vec!["marked"]),
            (vec!["bookmark"], vec!["mark"]),
            (vec!["bookmark", "banger"], vec!["mark"]),
            (vec!["bookmarks"], vec!["marked"]),
            (
                vec![
                    "fact", "add", "--field", "year", "--value", "2020", "abcd1234",
                ],
                vec!["fact", "add"],
            ),
            (
                vec![
                    "fact", "retract", "--field", "year", "--value", "2020", "abcd1234",
                ],
                vec!["fact", "retract"],
            ),
            (vec!["view", "--title", "--hash", "-"], vec!["view"]),
            (
                vec!["generate-completions", "bash"],
                vec!["generate-completions"],
            ),
            (
                vec!["admin", "service-mode", "status"],
                vec!["admin", "service-mode", "status"],
            ),
            (
                vec!["admin", "service-mode", "enable"],
                vec!["admin", "service-mode", "enable"],
            ),
            (
                vec!["admin", "service-mode", "disable"],
                vec!["admin", "service-mode", "disable"],
            ),
            (vec!["admin", "boot-health"], vec!["admin", "boot-health"]),
            (vec!["admin", "reboot", "--force"], vec!["admin", "reboot"]),
            (vec!["usb", "devices"], vec!["usb", "devices"]),
            (vec!["usb", "show", "DR-40X"], vec!["usb", "show"]),
            (vec!["recordings", "list"], vec!["recordings", "list"]),
            (
                vec!["recordings", "list", "--json"],
                vec!["recordings", "list"],
            ),
            (
                vec!["cdj", "stick", "set", "--to", "/mnt/cdj", "--dry-run"],
                vec!["cdj", "stick"],
            ),
            (vec!["self-update"], vec!["self-update"]),
            (
                vec!["self-update", "--check", "0.55.0"],
                vec!["self-update"],
            ),
            (vec!["plays", "abcd1234"], vec!["plays"]),
            (vec!["plays", "-"], vec!["plays"]),
            (vec!["plays", "--recent", "10"], vec!["plays"]),
            (vec!["node", "list"], vec!["node", "list"]),
            (vec!["node", "select", "host"], vec!["node", "select"]),
            (vec!["node", "forget"], vec!["node", "forget"]),
            (
                vec!["--node", "host:5555", "node", "show"],
                vec!["node", "show"],
            ),
        ];
        for (argv, path) in smoke {
            assert_eq!(parses(&argv), path, "{argv:?}");
        }
    }

    #[test]
    fn app_rejects() {
        let rejected: &[&[&str]] = &[
            &["sort", "title", "-"],
            &["sort", "title", "-a", "-d", "-"],
            &["view", "-"],
            &["playlist", "contains", "--all", "--no", "-"],
            &["export", "--format", "wav", "--lossy-format", "wav", "-"],
            &["library", "archive", "--yes"],
            &["library", "dedup", "merge", "aaaaaaaa"],
            &["search", "--added", "-7"],
            &["get", "xyz"],
            &["bandcamp", "playlists"],
            &["usb", "show"],
        ];
        for argv in rejected {
            usage_error(argv);
        }
    }

    #[test]
    fn run_exits_zero_for_version_and_two_for_any_parse_failure() {
        let run = |args: &[&str]| {
            app().run_with_args(args.iter().copied(), |globals| {
                Ok(Ctx::with_target(globals, node_discovery::Target::LocalIpc))
            })
        };
        assert_eq!(run(&["--version"]), 0);
        assert_eq!(run(&["get", "xyz"]), 2);
        assert_eq!(run(&["frobnicate"]), 2);
    }

    #[test]
    fn run_exits_one_when_the_service_cannot_be_reached() {
        let dir = tempfile::tempdir().expect("temp dir");
        let socket = format!("ipc://{}/none.sock", dir.path().display());
        let code = app().run_with_args(["--socket", socket.as_str(), "ping"], |globals| {
            Ok(Ctx::with_target(globals, node_discovery::Target::LocalIpc))
        });
        assert_eq!(code, 1);
    }

    #[test]
    fn run_exits_one_when_an_admin_command_cannot_reach_the_node() {
        let (target, _, _guard) = crate::test_support::dead_node();
        let code = app().run_with_args(["admin", "service-mode", "status"], move |globals| {
            Ok(Ctx::with_target(globals, target))
        });
        assert_eq!(code, 1);
    }

    #[test]
    fn version_flag_reports_the_package_version() {
        // run_with_args prints to the real stdout, so the text is read from the
        // parse outcome.
        assert_eq!(
            help(&["--version"]).trim(),
            format!("Version: {}", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn help_lists_the_commands_but_not_hidden_ones() {
        let top = help(&["--help"]);
        for command in ["ping", "search", "source", "library", "node"] {
            assert!(top.contains(command), "missing {command} in {top}");
        }
        assert!(!top.contains("generate-completions"), "hidden: {top}");
        assert!(!top.contains("bookmark"), "alias shown: {top}");
    }

    fn complete(words: &[&str]) -> Vec<String> {
        app().complete(words.iter().copied())
    }

    #[test]
    fn fact_retract_origin_and_subscribe_topic_complete_their_known_values() {
        // Origins also come from the replica: none, in an environment with nowhere.
        let env = mdma_client::ClientEnv::nowhere();
        let origins = |typed: &str| -> Vec<String> {
            fact::complete_origins_in(&env, typed)
                .into_iter()
                .map(|(origin, _)| origin)
                .collect()
        };
        assert_eq!(origins(""), ["User", "Rekordbox", "Upload"]);
        assert_eq!(origins("Re"), ["Rekordbox"]);
        assert_eq!(
            complete(&["subscribe", "--topic", "playback/track_s"]),
            ["playback/track_started", "playback/track_stopped"]
        );
    }

    #[test]
    fn source_names_complete_from_the_local_sources_directory() {
        let dir = tempfile::tempdir().expect("temp dir");
        for file in ["bandcamp.sock", "beatport.sock", "notes.txt"] {
            std::fs::write(dir.path().join(file), b"").expect("file");
        }
        // Only the sources directory, as `MDMA_SOURCES_DIR` would name it: the
        // replica's sources are not read.
        let env = mdma_client::ClientEnv {
            sources_dir: Some(dir.path().into()),
            ..mdma_client::ClientEnv::nowhere()
        };
        let names = |typed: &str| -> Vec<String> {
            crate::source::local_sources(&env, typed)
                .into_iter()
                .map(|(name, _)| name)
                .collect()
        };
        let (by_prefix, narrowed) = (names("b"), names("ban"));
        assert_eq!(by_prefix, ["bandcamp", "beatport"]);
        assert_eq!(narrowed, ["bandcamp"]);
    }

    #[test]
    fn examples_are_footers_not_details() {
        for argv in [
            &["rekordbox", "--help"][..],
            &["source", "--help"],
            &["search", "fact-values-for", "--help"],
            &["export", "--help"],
        ] {
            let text = help(argv);
            assert!(text.contains("Examples:"), "{argv:?}: {text}");
            assert!(!text.contains("```"), "{argv:?}: {text}");
        }
    }
}
