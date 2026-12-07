// @ts-check
// The pure part of the Drives extension (ADR-049 sections 3.1, 8): what the drives and the import job
// are, as the menu entry and the page show them. Input is the answers of the USB source (`ListDevices`
// and the import `Status`, already unwrapped); output is the nav status and the page model. Nothing
// here touches the page or the node, so it runs in Deno. The wording of the plan, the progress and the
// result of an import is the node's (the status answer's `lines`, from `usb_view`); the words here are
// the short ones: labels, buttons and the nav details. Whether an outcome has been seen is the node's
// too (`acknowledged`), so every open console agrees.

/** @typedef {import("../../mdma-console/types/host.d.ts").NavLine} NavLine */
/** @typedef {import("../../mdma-console/types/host.d.ts").NavStatus} NavStatus */
/** @typedef {import("../../mdma-console/types/host.d.ts").Activity} Activity */
/** @typedef {{ id: string, label: string, primary?: boolean }} Button */
/** @typedef {{ formatBytes?: (n: number) => string, lines?: unknown }} Options */
/**
 * One connected drive (a partition) as the menu and the page show it.
 * @typedef {object} Drive
 * @property {string} key the kernel name, "sda1": stable while the drive is connected
 * @property {string} label the file system's label, or "NO NAME"
 * @property {string} subtitle its size, or ""
 * @property {string} detail the short state: "Ready", "Copying 3 of 9", ...
 * @property {Activity} activity
 * @property {number | undefined} progress 0..1 while a job runs
 * @property {boolean} running a job works on this drive (planning or copying)
 * @property {boolean} importable a plan of its music can be asked for
 * @property {boolean} recorder it is a registered recorder card (its takes are imported from Recordings)
 * @property {boolean} ejected the node ejected it and it is still in: safe to remove, nothing to do with it
 * @property {string} phase the import phase when the job is of this drive, else ""
 * @property {number} job the node's number of the job when it is of this drive, else 0
 * @property {boolean} acknowledged the person has seen how the job ended
 * @property {number | null} planId the plan that waits to be started, if one does
 * @property {number} newFiles files the waiting plan would copy
 * @property {string[]} lines the node's words for the plan, the progress or the result (none once seen)
 * @property {string | null} error why the job failed (none once seen)
 */
/** @typedef {Drive & { buttons: Button[], note: string | null, dropsPlanOf: string | null }} PageDrive */

/** The phases in which the node works. */
const RUNNING = ["mounting", "scanning", "hashing", "copying"];

/** The text of the drive that has no label. */
export const NO_NAME = "NO NAME";

/**
 * @param {unknown} v
 * @returns {v is Record<string, any>}
 */
const isObject = (v) => typeof v === "object" && v !== null && !Array.isArray(v);

/** @param {number} n */
const files = (n) => n + (n === 1 ? " file" : " files");

/** @param {number} done @param {number} total @returns {number | undefined} */
const ratio = (done, total) => (total > 0 && Number.isFinite(done) ? Math.max(0, Math.min(1, done / total)) : undefined);

/**
 * Whether a device entry is something to show: a card reader with no card is not a drive.
 * @param {any} entry
 */
const shown = (entry) => isObject(entry) && typeof entry.device === "string" && !(isObject(entry.state) && entry.state.state === "unreadable" && entry.state.cause === "no_medium");

/**
 * What the job says of the drive it is about.
 * @param {Record<string, any>} job a `UsbImportStatus`
 * @returns {{ detail: string, activity: Activity, progress?: number }}
 */
function jobView(job) {
  const p = isObject(job.progress) ? job.progress : {};
  const done = p.files_done ?? 0;
  const total = p.files_total ?? 0;
  const progress = ratio(p.bytes_done ?? 0, p.bytes_total ?? 0) ?? ratio(done, total);
  const seen = job.acknowledged === true;
  switch (job.phase) {
    case "mounting":
    case "scanning":
      return { detail: "Looking at the drive", activity: "busy" };
    case "hashing":
      return { detail: total > 0 ? `Checking ${done} of ${total}` : "Checking the files", activity: "busy", progress };
    case "copying":
      return { detail: total > 0 ? `Copying ${done} of ${total}` : "Copying", activity: "busy", progress };
    case "planned":
      // normal flow that waits for the person: an "i" in the menu, not a "!"
      return { detail: "Plan ready, waiting for OK", activity: "waiting" };
    case "failed":
      return seen ? { detail: "Ready", activity: "ok" } : { detail: "Import failed", activity: "attention" };
    case "done": {
      const imported = "Imported " + files(job.imported ?? 0);
      if ((job.failed ?? 0) > 0 && !seen) return { detail: `Imported ${job.imported ?? 0}, ${job.failed} failed`, activity: "attention" };
      return { detail: imported, activity: "ok" };
    }
    default:
      return { detail: "Ready", activity: "ok" };
  }
}

/**
 * What a drive is without a job: its state as the node identified it.
 * @param {Record<string, any>} entry
 * @returns {{ detail: string, activity: Activity, importable: boolean, recorder: boolean }}
 */
function bareView(entry) {
  // ejected and still in: nothing more to do with it but take it out
  if (entry.ejected === true) return { detail: "Ejected, safe to remove", activity: "ok", importable: false, recorder: false };
  const state = isObject(entry.state) ? entry.state : {};
  switch (state.state) {
    case "registered":
      return { detail: "Recorder card", activity: "ok", importable: false, recorder: true };
    case "conflict":
      return { detail: "Same id as another card", activity: "attention", importable: false, recorder: false };
    case "unreadable":
      return state.cause === "failed"
        ? { detail: "Cannot read the drive", activity: "attention", importable: false, recorder: false }
        : { detail: "Cannot read this file system", activity: "idle", importable: false, recorder: false };
    default:
      return { detail: "Ready", activity: "ok", importable: true, recorder: false };
  }
}

/**
 * The drives the node lists, each with what the import job says of it (the job is of one drive).
 * @param {unknown} devices the entries of `ListDevices`
 * @param {unknown} status the import's `UsbImportStatus`, or null when there has been no job
 * @param {Options} [opts] `lines`: what the node says of the job (the status answer's `lines`)
 * @returns {Drive[]}
 */
export function driveStates(devices, status, { formatBytes = String, lines = [] } = {}) {
  const job = isObject(status) && typeof status.device === "string" ? status : null;
  const said = Array.isArray(lines) ? lines.filter((l) => typeof l === "string") : [];
  return (Array.isArray(devices) ? devices : []).filter(shown).map((entry) => {
    const finger = isObject(entry.fingerprint) ? entry.fingerprint : {};
    const ejected = entry.ejected === true;
    // what a job said of a drive that was ejected is over with the eject
    const mine = job && job.device === entry.device && !ejected ? job : null;
    const bare = bareView(entry);
    const seen = mine ? jobView(mine) : null;
    const acknowledged = !!mine && mine.acknowledged === true;
    const waiting = mine && mine.phase === "planned" && isObject(mine.plan) && isObject(mine.plan.summary) && isObject(mine.plan.summary.new) ? mine.plan.summary.new.files ?? 0 : 0;
    return {
      key: entry.device,
      label: typeof finger.label === "string" && finger.label ? finger.label : NO_NAME,
      subtitle: typeof finger.size === "number" && finger.size > 0 ? formatBytes(finger.size) : "",
      detail: seen ? seen.detail : bare.detail,
      activity: seen ? seen.activity : bare.activity,
      progress: seen ? seen.progress : undefined,
      running: !!mine && RUNNING.includes(mine.phase),
      importable: bare.importable || !!mine,
      recorder: bare.recorder,
      ejected,
      phase: mine ? String(mine.phase) : "",
      job: mine && typeof mine.job === "number" ? mine.job : 0,
      acknowledged,
      planId: mine && mine.phase === "planned" && typeof mine.plan_id === "number" ? mine.plan_id : null,
      newFiles: waiting,
      // an outcome the person has seen is not said again
      lines: mine && !acknowledged ? said : [],
      error: mine && !acknowledged && typeof mine.error === "string" ? mine.error : null,
    };
  });
}

/**
 * How the node's words for a job are laid out: the first line is the headline (what will happen, how
 * it goes, how it ended), the rest are details, one under the other.
 * @param {string[]} lines
 * @returns {{ head: string | null, details: string[] }}
 */
export function sayParts(lines) {
  return { head: lines.length ? lines[0] : null, details: lines.slice(1) };
}

/**
 * The menu entry's status (ADR-049 3.1): a line per drive, `ok` while connected and idle, `busy` while
 * the node works, `waiting` when a plan waits for OK, `attention` when something is wrong (an import
 * failed, a card conflict, an unreadable drive); attention > waiting > busy > ok > idle. An ejected
 * drive is `ok` ("Ejected, safe to remove") and has no eject action; asks for a poll every 2 s
 * while busy and says nothing of it otherwise (the manifest's interval then holds). It gives no
 * `summary`: the console words one from the lines.
 * @param {unknown} devices
 * @param {unknown} status
 * @param {Options} [opts]
 * @returns {NavStatus}
 */
export function drivesNavStatus(devices, status, opts) {
  const drives = driveStates(devices, status, opts);
  /** @type {NavLine[]} */
  const lines = drives.map((d) => {
    /** @type {NavLine} */
    const line = { key: d.key, text: d.label, detail: d.detail, activity: d.activity };
    if (!d.ejected) line.action = { id: "eject", icon: "eject", label: "Eject " + d.label };
    if (d.progress !== undefined) line.progress = d.progress;
    return line;
  });
  const has = (/** @type {string} */ a) => drives.some((d) => d.activity === a);
  /** @type {Activity} */
  const activity = has("attention") ? "attention" : has("waiting") ? "waiting" : has("busy") ? "busy" : drives.length ? "ok" : "idle";
  /** @type {NavStatus} */
  const out = { activity, lines, empty: "No drives" };
  const working = drives.find((d) => d.activity === "busy" && d.progress !== undefined);
  if (activity === "busy" && working) out.progress = working.progress;
  if (drives.some((d) => d.running)) out.poll_s = 2;
  return out;
}

/**
 * What the page offers for a drive, and the note it says instead when it offers less.
 * @param {Drive} d
 * @param {Drive | undefined} running a drive a job works on, if one does (the node does one at a time)
 * @param {Drive | undefined} waiting another drive whose plan waits for OK, if one does
 * @returns {{ buttons: Button[], note: string | null, dropsPlanOf: string | null }}
 */
function offer(d, running, waiting) {
  /** @type {Button[]} */
  const buttons = [];
  /** @type {string | null} */
  let note = null;
  /** @type {string | null} */
  let dropsPlanOf = null;
  if (d.ejected) return { buttons, note, dropsPlanOf };
  if (d.running) buttons.push({ id: "cancel", label: "Cancel import" });
  else if (d.phase === "planned") {
    if (d.newFiles > 0) buttons.push({ id: "start", label: "Start import", primary: true }, { id: "cancel", label: "Not now" });
    else buttons.push({ id: "cancel", label: "Close" });
  } else if (d.importable) {
    if (running) note = `${running.label} is being imported. This drive can be imported after it.`;
    else {
      buttons.push({ id: "plan", label: d.phase ? "Import again" : "Import into inbox", primary: true });
      if (waiting) {
        dropsPlanOf = waiting.label;
        note = `A plan for ${waiting.label} is waiting; planning this drive drops it.`;
      }
    }
  } else if (d.recorder) note = "A recorder card: import its takes from Recordings.";
  if (d.activity === "attention" && ["failed", "done"].includes(d.phase) && !d.acknowledged) buttons.push({ id: "dismiss", label: "Dismiss" });
  buttons.push({ id: "eject", label: "Eject" });
  return { buttons, note, dropsPlanOf };
}

/**
 * The page's model: each drive with its buttons, and the words when there are none.
 * @param {unknown} devices
 * @param {unknown} status
 * @param {Options} [opts]
 * @returns {{ drives: PageDrive[], empty: string | null, busy: boolean }}
 */
export function pageModel(devices, status, opts) {
  const drives = driveStates(devices, status, opts);
  const running = drives.find((d) => d.running);
  const waiting = drives.find((d) => d.phase === "planned");
  return {
    drives: drives.map((d) => ({ ...d, ...offer(d, running && running !== d ? running : undefined, waiting && waiting !== d ? waiting : undefined) })),
    empty: drives.length ? null : "No drives connected. Plug a USB drive or a card into the node.",
    busy: !!running,
  };
}

/**
 * What the page does about a refused request (ADR-049 7.2): `retry` is busy or unreachable, so wait
 * `seconds` before asking again and do not hammer; `gone` is a drive that is no longer there;
 * `failed` is anything else (the page looks again after every action, so a plan that went stale is
 * seen at once).
 * @param {any} e
 * @returns {{ kind: "retry", seconds: number } | { kind: "gone" } | { kind: "failed" }}
 */
export function outcomeOf(e) {
  const kind = e && typeof e.kind === "string" ? e.kind : "";
  if (kind === "busy" || kind === "unavailable" || kind === "unreachable" || kind === "rate_limited") {
    const given = typeof e.retryAfter === "number" && e.retryAfter >= 0 ? e.retryAfter : 5;
    return { kind: "retry", seconds: Math.max(1, Math.min(60, Math.ceil(given))) };
  }
  if (kind === "not_found") return { kind: "gone" };
  return { kind: "failed" };
}

/** What to ask before ejecting a drive a job still works on. @param {string} label */
export const ejectWhileRunning = (label) => ({
  title: "Eject " + label + "?",
  body: "An import is still working on this drive. Ejecting stops it; what is already copied stays, and importing again carries on with the rest.",
  confirmLabel: "Stop and eject",
  destructive: true,
});

/** What to ask before planning a drive while another drive's plan waits. @param {string} waiting */
export const planDropsPlan = (waiting) => ({
  title: "Plan this drive?",
  body: `A plan for ${waiting} is waiting for your OK. Planning this drive drops it; ${waiting} can be planned again after.`,
  confirmLabel: "Plan this drive",
  destructive: false,
});

/**
 * Which button keeps the focus when the page is drawn again (every button is `data-k` =
 * "<drive>:<button>"). The button that had it if it is still there; else the first button of the
 * same drive (the button pressed is often gone: Start, Cancel); else none.
 * @param {string | null} focused the `data-k` that had the focus, if one did
 * @param {string[]} present the `data-k` of every button now, in order
 * @returns {string | null}
 */
export function focusTarget(focused, present) {
  if (!focused) return null;
  if (present.includes(focused)) return focused;
  const drive = focused.slice(0, focused.lastIndexOf(":") + 1);
  return drive ? present.find((k) => k.startsWith(drive)) ?? null : null;
}
