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
