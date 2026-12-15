// What the Drives menu entry and page show for the answers of the USB source (ADR-049 3.1, 8).
// The shapes come from fixtures/*.json, which the protocol's own Rust types read and write.
import { NO_NAME, driveStates, drivesNavStatus, ejectWhileRunning, focusTarget, outcomeOf, pageModel, planDropsPlan, sayParts } from "../drivesLogic.js";
import { describeStatus, navStatusOf } from "../../../mdma-console/static/js/navLogic.js";
import { copying, ejected, entry, job, noMedium, planned } from "./fixtures.js";
import { same } from "./pageKit.js";


Deno.test("sayParts: the first line is the headline, the rest are details; no lines, no headline", () => {
  same(sayParts(["6 new tracks to copy", "1 duplicate on the drive, copied once"]), { head: "6 new tracks to copy", details: ["1 duplicate on the drive, copied once"] });
  same(sayParts(["copying 3/9 files"]), { head: "copying 3/9 files", details: [] });
  same(sayParts([]), { head: null, details: [] });
});

/** What the console would make of a status, so that a status it would clamp or drop fails here. */
const asConsoleSees = (status) => navStatusOf(status);

Deno.test("no drives: idle, the empty line, no poll hint, no summary of its own", () => {
  const s = drivesNavStatus([], null);
  same(s, { activity: "idle", lines: [], empty: "No drives" });
  same(asConsoleSees(s).activity, "idle");
});

Deno.test("one drive that is ready: ok, a line with a stable key and an eject action", () => {
  const s = drivesNavStatus([entry("sda1")], null);
  same(s.activity, "ok");
  same(s.lines, [{ key: "sda1", text: "MUSIC", detail: "Ready", activity: "ok", action: { id: "eject", icon: "eject", label: "Eject MUSIC" } }]);
  same("poll_s" in s, false);
  same("summary" in s, false);
  // the console keeps every part of it, and words the description itself
  const seen = asConsoleSees(s);
  same(seen.lines.length, 1);
  same(seen.lines[0].action.id, "eject");
  same(describeStatus("Drives", seen), "Drives: connected MUSIC, Ready");
});

Deno.test("a drive with no label is NO NAME, and the size is on the page", () => {
  const s = drivesNavStatus([entry("sdb1", null)], null);
  same(s.lines[0].text, NO_NAME);
  same(s.lines[0].action.label, "Eject NO NAME");
  same(driveStates([entry("sdb1", null)], null, { formatBytes: (n) => n / 1e9 + " GB" })[0].subtitle, "32 GB");
});

Deno.test("copying: busy with progress and a detail, and the nav asks for a poll every 2 s", () => {
  const s = drivesNavStatus([entry("sda1")], copying());
  same(s.activity, "busy");
  same(s.progress, 1 / 3);
  same(s.lines[0].detail, "Copying 3 of 9");
  same(s.lines[0].activity, "busy");
  same(s.lines[0].progress, 1 / 3);
  same(s.poll_s, 2);
  same(asConsoleSees(s).pollS, 2);
});

Deno.test("planning and hashing are busy too; a hashing job reads its own counts", () => {
  same(drivesNavStatus([entry("sda1")], job("mounting")).lines[0].detail, "Looking at the drive");
  same(drivesNavStatus([entry("sda1")], job("scanning")).poll_s, 2);
  const hashing = job("hashing", { progress: { ...job("hashing").progress, files_done: 2, files_total: 4 } });
  const s = drivesNavStatus([entry("sda1")], hashing);
  same(s.lines[0].detail, "Checking 2 of 4");
  same(s.lines[0].progress, 0.5);
});

Deno.test("a plan that waits for OK is waiting (an i, not a !), and nothing is polled faster for it", () => {
  const s = drivesNavStatus([entry("sda1")], planned());
  same(s.activity, "waiting");
  same([s.lines[0].detail, s.lines[0].activity], ["Plan ready, waiting for OK", "waiting"]);
  same("poll_s" in s, false);
  // the console knows the value
  same(asConsoleSees(s).activity, "waiting");
  same(describeStatus("Drives", asConsoleSees(s)), "Drives: waiting for you MUSIC, Plan ready, waiting for OK");
});

Deno.test("overall activity: attention beats waiting beats busy beats ok beats idle", () => {
  const conflict = entry("sde1", "X", { state: "conflict", id: "x" });
  same(drivesNavStatus([entry("sda1"), conflict], planned()).activity, "attention");
  same(drivesNavStatus([entry("sda1"), entry("sdb1", "B")], planned()).activity, "waiting");
  same(drivesNavStatus([entry("sda1"), entry("sdb1", "B")], copying()).activity, "busy");
  same(drivesNavStatus([entry("sda1")], null).activity, "ok");
  same(drivesNavStatus([], null).activity, "idle");
  // a failed import, a done one with failures, a card conflict and an unreadable drive stay attention
  same(drivesNavStatus([entry("sda1")], job("failed", { error: "x", job: 4 })).activity, "attention");
  same(drivesNavStatus([entry("sda1")], job("done", { imported: 8, failed: 1 })).activity, "attention");
  same(drivesNavStatus([conflict], null).activity, "attention");
  same(drivesNavStatus([entry("sdf1", "OLD", { state: "unreadable", cause: "failed", message: "x" })], null).activity, "attention");
});

Deno.test("an ejected drive says it is safe to remove: ok, no eject action; the job of it is not said", () => {
  const s = drivesNavStatus([ejected("sda1")], null);
  same(s.activity, "ok");
  same(s.lines, [{ key: "sda1", text: "MUSIC", detail: "Ejected, safe to remove", activity: "ok" }]);
  same(asConsoleSees(s).lines[0].action, undefined);
  same(drivesNavStatus([ejected("sda1")], copying()).lines[0].detail, "Ejected, safe to remove");
  const d = driveStates([ejected("sda1")], planned())[0];
  same([d.ejected, d.importable, d.running, d.planId, d.lines], [true, false, false, null, []]);
  // not ejected says so too
  same(driveStates([entry("sda1")], null)[0].ejected, false);
});

Deno.test("page: an ejected drive offers nothing, not even the import or eject", () => {
  const m = pageModel([ejected("sda1"), entry("sdb1", "B")], null);
  same(m.drives[0].buttons, []);
  same(m.drives[0].detail, "Ejected, safe to remove");
  same(m.drives[0].note, null);
  same(buttons(m, "sdb1"), ["plan", "plan_rekordbox", "eject"]);
  // a plan waiting on an ejected drive is no plan to drop
  same(pageModel([ejected("sda1"), entry("sdb1", "B")], planned()).drives[1].dropsPlanOf, null);
});

Deno.test("a failed import needs attention until the node says it was seen; a new job is not seen", () => {
  const failed = job("failed", { error: "failed to mount sda1: no driver", job: 4 });
  const s = drivesNavStatus([entry("sda1")], failed);
  same([s.activity, s.lines[0].detail], ["attention", "Import failed"]);
  same(drivesNavStatus([entry("sda1")], { ...failed, acknowledged: true }).activity, "ok");
  // the same failure again is another job: the node says it was not seen
  same(drivesNavStatus([entry("sda1")], { ...failed, job: 5, acknowledged: false }).activity, "attention");
});

Deno.test("done is ok and says how many; files that failed need attention until seen", () => {
  const ok = drivesNavStatus([entry("sda1")], job("done", { imported: 9 }));
  same([ok.activity, ok.lines[0].detail], ["ok", "Imported 9 files"]);
  same(drivesNavStatus([entry("sda1")], job("done", { imported: 1 })).lines[0].detail, "Imported 1 file");
  const partly = job("done", { imported: 8, failed: 1 });
  const s = drivesNavStatus([entry("sda1")], partly);
  same([s.activity, s.lines[0].detail], ["attention", "Imported 8, 1 failed"]);
  same(drivesNavStatus([entry("sda1")], { ...partly, acknowledged: true }).lines[0].detail, "Imported 8 files");
  same(drivesNavStatus([entry("sda1")], job("cancelled", { imported: 2 })).lines[0].detail, "Ready");
});

Deno.test("two drives: the job is of one; attention beats busy beats ok", () => {
  const two = [entry("sda1"), entry("sdb1", null)];
  const s = drivesNavStatus(two, copying());
  same(s.lines.map((l) => [l.key, l.text, l.detail, l.activity]), [["sda1", "MUSIC", "Copying 3 of 9", "busy"], ["sdb1", "NO NAME", "Ready", "ok"]]);
  same(s.activity, "busy");
  same(drivesNavStatus(two, job("failed", { device: "sdb1" })).activity, "attention");
  same(drivesNavStatus(two, null).activity, "ok");
});

Deno.test("a job of a drive that is gone is not shown", () => {
  const s = drivesNavStatus([entry("sdb1")], copying());
  same(s.lines.map((l) => l.detail), ["Ready"]);
  same("poll_s" in s, false);
});

Deno.test("a reader with no card is no drive; a recorder card, a conflict and an unreadable one are said", () => {
  const recorder = entry("sdd1", "DR-40X", { state: "registered", registration: {} });
  const clone = entry("sde1", "DR-40X", { state: "conflict", id: "x" });
  const ntfs = entry("sdf1", "OLD", { state: "unreadable", cause: "unsupported_filesystem", filesystem: "ntfs" });
  const s = drivesNavStatus([noMedium, recorder, clone, ntfs], null);
  same(s.lines.map((l) => [l.key, l.detail, l.activity]), [
    ["sdd1", "Recorder card", "ok"],
    ["sde1", "Same id as another card", "attention"],
    ["sdf1", "Cannot read this file system", "idle"],
  ]);
  same(asConsoleSees(s).lines.length, 3);
});

Deno.test("junk answers are no drives, not a crash", () => {
  same(drivesNavStatus(null, "x").lines, []);
  same(drivesNavStatus([null, 3, { nodevice: 1 }], { phase: 1 }).lines, []);
});

// ---- the page model ---------------------------------------------------------------------------------

const buttons = (model, key = "sda1") => model.drives.find((d) => d.key === key).buttons.map((b) => b.id);
const words = ["a line"];

Deno.test("page: a drive that is ready offers the import and eject; no drives says what to do", () => {
  const m = pageModel([entry("sda1")], null);
  same(buttons(m), ["plan", "plan_rekordbox", "eject"]);
  same(m.drives[0].buttons[0], { id: "plan", label: "Import into inbox", primary: true });
  same(m.busy, false);
  same(pageModel([], null), { drives: [], empty: "No drives connected. Plug a USB drive or a card into the node.", busy: false });
});

Deno.test("page: a plan that waits shows the node's words, and offers start and not now", () => {
  const d = pageModel([entry("sda1")], planned(), { lines: ["5 new (50 bytes)"] }).drives[0];
  same(d.buttons.map((b) => b.id), ["start", "cancel", "eject"]);
  same(d.buttons[0].label, "Start import");
  same(d.lines, ["5 new (50 bytes)"]);
  same(d.planId, 3);
  same(d.newFiles, 5);
});

Deno.test("page: a plan with nothing new offers no start", () => {
  const d = pageModel([entry("sda1")], planned(0)).drives[0];
  same(d.buttons.map((b) => b.id), ["cancel", "eject"]);
  same(d.buttons[0].label, "Close");
});

Deno.test("page: while it runs: progress, the node's line, cancel and eject", () => {
  const m = pageModel([entry("sda1")], copying(), { lines: ["copying 3/9 files"] });
  same(buttons(m), ["cancel", "eject"]);
  same([m.busy, m.drives[0].running, m.drives[0].progress, m.drives[0].lines], [true, true, 1 / 3, ["copying 3/9 files"]]);
});

Deno.test("page: a failed import says why, offers it again and a dismiss; once seen it says nothing of it", () => {
  const failed = job("failed", { error: "failed to mount sda1: no driver", job: 7 });
  const d = pageModel([entry("sda1")], failed, { lines: words }).drives[0];
  same(d.buttons.map((b) => [b.id, b.label]), [["plan", "Import again"], ["plan_rekordbox", "Import as rekordbox stick"], ["dismiss", "Dismiss"], ["eject", "Eject"]]);
  same([d.error, d.lines, d.job], ["failed to mount sda1: no driver", words, 7]);
  const seen = pageModel([entry("sda1")], { ...failed, acknowledged: true }, { lines: words }).drives[0];
  same(seen.buttons.map((b) => b.id), ["plan", "plan_rekordbox", "eject"]);
  same([seen.error, seen.lines, seen.acknowledged], [null, [], true]);
});

Deno.test("page: a done import offers it again; while another drive runs this one waits", () => {
  same(buttons(pageModel([entry("sda1")], job("done", { imported: 2 }))), ["plan", "plan_rekordbox", "eject"]);
  const two = pageModel([entry("sda1"), entry("sdb1", null)], copying());
  same(buttons(two, "sda1"), ["cancel", "eject"]);
  same(buttons(two, "sdb1"), ["eject"]);
  same(two.drives[1].note, "MUSIC is being imported. This drive can be imported after it.");
});

Deno.test("page: planning a drive while a plan waits on another says it drops that plan", () => {
  const two = pageModel([entry("sda1"), entry("sdb1", "STICK")], planned());
  const other = two.drives[1];
  same(buttons(two, "sdb1"), ["plan", "plan_rekordbox", "eject"]);
  same([other.dropsPlanOf, other.note], ["MUSIC", "A plan for MUSIC is waiting; planning this drive drops it."]);
  same(two.drives[0].dropsPlanOf, null);
  same(planDropsPlan("MUSIC").body.includes("MUSIC"), true);
  same(pageModel([entry("sda1"), entry("sdb1", "STICK")], null).drives[1].dropsPlanOf, null);
});

Deno.test("page: a recorder card, a conflict and an unreadable drive can only be ejected", () => {
  const m = pageModel([entry("sdd1", "DR-40X", { state: "registered", registration: {} }), entry("sde1", "X", { state: "conflict", id: "x" })], null);
  same(buttons(m, "sdd1"), ["eject"]);
  same(m.drives[0].note, "A recorder card: import its takes from Recordings.");
  same(buttons(m, "sde1"), ["eject"]);
});

// ---- refusals and focus -----------------------------------------------------------------------------

Deno.test("outcomeOf: busy waits as long as the node said, bounded; not_found is gone; the rest failed", () => {
  same(outcomeOf({ kind: "busy", retryAfter: 7 }), { kind: "retry", seconds: 7 });
  same(outcomeOf({ kind: "busy", retryAfter: null }), { kind: "retry", seconds: 5 });
  same(outcomeOf({ kind: "busy", retryAfter: 0 }), { kind: "retry", seconds: 1 });
  same(outcomeOf({ kind: "busy", retryAfter: 9999 }), { kind: "retry", seconds: 60 });
  same(outcomeOf({ kind: "unreachable", retryAfter: null }), { kind: "retry", seconds: 5 });
  same(outcomeOf({ kind: "not_found" }), { kind: "gone" });
  same(outcomeOf({ kind: "conflict" }), { kind: "failed" });
  same(outcomeOf({ kind: "failed" }), { kind: "failed" });
  same(outcomeOf(new Error("x")), { kind: "failed" });
  same(outcomeOf(null), { kind: "failed" });
});

Deno.test("ejecting while a job works is asked first, destructively", () => {
  const ask = ejectWhileRunning("MUSIC");
  same([ask.title, ask.destructive, ask.confirmLabel], ["Eject MUSIC?", true, "Stop and eject"]);
});

Deno.test("focusTarget: the same button, else the first of the same drive, else nothing", () => {
  const present = ["sda1:cancel", "sda1:eject", "sdb1:plan", "sdb1:eject"];
  same(focusTarget("sda1:eject", present), "sda1:eject");
  same(focusTarget("sda1:start", present), "sda1:cancel"); // Start was pressed and is gone
  same(focusTarget("sdb1:plan", ["sda1:eject"]), null); // the drive is gone
  same(focusTarget(null, present), null);
  same(focusTarget("garbage", present), null);
});
