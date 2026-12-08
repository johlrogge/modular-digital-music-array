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
