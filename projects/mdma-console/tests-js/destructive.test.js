// Destructive flows: bin with Undo, and irreversible actions behind a confirm.
// Toast, confirm and the requests are fakes, so nothing here needs a page or a timer.
import { binWithUndo, confirmIrreversible, confirmText, refusalsFrom, restoreRefused, runRestore } from "../static/js/destructive.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

const apiError = (status, body) => Object.assign(new Error("api"), { status, body });

/** A toast that remembers what it was told: `said` are the messages, `last()` the latest with its action and label. */
function fakeToast() {
  const shown = [];
  const toast = (msg, act, label) => shown.push({ msg, act, label });
  toast.said = () => shown.map((s) => s.msg);
  toast.last = () => shown[shown.length - 1];
  return toast;
}

/** A confirm that is answered by hand: `accept()` runs what the dialog would. */
function fakeConfirm() {
  const asked = [];
  const confirm = (title, text, ok, fn) => asked.push({ title, text, ok, fn });
  confirm.asked = asked;
  confirm.accept = () => asked[asked.length - 1].fn();
  return confirm;
}

const PLAYLIST = {
  failWhat: "delete",
  binnedText: "Moved “mix” to the bin",
  restoredText: (res) => "Restored “" + res.name + "”",
  takenText: "There is already a playlist called “mix”.",
  takenLabel: "Open Bin",
};

// ---- bin with Undo

Deno.test("bin: success toasts with Undo, and the request is made once", async () => {
  const toast = fakeToast();
  let binned = 0;
  const ok = await binWithUndo({ ...PLAYLIST, toast, bin: async () => (binned++, { id: "b1" }), restore: async () => ({}) });
  same(ok, true);
  same(binned, 1);
  same(toast.last().msg, "Moved “mix” to the bin");
  same(typeof toast.last().act, "function");
});

Deno.test("bin: Undo restores by what the bin answered", async () => {
  const toast = fakeToast();
  const restored = [];
  const restoredHeard = [];
  await binWithUndo({
    ...PLAYLIST,
    toast,
    bin: async () => ({ id: "b1" }),
    restore: async (binned) => (restored.push(binned.id), { name: "mix" }),
    onRestored: (res) => restoredHeard.push(res.name),
  });
  await toast.last().act();
  same(restored, ["b1"]);
  same(restoredHeard, ["mix"]);
  same(toast.last().msg, "Restored “mix”");
});

Deno.test("bin: onBinned is told before the Undo toast", async () => {
  const order = [];
  const toast = (msg) => order.push("toast");
  await binWithUndo({ ...PLAYLIST, toast, bin: async () => ({ id: "b1" }), restore: async () => ({}), onBinned: async () => order.push("binned") });
  same(order, ["binned", "toast"]);
});

Deno.test("bin: a failed bin says why and offers no Undo", async () => {
  const toast = fakeToast();
  const ok = await binWithUndo({ ...PLAYLIST, toast, bin: async () => Promise.reject(apiError(0)), restore: async () => ({}) });
  same(ok, false);
  same(toast.said(), ["Couldn't delete: The node did not answer. Try again in a moment."]);
  same(toast.last().act, undefined);
});

Deno.test("bin: a failure the caller has words for uses them", async () => {
  const toast = fakeToast();
  await binWithUndo({ ...PLAYLIST, toast, own: { 409: "Changed elsewhere." }, bin: async () => Promise.reject(apiError(409)), restore: async () => ({}) });
  same(toast.said(), ["Changed elsewhere."]);
});

Deno.test("bin: a refused bin says the injected reason", async () => {
  const toast = fakeToast();
  const reasons = refusalsFrom({ job_running: () => "An import, a render or a purge is running." });
  await binWithUndo({ ...PLAYLIST, toast, reasons, bin: async () => Promise.reject(apiError(409, { reason: "job_running" })), restore: async () => ({}) });
  same(toast.said(), ["An import, a render or a purge is running."]);
});

// ---- restore outcomes

Deno.test("restore: restored carries what the request answered", async () => {
  same(await runRestore(async () => ({ name: "mix" })), { kind: "restored", value: { name: "mix" } });
});

Deno.test("restore: a taken name (409) is its own outcome", async () => {
  same(await runRestore(async () => Promise.reject(apiError(409))), { kind: "taken" });
});

Deno.test("restore: a refusal with a reason says it, even on a 409", async () => {
  const reasons = refusalsFrom({ purged_needs_card: (body) => (body.device_name ? "Needs the card of " + body.device_name + "." : "Needs the card it was recorded on.") });
  const named = await runRestore(async () => Promise.reject(apiError(409, { reason: "purged_needs_card", device_name: "Tascam" })), { reasons });
  same(named, { kind: "refused", text: "Needs the card of Tascam." });
  const unnamed = await runRestore(async () => Promise.reject(apiError(409, { reason: "purged_needs_card" })), { reasons });
  same(unnamed, { kind: "refused", text: "Needs the card it was recorded on." });
});

Deno.test("restore: any other failure says why, with the caller's words for a status", async () => {
  const own = { 404: "That is no longer in the bin" };
  same(await runRestore(async () => Promise.reject(apiError(404)), { own }), { kind: "failed", text: "That is no longer in the bin" });
  same(await runRestore(async () => Promise.reject(apiError(0))), { kind: "failed", text: "Couldn't restore: The node did not answer. Try again in a moment." });
});

Deno.test("bin: Undo toasts a taken name with the caller's action", async () => {
  const toast = fakeToast();
  let opened = 0;
  await binWithUndo({ ...PLAYLIST, toast, onTaken: () => opened++, bin: async () => ({ id: "b1" }), restore: async () => Promise.reject(apiError(409)) });
  await toast.last().act();
  same(toast.last().msg, "There is already a playlist called “mix”.");
  same(toast.last().label, "Open Bin");
  toast.last().act();
  same(opened, 1);
});

Deno.test("bin: Undo that fails says why", async () => {
  const toast = fakeToast();
  await binWithUndo({ ...PLAYLIST, toast, bin: async () => ({ id: "b1" }), restore: async () => Promise.reject(apiError(404)), restoreOwn: { 404: "Gone from the bin" } });
  await toast.last().act();
  same(toast.last().msg, "Gone from the bin");
});

// ---- irreversible actions

Deno.test("confirmText: one wording for every irreversible delete", () => {
  same(confirmText("the playlist"), "This permanently deletes the playlist. It can't be undone.");
  same(confirmText("3 playlists"), "This permanently deletes 3 playlists. It can't be undone.");
});

Deno.test("irreversible: asks first, and a declined confirm does nothing", async () => {
  const confirm = fakeConfirm();
  const toast = fakeToast();
  let performed = 0;
  confirmIrreversible({ confirm, toast, title: "Purge “mix”?", what: "the playlist", okLabel: "Purge", failWhat: "purge", perform: async () => performed++ });
  same(confirm.asked.length, 1);
  same(confirm.asked[0], { title: "Purge “mix”?", text: confirmText("the playlist"), ok: "Purge", fn: confirm.asked[0].fn });
  same(performed, 0);
  same(toast.said(), []);
});

Deno.test("irreversible: a text of its own replaces the standard sentence", () => {
  const confirm = fakeConfirm();
  confirmIrreversible({ confirm, toast: fakeToast(), title: "Purge?", text: "Its audio goes for good.", okLabel: "Purge", failWhat: "purge", perform: async () => 1 });
  same(confirm.asked[0].text, "Its audio goes for good.");
});

Deno.test("a restore no refusal explains says the same for each noun", () => {
  same(restoreRefused("track"), "The node could not restore that track right now.");
  same(restoreRefused("recording"), "The node could not restore that recording right now.");
});

Deno.test("irreversible: an accepted confirm performs and reports", async () => {
  const confirm = fakeConfirm();
  const toast = fakeToast();
  const after = [];
  confirmIrreversible({ confirm, toast, title: "Empty?", what: "2 playlists", okLabel: "Empty bin", failWhat: "empty the bin", perform: async () => "ok", done: () => "Bin emptied", after: () => after.push("drawn") });
  await confirm.accept();
  same(toast.said(), ["Bin emptied"]);
  same(after, ["drawn"]);
});

Deno.test("irreversible: a failure says why, and after still runs", async () => {
  const confirm = fakeConfirm();
  const toast = fakeToast();
  const after = [];
  confirmIrreversible({ confirm, toast, title: "Empty?", what: "x", okLabel: "Empty", failWhat: "empty the bin", perform: async () => Promise.reject(apiError(0)), after: () => after.push(1) });
  await confirm.accept();
  same(toast.said(), ["Couldn't empty the bin: The node did not answer. Try again in a moment."]);
  same(after, [1]);
});

Deno.test("irreversible: an ignored failure (already gone) says nothing", async () => {
  const confirm = fakeConfirm();
  const toast = fakeToast();
  confirmIrreversible({ confirm, toast, title: "Purge?", what: "x", okLabel: "Purge", failWhat: "purge", ignore: (e) => e.status === 404, perform: async () => Promise.reject(apiError(404)) });
  await confirm.accept();
  same(toast.said(), []);
});

Deno.test("irreversible: the injected reason mapping says a refusal, else the standard failure", async () => {
  const reasons = refusalsFrom({ purged_needs_card: (body) => "Insert the card of " + body.device_name + "." });
  const run = async (e) => {
    const confirm = fakeConfirm();
    const toast = fakeToast();
    confirmIrreversible({ confirm, toast, reasons, title: "Purge?", what: "x", okLabel: "Purge", failWhat: "purge", perform: async () => Promise.reject(e) });
    await confirm.accept();
    return toast.said();
  };
  same(await run(apiError(409, { reason: "purged_needs_card", device_name: "Tascam" })), ["Insert the card of Tascam."]);
  same(await run(apiError(409, { reason: "Unknown" })), ["Couldn't purge: That changed elsewhere. Try again."]);
});

Deno.test("refusalsFrom: no reason, no body, or an unlisted reason is not a refusal", () => {
  const reasons = refusalsFrom({ job_running: () => "running" });
  same(reasons(apiError(409)), null);
  same(reasons(null), null);
  same(reasons(apiError(409, { reason: "Other" })), null);
  same(reasons(apiError(409, { reason: "job_running" })), "running");
});
