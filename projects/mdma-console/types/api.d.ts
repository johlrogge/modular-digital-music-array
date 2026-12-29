// The JSON shapes the console's server sends, as the JS reads them. Types only: this file is not
// served and not embedded (it is outside static/). Names follow the Rust types in
// projects/mdma-console/src/api/; those are pinned by Rust tests, and this file is to be generated
// from them (ts-rs) later. Until then, change both together.

/** The key of a track in all notations (library.rs ApiKey). */
export interface ApiKey {
  musical: string;
  camelot: string;
  open_key: string;
}

/** One track of GET /api/tracks (library.rs). Every key is always present; absent facts are null. */
export interface ApiTrack {
  /** "sha256:..." */
  hash: string;
  title: string | null;
  artist: string | null;
  album: string | null;
  track_number: number | null;
  disc: number | null;
  bpm: number | null;
  key: ApiKey | null;
  /** 1-10 */
  energy: number | null;
  duration_secs: number | null;
  /** ISO 8601 */
  added: string | null;
  /** Where to get its cover: `/covers/<hex>`, or the legacy `/cover/<track hash>`; null for none. */
  cover_url: string | null;
  /** Base of its spectrum routes, `/spectra/v1/<hex>` (add `/meta` or `/<level>/<tile>`); null when it has no AudioHash. The file may still be missing (404). */
  spectrum_url: string | null;
  /** The marks it carries live; "liked" for the default one. */
  marks: string[];
}

/**
 * GET `<spectrum_url>/meta` (spectra.rs; 404 when the node has no spectrum file for the track).
 * Tiles are GET `<spectrum_url>/<level>/<tile>` for `0 <= tile < levels[level].tiles`: an
 * `application/octet-stream` body of `entry_bytes * n` bytes, entry-major (per entry the peak,
 * then one energy code per band), `n <= tile_entries`. 400 for a malformed level or tile, 404
 * past the end. Both are immutable (cache for good).
 */
export interface SpectrumMeta {
  /** The file format version. */
  version: number;
  /** Entries a second at level 0. */
  per_second: number;
  sample_rate: number;
  frames: number;
  /** Entries at level 0. */
  entries: number;
  /** Entries in a full tile, at every level. */
  tile_entries: number;
  /** Bytes of an entry: 1 + bands. */
  entry_bytes: number;
  bands: number;
  /** Levels 0 to 8, finest first. */
  levels: SpectrumLevel[];
}

export interface SpectrumLevel {
  level: number;
  /** `per_second / 2^level` */
  per_second: number;
  entries: number;
  tiles: number;
}

/**
 * POST /api/tracks/{hash}/waveform (track_waveform.rs): compute this one track's spectrum now, ahead of
 * any running backfill. 202 `queued` (queued now, or earlier and not worked yet: poll the
 * spectrum's `/meta`, 404 until it is there); 200 `complete` (nothing more will be computed for
 * this track, nothing was queued: read the track's `spectrum_url`, which may still be null, e.g.
 * a track without a blob); 404 for an unknown track; 502 when the node is too old for it;
 * other refusals `{error}` with their own status.
 */
export interface ApiWaveformRequest {
  status: "queued" | "complete";
}

/**
 * One cue of GET /api/tracks/{hash}/timeline and of a cue edit's answer (timeline.rs ApiCue). Hot cues have a pad `index`
 * counted from 0 (0 = A). A loop always has `end_ms` (where it ends, after `at_ms`); a loop with an `index` is a hot loop in
 * that pad, one without is a memory loop (rekordbox's imported loops among them). Point cues have no `end_ms`.
 */
export interface ApiCue {
  at_ms: number;
  kind: "memory" | "hot" | "loop";
  label: string | null;
  index: number | null;
  end_ms?: number;
}

/**
 * The body of POST /api/tracks/{hash}/cue (grid.rs; editorLogic editRequest). `at_ms` is where the cue goes (the node takes the
 * nearest beat); with `to_ms` a memory or hot op saves a loop from `at_ms` to `to_ms` instead of a point cue (refused 422
 * `{error, reason: "empty_loop"}` when both are on one beat). `seen` echoes the cues shown (409 `cue_changed` when they no longer are).
 */
export type ApiCueEdit =
  | { op: "memory"; at_ms: number; to_ms?: number; seen: ApiCue[] }
  | { op: "hot"; slot: number; at_ms: number; to_ms?: number; seen: ApiCue[] }
  | { op: "delete"; target: "beat" | "memory" | { hot: number }; at_ms: number; seen: ApiCue[] }
  /** Make the cues that show yours (422 `nothing_to_adopt` or `no_grid`), or go back to rekordbox's (422 `not_adopted`); #250 C4. */
  | { op: "adopt" | "revert"; seen: ApiCue[] };

/**
 * Whose the cues that show are (#250 C4): the import's, or the user's; `from` and `at` when the user's were adopted from
 * rekordbox (`at_ms`: when, in ms since the Unix epoch). Every timeline, `/grid` and `/cue` reply carries it.
 */
export type ApiCueOwner = { by: "imported" } | { by: "user"; from?: "rekordbox"; at_ms?: number };

/** Where a beat grid came from (timeline.rs ApiGridSource). */
export type ApiGridSource = "rekordbox_stick" | "rekordbox_xml" | "unknown";

/** The beat grid of a timeline with its lines worked out (timeline.rs ApiGrid); every list is in ms, within the track. */
export interface ApiGrid {
  bpm: number;
  /** The tempo exactly, in hundredths of a BPM (an edit's expect). */
  bpm_hundredths: number;
  beats_per_bar: number;
  /** The stored anchor (beat 0), signed: negative when it lies before the track. */
  first_beat_ms: number;
  /** The exact tempo in billionths of a BPM and the exact anchor in nanoseconds (an edit's expect sends them back). */
  nano_bpm: number;
  first_beat_ns: number;
  /** The lattice index of beat 1 (an edit's expect names it with the anchor). */
  beat_one: number;
  /** Where beat 1 is (the time of lattice index beat_one); signed. */
  beat_one_ms: number;
  /** The musical beat number of beats_ms[0] counted from beat 1 (0: it is beat 1; negative: beats precede it); null without lines. */
  first_beat_number: number | null;
  /** Who the grid is by; null from a node that does not say. */
  by: "user" | "rekordbox" | "other" | null;
  /** How the grid was obtained; "unknown" is an older import without a method. */
  source: ApiGridSource;
  beats_ms: number[];
  bars_ms: number[];
  phrases_ms: number[];
}

/** GET /api/tracks/{hash}/timeline (timeline.rs ApiTimeline). `grid` is null without a beat grid. */
export interface ApiTimeline {
  duration_ms: number | null;
  cues: ApiCue[];
  grid: ApiGrid | null;
  /** Whose the cues are; absent from a node before #250 C4. */
  cue_owner?: ApiCueOwner;
  /** Your phrase starts, in beat order (`grid.phrases_ms` already has their lines). Always there: a timeline without them can't be read. */
  sections: ApiSection[];
}

/** A phrase's type (#305 S1, Ludwig 1854): what its tint and name say (editorLogic PHRASE_KINDS). */
export type ApiSectionKind = "intro" | "buildup" | "breakdown" | "drop" | "main" | "break" | "outro";

/**
 * A phrase of yours (#305 S1): it starts on lattice beat `beat` (as a cue sits on its beat, a nudge moves it), at
 * `at_ms` (signed: a nudged grid may put the first start before the track, as `first_beat_ms`), and runs to the next
 * start or the track's end. Every timeline, `/grid`, `/cue` and `/sections` reply carries
 * them, top level, as `sections`, in beat order.
 */
export interface ApiSection {
  beat: number;
  at_ms: number;
  kind: ApiSectionKind;
}

/** A start on screen as an edit echoes it (`sections` of a /sections or an undo/redo body): the node compares both. */
export type ApiSectionSeen = Pick<ApiSection, "beat" | "kind">;

/** The grid on screen as an edit names it (`expect`): the exact tempo and anchor (ADR-069) and beat 1; null without a grid. */
export type ApiGridExpect = Pick<ApiGrid, "first_beat_ms" | "bpm_hundredths" | "nano_bpm" | "first_beat_ns" | "beats_per_bar" | "beat_one"> | null;

/**
 * The body of POST /api/tracks/{hash}/sections (editorLogic sectionsEdit, #305 S1), at the cursor `at_ms`: `place` a start
 * of `kind` on its bar (a start there already changes its type), `remove` the start of its phrase, or move the next start
 * after it `bars` bars (`tail`: > later, < earlier). `expect` is the grid on screen and `sections` your starts on screen,
 * their beats and types (empty: none). Replies 200 `{grid, cues, cue_owner, sections}`; 409 `{error, reason: "grid_changed" | "sections_changed",
 * grid, cues, cue_owner, sections}` (what shows now); 422 `{error, reason: "no_grid" | "would_cross" | "no_next_start" |
 * "no_phrase" | "no_length"}`.
 */
export type ApiSectionsEdit = { at_ms: number; expect: ApiGridExpect; sections: ApiSectionSeen[] } & (
  | { op: "place"; kind: ApiSectionKind }
  | { op: "remove" }
  | { op: "tail"; bars: number }
);

/**
 * What is audible (playback_primitives PlayRef, ADR-065 §4): a track is its bare full hash, a
 * recording `{ recording: "<uuid>" }`. The console keys both with logic.js `itemKey`.
 */
export type PlayRef = string | { recording: string };

/**
 * GET /api/player (player.rs). `output` is null when the node cannot say. The store keeps `now` as
 * its `itemKey` (a string) and the raw value as `ref`.
 */
export interface ApiPlayer {
  state: "idle" | "playing" | "paused";
  now: PlayRef | null;
  /** The recordings row (as GET /api/recordings has it) while a recording is audible, else null. */
  recording?: ApiRecording | null;
  /** While a recording is audible and the node could not read its row (`recording` null): the library's words. Else null. */
  recording_error?: string | null;
  queue: string[];
  output: "absent" | "starting" | "running" | "stalled" | null;
  /** The node renders silence (ADR-064); null from a node that cannot say. Absent from old consoles' fakes. */
  muted?: boolean | null;
  /** True while the browser has lost the node (set by the console, not the server). */
  offline?: boolean;
}

/** The player as core.js keeps it (store.player): `now` as its itemKey, the node's raw value as `ref`. */
export type StorePlayer = Omit<ApiPlayer, "now"> & { now: string | null; ref?: PlayRef | null };

/** An inbox file of GET /api/inbox (system.rs InboxFileView). */
export interface InboxFileView {
  path: string;
  /** idle, queued, converting, retrying or failed. */
  state: string;
  attempt?: number;
  error?: string;
}

/** A recent ingest of GET /api/inbox (system.rs InboxDoneView). */
export interface InboxDoneView {
  path: string;
  hash: string;
  warnings: string[];
  /** The library had the file already: nothing new was stored, the inbox copy was removed. */
  already_in_library?: boolean;
}

/** GET /api/inbox (system.rs InboxView). */
export interface InboxView {
  files: InboxFileView[];
  done: InboxDoneView[];
  accept: string[];
  /** The most bytes one uploaded file may have. */
  max_bytes: number;
}

/**
 * The answer of PUT /api/inbox/files/<name>: 201 for a new file, 200 for one that was there
 * already. For a .zip, `path` is the folder its audio went into (`<folders>/<zip name>`) and
 * `files` the inbox path of each file there; for an audio file, `path` is the file (named as
 * the node placed it, which may differ from the one sent) and there is no `files`.
 */
export interface PutAnswer {
  path: string;
  files?: string[];
}

/** How the node stores a lossless upload (library_ipc_protocol LosslessStorage, ADR-074). */
export type LosslessStorage = "as_uploaded" | "flac";

/** GET and PUT /api/settings/ingest (api/settings.rs): the library's ingest settings. */
export interface IngestSettings {
  lossless_storage: LosslessStorage;
}

/** A playlist of GET /api/playlists, as logic.js reads it (full hashes). */
export interface ApiPlaylist {
  name: string;
  hashes: string[];
  unavailable?: number;
}

/** A line of GET /api/playlists/{name}: a track or one that did not resolve. */
export interface ApiPlaylistEntry {
  status: "Track" | "Unresolved";
  hash?: string;
  token?: string;
  reason?: string;
  /** Why an Unresolved line did not resolve, as a tag: "unknown", "ambiguous", "not_canonical", "purged" or "other". */
  reason_kind?: string;
}

/** A relative dimension that does not filter (library.rs ApiDropped). */
export interface ApiDropped {
  dimension: "bpm" | "key";
  /** "no_bpm", "no_key" or "no_reference_tracks". */
  reason: "no_bpm" | "no_key" | "no_reference_tracks";
  /** The neighbour lacking the value, as the browser sent it in `near` (a playlist line that did not resolve is "unresolved:<token>"); null for no_reference_tracks. */
  track: string | null;
}

/** What the relative filters of GET /api/library/match resolved to (library.rs ApiResolved). */
export interface ApiResolved {
  /** The BPM window as parse_bpm_query reads it ("126.505+-5"); null when not asked for or dropped. */
  bpm: string | null;
  /** The key query as parse_key_query reads it ("8A+-1&9A+-1"); null when not asked for or dropped. */
  key: string | null;
  dropped: ApiDropped[];
}

/** GET /api/library/match (library.rs LibraryMatch). */
export interface ApiLibraryMatch {
  /** Null when `everything`. */
  tracks: string[] | null;
  /** True (else omitted): every relative filter was dropped and nothing else narrows, so every track matches. */
  everything?: boolean;
  filter_tracks: string[] | null;
  playlists: string[] | null;
  /** Present exactly when the request had `near`. */
  resolved?: ApiResolved;
}

/** GET /bandcamp/status. */
export interface BandcampStatus {
  connected?: boolean;
  authenticated?: boolean;
  cookies_valid?: boolean;
  paused?: boolean;
  downloads_active?: number | null;
  downloads_queued?: number | null;
  downloads_completed?: number | null;
  downloads_failed?: number | null;
  /** The configured Bandcamp username, "" when none is. */
  configured_username?: string;
}

/** POST /bandcamp/sync. */
export interface BandcampSync {
  total_items?: number | null;
  new_items?: number | null;
}

/** An audio output of GET /player/audio-outputs. */
export interface AudioOutput {
  name: string;
  description?: string | null;
}

/** GET /player/audio-output. */
export interface AudioOutputConfig {
  device_name?: string | null;
}

/** An entry of POST /ingest-all's answer. */
export interface IngestResult {
  success: boolean;
  pending?: boolean;
  path: string;
  message?: string | null;
}

/** An installed package of GET /api/packages (packages.rs InstalledPackage, with its update). */
export interface ApiPackage {
  name: string;
  version: string;
  update_version?: string | null;
  /** Tagged `mdma-plugin` (installed metadata, else the synced index). */
  optional?: boolean;
}

/** An optional plugin of GET /api/plugins (packages.rs AvailablePlugin). */
export interface AvailablePlugin {
  name: string;
  version: string;
  description: string;
}

/** What the node runs: an update of everything, or the install of one plugin (packages.rs Job). */
export type Job = { kind: "update" } | { kind: "install"; package: string };

/** `last` of GET /api/update-status: how the last job went (packages.rs LastUpdate). */
export interface LastUpdate {
  /** Absent from a helper from before the job file existed (0.44): an update. */
  job?: Job;
  state: string;
  code?: number | null;
  log_tail?: string[];
}

/** Where a recording is: "unknown" is a state a newer node reports (recordings_view RecordingState). */
export type RecordingState = "active" | "binned" | "purged" | "unknown";

/** A part of a recording, said in words (recordings_view PartRow). */
export interface PartRow {
  name: string;
  /** "1:02:06", "-" when unknown. */
  duration: string;
  /** "FLAC", "WAV", "?" when unknown. */
  format: string;
  /** "1.4 GB", "?" when unknown. */
  size: string;
}

/** The row of a recording, as the CLI and the console share it (recordings_view RecordingRow). */
export interface RecordingRow {
  id: string;
  /** The start of the id, which the CLI takes to name a recording. */
  short_id: string;
  title: string | null;
  artist: string | null;
  genre: string | null;
  description: string | null;
  /** On the recorder's own clock: "2026-03-14 23:11 (recorder clock)", "date unknown". */
  recorded: string;
  /** "2h04m", "?" when a part's length is unknown. */
  length: string;
  parts: PartRow[];
  /** The recorder it came from, "unknown recorder" when no import says. */
  device: string;
  cut_short: boolean;
  state: RecordingState;
}

/**
 * A recording as the console sends it (recordings/list.rs ApiRecording): an element of
 * GET /api/recordings and GET /api/recordings/bin, and the answer of the writes below.
 */
export type ApiRecording = RecordingRow & {
  /** What the user calls it, by the CLI's and the TUI's rule (recordings_view recording_name): its title, else its date, else the start of its id. */
  name: string;
  /** "/covers/<hex>" when the recording states a cover, else null. */
  cover_url: string | null;
};

/**
 * GET /api/recordings/:id/listen (recordings/listen.rs): the parts to play in order. Each `url`
 * is a Range-served take (GET /api/recordings/:id/parts/:n). 404 when the audio is not on the node.
 */
export interface ListenAnswer {
  /** Every length is known: a recording with a part of unknown length is a 404 (RecordingInfo::playable). */
  parts: { url: string; duration_ms: number }[];
  /** The sum of the parts. */
  duration_ms: number;
}

/**
 * The body of PATCH /api/recordings/:id (metadata.rs MetadataBody). A field left out stays as it
 * is; a value is a trimmed, non-empty text (title, artist and genre one line, up to 200, 200 and
 * 100 characters; description up to 5000 and may run over lines), and there is no way to clear one.
 * At least one is needed. Answers the updated ApiRecording.
 */
export interface RecordingMetadataBody {
  title?: string;
  artist?: string;
  genre?: string;
  description?: string;
}

/**
 * PUT /api/recordings/:id/cover takes the image itself as the body (Content-Type image/jpeg or
 * image/png; the bytes decide, at most 20 MB) and answers the updated ApiRecording. 415 for what
 * is not a JPEG or PNG, 413 for a larger one.
 */

/**
 * A refusal a service states (api/mod.rs refusal_reply): `error` is the sentence to show, `reason`
 * the snake_case tag to decide on (e.g. "recording_not_found", "nothing_to_set", "library"); the
 * variant's own fields sit beside them (e.g. `id`, `message`).
 */
export interface Refusal {
  error: string;
  reason: string;
  [field: string]: unknown;
}

/**
 * The recordings' bin (recordings/binning.rs). Every refusal is a Refusal; see BinRefusalReason.
 *
 * DELETE /api/recordings/:id moves the recording to the bin (no confirm: restoring is the undo) and
 * answers the updated ApiRecording (state "binned").
 * POST /api/recordings/:id/restore answers RestoreAnswer.
 * DELETE /api/recordings/bin/:id?confirm=true answers PurgeAnswer; DELETE /api/recordings/bin?confirm=true
 * answers EmptyAnswer. Both delete audio for good, so without `confirm=true` they are 422
 * (reason "confirmation_required") and the node is not asked.
 */

/**
 * Why a bin request was refused (the `reason` of the Refusal). Status 404: "not_found", "not_binned";
 * 409 ONLY "job_running" (an import, a render or a purge holds the node) and "purged_needs_card"
 * (restore needs the recorder's card attached: `device_name` names it, or is null); 500:
 * "purge_failed" (carries `recording`, `done`, `message`; run it again, it finishes what was left)
 * and "unknown"; 502: "library". 422 "confirmation_required" is the console's own.
 */
export type BinRefusalReason =
  | "not_found"
  | "not_binned"
  | "job_running"
  | "purged_needs_card"
  | "purge_failed"
  | "unknown"
  | "library"
  | "confirmation_required";

/** The 409 reasons of the bin routes: the table of refusalsFrom must explain each. */
export type BinConflictReason = "job_running" | "purged_needs_card";

/**
 * The answer of POST /api/recordings/:id/restore: 200 with the row back in the list (`restoring`
 * false, `import_url` and `import` null), or 202 with `restoring: true` when the audio of a purged
 * recording is being copied back from its card: the row is still "purged", `import` is how the job
 * stood when the restore answered, and `GET import_url` (/api/recordings/import) follows the job.
 * That is not GET /api/sources/:name/import, which is the playlist import.
 */
export type RestoreAnswer = ApiRecording & {
  restoring: boolean;
  import_url: string | null;
  import: ImportView | null;
};

export type ImportState = "idle" | "running" | "finished" | "stopped" | "failed";

/**
 * How the node's import job goes, the answer of GET /api/recordings/import (recordings_view
 * ImportView): null for what does not apply to the state. The node keeps the last status until the
 * next job starts. The words are the CLI's, without the commands it tells a user to run.
 * When `state` is "finished" the job is complete: percent, takes_total and bytes_total are null
 * (the node reports no plan for a finished job), so treat it as 100% and do not divide by them.
 */
export interface ImportView {
  state: ImportState;
  /** The job is a restore of a purged recording, not an import of a card. */
  restoring: boolean;
  /** What the take being worked on is doing: "copying", "encoding", "verifying" or "storing". */
  phase: string | null;
  /** How much of the bytes of the plan are copied, in whole percent. */
  percent: number | null;
  takes_done: number | null;
  /** The new takes of the plan (not known for a finished job). */
  takes_total: number | null;
  bytes_done: number | null;
  bytes_total: number | null;
  /** Always null from the console: it keeps nothing between requests to tell a time left from. */
  eta_seconds: number | null;
  /** The line of the take being worked on while it runs: "[ 4/25] 260314_0100.wav  copying ...". */
  text: string | null;
  /** What a job that ended well did, the CLI's lines joined by "\n". */
  finished: string | null;
  /** How a job that was stopped ended, the CLI's lines joined by "\n". */
  stopped: string | null;
  /** Why a job that ended badly did. */
  failed: string | null;
  /** The takes that could not be imported, each "name: cause". */
  failures: string[];
}

/** What a purge took off the node's disk; `freed` is in bytes. */
export interface PurgeTotals {
  freed: number;
  takes_deleted: number;
  /** Takes kept because a recording outside the bin still uses them. */
  takes_kept_shared: number;
}

/**
 * `freed_text` is what a purge freed in the CLI's words (recordings_view freed_text), e.g.
 * "freed 1.4 GB: 2 takes; 1 kept because other recordings use them": show it, do not format `freed`.
 */
export type PurgeFreed = PurgeTotals & { freed_text: string };

/** The answer of DELETE /api/recordings/bin/:id?confirm=true. */
export type PurgeAnswer = PurgeFreed & { id: string };

/** The answer of DELETE /api/recordings/bin?confirm=true: how many recordings were purged. */
export type EmptyAnswer = PurgeFreed & { recordings: number };

/** An element of GET /api/recordings/presets (recordings_view ExportPreset). */
export interface ExportPreset {
  /** What a request for the export names the preset by. */
  key: string;
  /** What the choice shows. */
  label: string;
  /** The audio_transcoder format as the node reads it, e.g. { flac: { rate, depth } }. */
  format: Record<string, unknown>;
  /** The level, as a request's `normalize` names it: "peak:-1" or "none". */
  normalize: string;
}

/** One level the export can be made at (recordings_view LevelChoice). */
export interface LevelChoice {
  /** What a request's `normalize` names it by. */
  value: string;
  label: string;
}

/** The answer of GET /api/recordings/presets (recordings_view ExportOptions). */
export interface ExportOptions {
  /** The presets, the default first. */
  presets: ExportPreset[];
  /** The levels, "as recorded" last. */
  levels: LevelChoice[];
}

export type RenderState = "idle" | "running" | "finished" | "stopped" | "failed";

/** How a render goes: null for what does not apply to the state (recordings_view RenderView). */
export interface RenderView {
  state: RenderState;
  /** What it is doing ("mastering"), once far enough along to say. */
  phase: string | null;
  percent: number | null;
  /** Seconds left of the phase, when enough has been seen to tell. */
  eta_seconds: number | null;
  /** The whole line while it runs: "mastering 41%  ~3m10s left". */
  text: string | null;
  /** What a render that ended well made and did to the level. */
  finished: string | null;
  /** Why a render that ended badly did. */
  failed: string | null;
  /** The name the file is downloaded under, once it is made. */
  download_name: string | null;
}

/** The body of POST /api/recordings/:id/export: the key of one of GET /api/recordings/presets. */
export interface ExportBody {
  preset: string;
  /** The level: "none", "peak" or "peak:<dBFS>" from -96 to -0.1 (as the CLI's --normalize); absent: the preset's own. */
  normalize?: string;
}

/**
 * The answer of POST /api/recordings/:id/export (202) and GET /api/recordings/:id/export
 * (recordings/export.rs ExportStatus). eta_seconds is always null: the console keeps nothing
 * between requests, so a page that wants a time left computes it from the percents it has seen.
 * The GET is 404 (reason "no_render") when the node's render job is idle or of another recording.
 * A refused start is a Refusal; 409 has reason "job_running".
 */
export type ExportStatus = RenderView & {
  /**
   * The key of the preset this render is of, or null for a render only the CLI asks for. The
   * node has one job slot shared by every client: check it is the preset you asked for before
   * offering download_url.
   */
  preset: string | null;
  /** The level the render is of, as the body writes it ("none", "peak:-1"); compare it too. */
  normalize: string | null;
  /** GET this to follow the render. */
  status_url: string;
  /** The file's route (it takes Range and If-Range), once the render has finished. */
  download_url: string | null;
};

/** One of the 28 narrow bands of a spectrum (waveform.rs ApiNarrowBand). */
export interface ProfileBand {
  centre_hz: number;
  /** The span the profile weights sample; low_hz < centre_hz < high_hz. */
  low_hz: number;
  high_hz: number;
}

/** One coloured display band of a profile (waveform.rs ApiDisplayBand). */
export interface DisplayBand {
  name: string;
  /** "#rrggbb" */
  colour: string;
  /** Where the band sits, worded by the node for a colour legend: "< 265 Hz", "265–760 Hz", "> 2.1 kHz", "bell ~320 Hz". */
  range: string;
  /** The band's height curve (ADR-054 section 5): height = min(1, gain * E^exponent), as a fraction of full height. */
  gain: number;
  exponent: number;
  /** The stacked overview draws the band at overview_gain * min(1, gain * E^exponent), E the column's mean energy. */
  overview_gain: number;
  /** The zoom draws the band twice, in full at the back and this core in front of the bands before it; null: once. */
  core?: BandCore | null;
}

/** The darker core of a zoom band: `fraction` of the band's height, in `colour` ("#rrggbb"). */
export interface BandCore {
  fraction: number;
  colour: string;
}

/** A display profile with its server-computed weights (waveform.rs ApiProfile). */
export interface WaveformProfile {
  id: string;
  name: string;
  builtin: boolean;
  normalise: "partition" | "independent";
  /** Linear energy below which a band draws nothing (-50 dB). The node's constant, the same for every profile. */
  silence_floor: number;
  /** The zoom draws every band at most this fraction of the half-height (rekordbox clips there and leaves headroom). The node's constant. */
  zoom_headroom: number;
  bands: DisplayBand[];
  /** One row per display band, one weight per narrow band (28). */
  weights: number[][];
}

/** GET /api/waveform/profiles (waveform.rs). Mutable, so not cached for good. */
export interface WaveformProfiles {
  /** The id of the node's active profile. */
  active: string;
  /** The 28 narrow bands, lowest first. */
  bands: ProfileBand[];
  profiles: WaveformProfile[];
}

