// @ts-check
// The Drives extension's conversation with the USB source, through the host (ADR-049 section 6): the
// requests, the reading of the answers, and what each action of the menu and the page does about a
// refusal. The host is injected, so a test passes a fake one. What the answers mean is `drivesLogic.js`.
import { drivesNavStatus, ejectWhileRunning, outcomeOf, pageModel, planDropsPlan } from "./drivesLogic.js";
import { PAGE_SIZE, pageRows, rekordboxRefusal } from "./rekordboxLogic.js";

/** @typedef {import("../../mdma-console/types/host.d.ts").Host} Host */
/** @typedef {import("./drivesLogic.js").PageDrive} PageDrive */
/** @typedef {{ devices: any[], status: any, lines: string[] }} Loaded what the node says: the drives, the job, and the words for the job */

export const listDevices = () => ({ type: "Devices", op: "ListDevices" });
export const importStatus = () => ({ type: "Import", op: "Status" });
/** @param {string} device */
export const planImport = (device) => ({ type: "Import", op: "Plan", device });
/** @param {string} device @param {number} planId */
export const startImport = (device, planId) => ({ type: "Import", op: "Start", device, plan_id: planId });
export const cancelImport = () => ({ type: "Import", op: "Cancel" });
/** @param {number} job */
export const dismissJob = (job) => ({ type: "Import", op: "Dismiss", job });
/** @param {string} device */
export const planRekordbox = (device) => ({ type: "Import", op: "PlanRekordbox", device });
/** @param {string} device @param {number} planId @param {ReturnType<typeof import("./rekordboxLogic.js").buildSelection>} selection */
export const startRekordbox = (device, planId, selection) => ({ type: "Import", op: "StartRekordbox", device, plan_id: planId, selection });
/** @param {number} planId @param {import("./rekordboxLogic.js").Section} section @param {number} offset @param {number} limit */
export const planPage = (planId, section, offset, limit) => ({ type: "Import", op: "PlanPage", plan_id: planId, section, offset, limit });
/** @param {string} device */
export const ejectDevice = (device) => ({ type: "Devices", op: "Eject", device });

/**
 * The payload of an answer of the source, `{ type, data: { op, ... } }`.
 * @param {any} answer
 * @param {string} type
 * @param {string} op
 */
function dataOf(answer, type, op) {
  if (!answer || answer.type !== type || !answer.data || answer.data.op !== op) throw new Error("The node's answer was not the one asked for.");
  return answer.data;
}

/**
 * The drives and the import job, as the node says they are now. Both are answered from the node's
 * memory, so asking often is cheap.
 * @param {Host} host
 * @returns {Promise<Loaded>}
 */
export async function loadDrives(host) {
  const [listed, status] = await Promise.all([host.request(listDevices()), host.request(importStatus())]);
  const devices = dataOf(listed, "Devices", "Devices").devices;
  if (!Array.isArray(devices)) throw new Error("The node's list of drives could not be read.");
  const job = dataOf(status, "Import", "Status");
  return { devices, status: job.status ?? null, lines: Array.isArray(job.lines) ? job.lines : [] };
}

/**
 * One page of a part of the rekordbox plan `planId`. A refusal is thrown as it came (the caller
 * reads it with `rekordboxRefusal`); an answer that is not the page asked for is an error.
 * @param {Host} host @param {number} planId @param {import("./rekordboxLogic.js").Section} section @param {number} offset @param {number} [limit]
 * @returns {Promise<{ total: number, items: any[] }>}
 */
export async function loadPage(host, planId, section, offset, limit = PAGE_SIZE) {
  const answer = await host.request(planPage(planId, section, offset, limit));
  const rows = pageRows(dataOf(answer, "Import", "Page"), planId, section, offset);
  if (!rows) throw new Error("The node's page was not the one asked for.");
  return rows;
}

/** What each action is called in "Couldn't ...". */
const WHAT = {
  plan: "plan the import",
  plan_rekordbox: "plan the rekordbox import",
  start: "start the import",
  start_rekordbox: "start the rekordbox import",
  cancel: "cancel the import",
  dismiss: "dismiss it",
  eject: "eject",
};

/**
 * @typedef {object} Done what an action came to
 * @property {boolean} ok it was carried out
 * @property {string | null} notice what the page says (a refusal in the node's words), or null
 * @property {number | null} retrySeconds wait this long before asking again (busy), or null
 * @property {boolean} gone the drive is no longer there
 * @property {unknown} error the refusal itself
 * @property {boolean} replan the plan is gone or not this one: the page offers to plan again
 */

/**
 * What the toast says of an ejected drive: the node powered it off, left it on the bus on purpose (a
 * card reader, other partitions still attached: no fault wording), or could not power it off. An
 * answer with no `power` (a node from before power-off) is the last.
 * @param {string} label @param {{ result?: string } | undefined} power
 */
export const ejectedToast = (label, power) => {
  if (power?.result === "done") return `${label} is ejected and powered off; safe to remove.`;
  if (power?.result === "skipped") return `${label} is ejected; safe to remove.`;
  return `${label} is ejected; safe to remove (couldn't power it off).`;
};

/** @param {Partial<Done>} [over] @returns {Done} */
const done = (over) => ({ ok: true, notice: null, retrySeconds: null, gone: false, error: null, replan: false, ...over });

/**
 * Carry out one of the page's actions on `drive`, then ask the menu entry to look at once (it polls
 * slowly while idle). A refusal is not thrown: it comes back as what it means (`notice`,
 * `retrySeconds`, `gone`), so the page can word it and not hammer the node. The menu is asked also
 * after a refusal (what the node says may have changed), but not when nothing was sent (the person
 * declined the question, or there was no plan to start).
 * @param {Host} host
 * @param {Actor} drive
 * @param {ActionId} id
 * @param {{ selection?: any }} [with_] `start_rekordbox`: the selection (`buildSelection`)
 * @returns {Promise<Done>}
 */
export async function perform(host, drive, id, with_ = {}) {
  const result = await attempt(host, drive, id, with_);
  if (result.ok || result.error) host.refreshNav();
  return result;
}

/** @typedef {"plan" | "plan_rekordbox" | "start" | "start_rekordbox" | "cancel" | "dismiss" | "eject"} ActionId */
/** @typedef {Pick<PageDrive, "key" | "label" | "running" | "planId" | "job"> & { dropsPlanOf?: string | null, allSent?: boolean }} Actor */

/** @param {ActionId} id */
const isRekordbox = (id) => id === "plan_rekordbox" || id === "start_rekordbox";

/** @param {Host} host @param {Actor} drive @param {ActionId} id @param {{ selection?: any }} with_ @returns {Promise<Done>} */
async function attempt(host, drive, id, with_) {
  try {
    // once every file is sent the stick is unmounted: an eject lets the job go on, so nothing is asked
    if (id === "eject" && drive.running && !drive.allSent && !(await host.confirm(ejectWhileRunning(drive.label)))) return done({ ok: false });
    if ((id === "plan" || id === "plan_rekordbox") && drive.dropsPlanOf && !(await host.confirm(planDropsPlan(drive.dropsPlanOf)))) return done({ ok: false });
    if (id === "plan") await host.request(planImport(drive.key));
    else if (id === "plan_rekordbox") await host.request(planRekordbox(drive.key));
    else if (id === "start_rekordbox") {
      if (drive.planId === null) return done({ ok: false, replan: true, notice: "There is no plan to start. Plan the import again." });
      if (!with_.selection) return done({ ok: false, notice: "Choose what to import first." });
      await host.request(startRekordbox(drive.key, drive.planId, with_.selection));
    } else if (id === "start") {
      if (drive.planId === null) return done({ ok: false, notice: "There is no plan to start. Plan the import again." });
      await host.request(startImport(drive.key, drive.planId));
    } else if (id === "cancel") await host.request(cancelImport());
    else if (id === "dismiss") await host.request(dismissJob(drive.job));
    else {
      const answer = await host.request(ejectDevice(drive.key));
      // A node from before power-off says nothing of it: not powered off.
      host.toast(ejectedToast(drive.label, answer?.data?.power));
    }
    return done();
  } catch (e) {
    if (isRekordbox(id)) {
      const typed = rekordboxRefusal(e);
      if (typed.kind === "replan") return done({ ok: false, error: e, notice: typed.text, replan: true });
      if (typed.kind === "message") return done({ ok: false, error: e, notice: typed.text });
    }
    const out = outcomeOf(e);
    const failed = host.failure(WHAT[id], e);
    if (out.kind === "gone") return done({ ok: false, gone: true, error: e, notice: `${drive.label} is no longer connected.` });
    if (out.kind === "retry") return done({ ok: false, error: e, notice: failed, retrySeconds: out.seconds });
    return done({ ok: false, error: e, notice: failed });
  }
}

/**
 * Eject the drive `key`, as the menu and the page both do: look again first, so that the question
 * (is a job still working on it?) is asked of what the node says now, not of what was drawn a moment
 * ago.
 * @param {Host} host
 * @param {string} key
 * @param {{ reload: () => Promise<Loaded>, model: (loaded: Loaded) => { drives: PageDrive[] } }} how
 * @returns {Promise<Done>}
 */
export async function ejectByKey(host, key, { reload, model }) {
  const drive = model(await reload()).drives.find((d) => d.key === key);
  if (!drive) return done({ ok: false, gone: true, notice: "That drive is already gone." });
  return perform(host, drive, "eject");
}

/**
 * What the menu entry and the page share: one load of the node's answers at a time, the last answer
 * and when it came (reused while it is under `freshMs` old), and who wants to hear of a new one.
 * @param {Host} host
 * @param {{ now?: () => number, freshMs?: number }} [opts] a clock, for tests
 */
export function createDrives(host, { now = () => Date.now(), freshMs = 1000 } = {}) {
  let started = 0;
  let applied = 0;
  /** @type {Promise<Loaded> | null} */
  let inflight = null;
  /** @type {{ at: number, value: Loaded } | null} */
  let last = null;
  /** @type {Set<(loaded: Loaded) => void>} */
  const listeners = new Set();
  /** @param {Loaded} loaded */
  const model = (loaded) => pageModel(loaded.devices, loaded.status, { formatBytes: host.formatBytes, lines: loaded.lines });

  /** @returns {Promise<Loaded>} */
  function start() {
    const mine = ++started;
    const p = loadDrives(host)
      .then((value) => {
        // An answer that was asked for before a fresher one came is not shown over it.
        if (mine > applied) {
          applied = mine;
          last = { at: now(), value };
          for (const fn of [...listeners]) fn(value);
        }
        return last ? last.value : value;
      })
      .finally(() => {
        if (inflight === p) inflight = null;
      });
    inflight = p;
    return p;
  }

  /**
   * The node's answers: the one on its way, or the last when it is fresh, else a new load. `fresh`
   * always asks again (after an action, or for the page's own poll).
   * @param {{ fresh?: boolean }} [how]
   */
  function load({ fresh = false } = {}) {
    if (!fresh) {
      if (inflight) return inflight;
      if (last && now() - last.at < freshMs) return Promise.resolve(last.value);
    }
    return start();
  }

  /** Eject `key`, after looking again. @param {string} key */
  const eject = (key) => ejectByKey(host, key, { reload: () => load({ fresh: true }), model });

  return {
    load,
    model,
    /** The last answer, if there has been one. */
    last: () => (last ? last.value : null),
    /** `fn` hears every answer that is applied (from whoever asked); returns how to stop hearing. @param {(loaded: Loaded) => void} fn */
    onLoaded(fn) {
      listeners.add(fn);
      return () => void listeners.delete(fn);
    },
    /** `nav.drives.status()` */
    async navStatus() {
      const loaded = await load();
      return drivesNavStatus(loaded.devices, loaded.status, { formatBytes: host.formatBytes, lines: loaded.lines });
    },
    eject,
    /**
     * `nav.drives.action(actionId, lineKey)`: eject. A drive that is gone already is a note, not a
     * failure; a refusal is thrown as it came, so that the console words it.
     * @param {string} actionId
     * @param {string} key
     */
    async navAction(actionId, key) {
      if (actionId !== "eject") return;
      const result = await eject(key);
      if (result.gone) return void host.toast(result.notice ?? "That drive is already gone.");
      if (!result.ok && result.error) throw result.error;
    },
  };
}
