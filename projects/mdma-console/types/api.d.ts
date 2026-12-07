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
  /** The marks it carries live; "liked" for the default one. */
  marks: string[];
}

/** GET /api/player (player.rs). `output` is null when the node cannot say. */
export interface ApiPlayer {
  state: "idle" | "playing" | "paused";
  now: string | null;
  queue: string[];
  output: "absent" | "starting" | "running" | "stalled" | null;
}

/** An inbox file of GET /api/inbox (system.rs InboxFileView). */
export interface InboxFileView {
  path: string;
  /** idle, queued, converting, retrying or failed. */
  state: string;
  attempt?: number;
  error?: string;
}

/** A recent conversion of GET /api/inbox (system.rs InboxDoneView). */
export interface InboxDoneView {
  path: string;
  hash: string;
  warnings: string[];
}

/** GET /api/inbox (system.rs InboxView). */
export interface InboxView {
  files: InboxFileView[];
  done: InboxDoneView[];
  accept: string[];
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

/** A file of POST /upload's answer. */
export interface UploadedFile {
  file: string;
  error?: string | null;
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
  /** "/covers/<hex>" when the recording states a cover, else null. */
  cover_url: string | null;
};

/**
 * GET /api/recordings/:id/listen (recordings/listen.rs): the parts to play in order. Each `url`
 * is a Range-served take (GET /api/recordings/:id/parts/:n). 404 when the audio is not on the node.
 */
export interface ListenAnswer {
  parts: { url: string; duration_ms: number | null }[];
  /** The sum of the parts; null unless every one is known. */
  duration_ms: number | null;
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
  /** The level, e.g. { peak: { target: -1 } } or "none". */
  normalize: Record<string, unknown> | string;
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
  /** GET this to follow the render. */
  status_url: string;
  /** The file's route (it takes Range and If-Range), once the render has finished. */
  download_url: string | null;
};

/**
 * Recording a live input on the node (api/capture.rs, ADR-044). Every route is 503 without a
 * capture source: `reason` "no_capture_source" when the plugin is not installed or not running
 * (no `reason` when the gateway cannot be reached).
 */

/** A sample format a device offers; only the first four can be recorded. */
export type CaptureSampleFormat = "s16le" | "s24le" | "s24_32le" | "s32le" | "f32le";

/** One entry of GET /api/capture/inputs. Every offered rate comes with every offered format. */
export interface CaptureInput {
  /** What to send as `device`. */
  name: string;
  /** What the user knows it as ("Tascam DR-40X"). */
  description: string;
  channels: number;
  offered: { rates: number[]; formats: (CaptureSampleFormat | string)[] };
}

/**
 * The answer of GET /api/capture, POST /api/capture/start and POST /api/capture/stop
 * (recordings_view CaptureView, with `last`). What does not apply to the state is null. `lines` are
 * the node's words, as `mdma recordings record status` prints them.
 */
export interface CaptureReply {
  state: "idle" | "recording";
  session: string | null;
  device: string | null;
  elapsed_seconds: number | null;
  /** The part being written (from 1) and how many there are. */
  part: number | null;
  parts: number | null;
  free_bytes: number | null;
  dropped_frames: number | null;
  /** The peak of each channel in dBFS to one decimal; null for a silent channel. */
  peaks_dbfs: (number | null)[];
  clips: number | null;
  /** true or false once the clock is known, else null. */
  bit_exact: boolean | null;
  lines: string[];
  /** The lines that say how the session that has just ended went; only the stop's answer has it. */
  last: string[] | null;
}

/**
 * The body of POST /api/capture/start. Leave out what is to be the node's default: the only input,
 * the highest rate it offers up to 96 kHz, the deepest format.
 */
export interface CaptureStartBody {
  device?: string;
  rate?: number;
  /** 16, 24 or 32. */
  bits?: number;
}

/**
 * The `reason` of a refusal (a Refusal): 409 "already_recording", "not_recording",
 * "sink_at_other_rate" (playback holds the device at another rate); 422 "no_input", "several_inputs",
 * "no_such_input", "unsupported_format"; 507 "not_enough_space"; 502 "failed".
 */
export type CaptureRefusalReason =
  | "already_recording"
  | "not_recording"
  | "sink_at_other_rate"
  | "no_input"
  | "several_inputs"
  | "no_such_input"
  | "unsupported_format"
  | "not_enough_space"
  | "failed";
