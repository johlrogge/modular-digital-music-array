// The USB source's answers as JSON, for the tests of the Drives extension. Not shipped.
//
// Every shape starts from a JSON file in `fixtures/` that mdma-usb's own Rust test reads into the
// protocol types and writes again (`console_part.rs`), so a field renamed in the protocol fails
// there and here, and these tests never test against a shape the node does not speak.
import deviceEntry from "./fixtures/device_entry.json" with { type: "json" };
import noMedium from "./fixtures/device_entry_no_medium.json" with { type: "json" };
import importStatus from "./fixtures/import_status.json" with { type: "json" };
import plannedStatus from "./fixtures/import_status_planned.json" with { type: "json" };
import devicesAnswerJson from "./fixtures/devices_answer.json" with { type: "json" };
import statusAnswerJson from "./fixtures/status_answer.json" with { type: "json" };

import ejectedEntry from "./fixtures/device_entry_ejected.json" with { type: "json" };

export { deviceEntry, ejectedEntry, noMedium, importStatus, plannedStatus, devicesAnswerJson, statusAnswerJson };

/** A partition the node lists (`DeviceEntry`). */
export function entry(device, label = "MUSIC", state = deviceEntry.state) {
  return { ...deviceEntry, device, fingerprint: { ...deviceEntry.fingerprint, label }, state };
}

/** A partition the node says was ejected and is still in (`DeviceEntry` with `ejected`). */
export const ejected = (device, label = "MUSIC") => ({ ...ejectedEntry, device, fingerprint: { ...ejectedEntry.fingerprint, label } });

export const progress = (over = {}) => ({ ...importStatus.progress, ...over });

/** The import job as the node says it (`UsbImportStatus`). */
export function job(phase, over = {}) {
  return { ...importStatus, phase, ...over };
}

/** A plan that waits, for `newFiles` new files (the fixture's plan has 5). */
export const planned = (newFiles = 5, over = {}) =>
  job("planned", {
    ...plannedStatus,
    plan: { ...plannedStatus.plan, summary: { ...plannedStatus.plan.summary, new: { files: newFiles, bytes: newFiles * 10 } } },
    ...over,
  });

export const copying = (over = {}) => job("copying", { progress: progress({ files_done: 3, files_total: 9, bytes_done: 30, bytes_total: 90 }), ...over });

/** `SourceResponse::Devices(Devices { devices })` as the console forwards it. */
export const devicesAnswer = (devices) => ({ ...devicesAnswerJson, data: { ...devicesAnswerJson.data, devices } });

/** `SourceResponse::Import(Status { status, lines })`. */
export const statusAnswer = (status, lines = []) => ({ ...statusAnswerJson, data: { ...statusAnswerJson.data, status, lines } });

// ---- the rekordbox stick import (ADR-057) -----------------------------------------------------------
// The wire contract of usb_protocol: the same files its Rust test (`tests/rekordbox_fixtures.rs`)
// reads into the protocol types and writes again.
import stickEntry from "./fixtures/device_entry_rekordbox_stick.json" with { type: "json" };
import statusRekordboxJson from "../../../../components/usb_protocol/tests/fixtures/status_rekordbox.json" with { type: "json" };
import statusRekordboxSentJson from "../../../../components/usb_protocol/tests/fixtures/status_rekordbox_sent.json" with { type: "json" };
import pagePlaylists from "../../../../components/usb_protocol/tests/fixtures/page_playlists.json" with { type: "json" };
import pagePlaylistTracks from "../../../../components/usb_protocol/tests/fixtures/page_playlist_tracks.json" with { type: "json" };
import pageOrphaned from "../../../../components/usb_protocol/tests/fixtures/page_orphaned.json" with { type: "json" };
import pageChanges from "../../../../components/usb_protocol/tests/fixtures/page_changes.json" with { type: "json" };
import pageChangesMetadata from "../../../../components/usb_protocol/tests/fixtures/page_changes_metadata.json" with { type: "json" };
import pageChangesCues from "../../../../components/usb_protocol/tests/fixtures/page_changes_cues.json" with { type: "json" };
import pageBucket from "../../../../components/usb_protocol/tests/fixtures/page_bucket.json" with { type: "json" };
import pageUnlisted from "../../../../components/usb_protocol/tests/fixtures/page_unlisted_audio.json" with { type: "json" };
import pagePastTheEnd from "../../../../components/usb_protocol/tests/fixtures/page_past_the_end.json" with { type: "json" };
import planPageRequest from "../../../../components/usb_protocol/tests/fixtures/plan_page_request.json" with { type: "json" };
import planRequestRekordbox from "../../../../components/usb_protocol/tests/fixtures/plan_request_rekordbox.json" with { type: "json" };
import startRequestRekordbox from "../../../../components/usb_protocol/tests/fixtures/start_request_rekordbox.json" with { type: "json" };
import refusalNotRekordbox from "../../../../components/usb_protocol/tests/fixtures/refusal_not_rekordbox.json" with { type: "json" };
import refusalUnknownPlaylist from "../../../../components/usb_protocol/tests/fixtures/refusal_unknown_playlist.json" with { type: "json" };
import refusalUnsupported from "../../../../components/usb_protocol/tests/fixtures/refusal_unsupported.json" with { type: "json" };
import startRequestRekordboxExclude from "../../../../components/usb_protocol/tests/fixtures/start_request_rekordbox_exclude.json" with { type: "json" };
import startRequestRekordboxVerify from "../../../../components/usb_protocol/tests/fixtures/start_request_rekordbox_verify.json" with { type: "json" };
import startRequestRekordboxAll from "../../../../components/usb_protocol/tests/fixtures/start_request_rekordbox_all.json" with { type: "json" };
import statusNotAStickJson from "../../../../components/usb_protocol/tests/fixtures/status_not_a_stick.json" with { type: "json" };
import wordsMissingReason from "../../../../components/usb_protocol/tests/fixtures/words_missing_reason.json" with { type: "json" };
import wordsChangeAction from "../../../../components/usb_protocol/tests/fixtures/words_change_action.json" with { type: "json" };
import refusalNewer from "../../../../components/usb_protocol/tests/fixtures/refusal_from_a_newer_node.json" with { type: "json" };

export {
  stickEntry,
  statusRekordboxJson,
  statusRekordboxSentJson,
  pagePlaylists,
  pagePlaylistTracks,
  pageOrphaned,
  pageChanges,
  pageChangesMetadata,
  pageChangesCues,
  pageBucket,
  pageUnlisted,
  pagePastTheEnd,
  planPageRequest,
  planRequestRekordbox,
  startRequestRekordbox,
  startRequestRekordboxAll,
  startRequestRekordboxExclude,
  startRequestRekordboxVerify,
  statusNotAStickJson,
  wordsMissingReason,
  wordsChangeAction,
  refusalNotRekordbox,
  refusalUnknownPlaylist,
  refusalUnsupported,
  refusalNewer,
};

/** The planned rekordbox job of the fixture (device sda1, plan 7, job 3). */
export const rekordboxPlanned = (over = {}) => ({ ...statusRekordboxJson.status, ...over });
/** The same job once every file is sent (`all_sent`), as the node writes it. */
export const rekordboxSent = (over = {}) => ({ ...statusRekordboxSentJson.status, ...over });
/** The same job importing: the node fills progress from the job's counts (tracks, audio bytes). */
export const rekordboxRunning = (over = {}) =>
  rekordboxPlanned({ phase: "copying", progress: { ...statusRekordboxJson.status.progress, files_done: 12, files_total: 46, bytes_done: 20, bytes_total: 50, converting: 2 }, imported: 10, failed: 1, failures: [{ name: "Gone - Away", reason: "unreadable" }], ...over });
/** A rekordbox stick as the node lists it, under `device`. */
export const stick = (device = "sda1", label = "CDJ_RB_HW1") => ({ ...stickEntry, device, fingerprint: { ...stickEntry.fingerprint, label } });
/** `SourceResponse::Import(Page)` as the console forwards it. */
export const pageAnswer = (page) => ({ type: "Import", data: page });
/** The `detail` a refusal carries to the extension: the `ImportRefusal` as it serializes. */
export const refusalDetail = (fixture) => fixture.error;
