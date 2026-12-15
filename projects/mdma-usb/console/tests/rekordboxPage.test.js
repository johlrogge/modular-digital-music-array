// The rekordbox stick import against a fake host: the requests (the usb_protocol fixtures are their
// wire shape), the card on the Drives page, the review with its pages, Start with the selection, the
// refusals, and "you can remove the stick now" (ADR-057).
import { createDrives, loadPage, perform, planPage, planRekordbox, startRekordbox } from "../drivesApi.js";
import { REMOVE_NOW, UPDATE_TO_EXCLUDE } from "../rekordboxLogic.js";
import { fakeHost, refusal } from "../../../mdma-console/tests-js/fixtures/fakeHost.js";
import {
  pageAnswer,
  pageChanges,
  pagePlaylistTracks,
  pagePlaylists,
  planPageRequest,
  planRequestRekordbox,
  refusalDetail,
  refusalUnknownPlaylist,
  rekordboxPlanned,
  rekordboxRunning,
  startRequestRekordbox,
  statusRekordboxSentJson,
  stick,
} from "./fixtures.js";
import { asked, buttonsOf, labels, mount, node, press, same, textsOf, tick, walk } from "./pageKit.js";

const strip = ({ type: _t, ...rest }) => rest;

/** A node with a rekordbox stick; pages answered from the fixtures (any offset: the fixture's rows). */
function stickNode({ status = null, lines = [], others = {} } = {}) {
  const base = node({ devices: [stick()], status, lines, others });
  return (request) => {
    if (request.op === "PlanPage" && !("Import:PlanPage" in others)) {
      const fixture = request.section === "playlists" ? pagePlaylists : pagePlaylistTracks;
      return pageAnswer({ ...fixture, section: request.section, offset: request.offset });
    }
    return base(request);
  };
}

/** Every text of the page: `text` attributes and text children. */
const allText = (root) => [...textsOf(root), ...[...walk(root.kids)].flatMap((n) => (Array.isArray(n.kids) ? n.kids.filter((k) => typeof k === "string") : []))];
const byLabel = (root, label) => buttonsOf(root).find((b) => b.attrs.text === label || b.attrs["aria-label"] === label);
const click = (root, label) => byLabel(root, label).attrs.onclick();

// ---- requests ---------------------------------------------------------------------------------------

Deno.test("the rekordbox requests are the protocol's, as its fixtures write them", () => {
  same(strip(planRekordbox("CDJ_RB_HW1")), planRequestRekordbox);
  same(strip(planPage(7, planPageRequest.section, 100, 50)), planPageRequest);
  same(strip(startRekordbox("CDJ_RB_HW1", 7, startRequestRekordbox.selection)), startRequestRekordbox);
  same(planRekordbox("sda1").type, "Import");
});

Deno.test("loadPage unwraps the page asked for; another answer is an error, a refusal is thrown as it came", async () => {
  const host = fakeHost({ script: [pageAnswer(pagePlaylists), pageAnswer(pagePlaylists), refusal("not_found", { detail: refusalDetail(refusalUnknownPlaylist) })] });
  same((await loadPage(host, 7, "playlists", 0)).total, 120);
  same(asked(host)[0], planPage(7, "playlists", 0, 50));
  let failed = null;
  await loadPage(host, 7, "orphaned", 0).catch((e) => (failed = e.message));
  same(failed, "The node's page was not the one asked for.");
  await loadPage(host, 7, { playlist_tracks: ["Sets", "Nope"] }, 0).catch((e) => (failed = e.detail.error));
  same(failed, "unknown_playlist");
});

const drive = { key: "sda1", label: "CDJ_RB_HW1", running: false, planId: 7, job: 3 };

Deno.test("perform: plan and start a rekordbox import; start with no plan or no selection sends nothing", async () => {
  const host = fakeHost({ script: stickNode({ status: rekordboxPlanned() }) });
  same((await perform(host, drive, "plan_rekordbox")).ok, true);
  const selection = startRequestRekordbox.selection;
  same((await perform(host, drive, "start_rekordbox", { selection })).ok, true);
  same(asked(host), [planRekordbox("sda1"), startRekordbox("sda1", 7, selection)]);
  same((await perform(host, { ...drive, planId: null }, "start_rekordbox", { selection })).replan, true);
  same((await perform(host, drive, "start_rekordbox")).ok, false);
  same(host.calls.length, 2);
});

Deno.test("perform: stale and no plan offer to plan again; an unknown playlist is said as the node typed it", async () => {
  for (const [e, replan, notice] of [
    [refusal("conflict", { detail: { error: "stale", message: "plan 7 is not the plan that waits" } }), true, "This plan is out of date (plan 7 is not the plan that waits). Plan again."],
    [refusal("conflict", { detail: { error: "no_plan" } }), true, "The plan is gone (the stick was ejected, or the plan was cancelled). Plan again."],
    [refusal("not_found", { detail: refusalDetail(refusalUnknownPlaylist) }), false, "The plan has no playlist Sets / Nope. Take it out of the selection."],
  ]) {
    const host = fakeHost({ script: [e] });
    const r = await perform(host, drive, "start_rekordbox", { selection: startRequestRekordbox.selection });
    same([r.ok, r.replan, r.notice], [false, replan, notice]);
  }
  // not_found of a plan request is still the drive being gone
  const gone = await perform(fakeHost({ script: [refusal("not_found")] }), drive, "plan_rekordbox");
  same(gone.gone, true);
});

Deno.test("perform: once all audio is sent, eject asks nothing (the job goes on without the stick)", async () => {
  const host = fakeHost({ script: [{ type: "Devices", data: { op: "Ejected", device: "sda1" } }] });
  await perform(host, { ...drive, running: true, allSent: true }, "eject");
  same(host.confirmed.length, 0);
  const asking = fakeHost({ confirms: [false] });
  await perform(asking, { ...drive, running: true, allSent: false }, "eject");
  same(asking.confirmed.length, 1);
});

Deno.test("createDrives reads all audio sent from the status the node forwards", async () => {
  const host = fakeHost({ script: (r) => stickNode({ status: statusRekordboxSentJson.status, lines: statusRekordboxSentJson.lines })(r) });
  const drives = createDrives(host);
  same(drives.model(await drives.load({ fresh: true })).drives[0].allSent, true);
});

// ---- the page -----------------------------------------------------------------------------------------

Deno.test("page: a rekordbox stick offers its import; the click plans it, nothing is asked of the node before", async () => {
  const { host, root, cleanup } = await mount(stickNode());
  same(labels(root), ["Import from rekordbox stick", "Import files into inbox", "Eject"]);
  same(asked(host).some((r) => r.op === "PlanRekordbox" || r.op === "Plan"), false);
  press(root, "Import from rekordbox stick");
  await tick();
  same(asked(host).filter((r) => r.op === "PlanRekordbox"), [planRekordbox("sda1")]);
  cleanup();
});

Deno.test("page: a plan that waits shows the summary, not the raw plan line, and offers review", async () => {
  const { root, cleanup } = await mount(stickNode({ status: rekordboxPlanned(), lines: ["plan 7: 46 tracks, 5 not in the library"] }));
  const texts = textsOf(root);
  same(texts.includes("Exported by rekordbox on 2026-12-01"), true);
  same(texts.includes("Changes: 12 BPM, 10 key, 30 beat grid, 25 cues, 8 energy, 19 metadata"), true);
  same(labels(root), ["Review and import", "Not now", "Eject"]);
  cleanup();
});

async function reviewing(script = stickNode({ status: rekordboxPlanned() })) {
  const mounted = await mount(script);
  press(mounted.root, "Review and import");
  await tick();
  return mounted;
}

Deno.test("page: review reads the first page of playlists, with replaces and counts; kinds seeded from the plan", async () => {
  const { host, root, cleanup } = await reviewing();
  same(asked(host).filter((r) => r.op === "PlanPage"), [planPage(7, "playlists", 0, 50)]);
  const texts = textsOf(root);
  same(texts.includes("Import from CDJ_RB_HW1"), true);
  same(allText(root).includes("Sets / 2026 / Warm"), true);
  same(texts.includes("replaces"), true);
  same(texts.includes("1–2 of 120"), true);
  const kinds = buttonsOf(root).filter((b) => b.attrs.role === "checkbox").map((b) => [b.attrs.text, b.attrs["aria-checked"]]);
  // and the probable tracks are skipped unread unless the person ticks Check these too
  same(kinds, [["Playlists", "true"], ["Cues", "true"], ["Energy", "true"], ["Metadata", "true"], ["Audio", "true"], ["Check these too", "false"]]);
  cleanup();
});

Deno.test("page: review pages on; drills into a playlist's tracks; shows a section's changes", async () => {
  const { host, root, cleanup } = await reviewing();
  click(root, "Next");
  await tick();
  same(asked(host).filter((r) => r.op === "PlanPage").at(-1), planPage(7, "playlists", 50, 50));
  click(root, "Tracks of Sets / 2026 / Warm");
  await tick();
  same(asked(host).filter((r) => r.op === "PlanPage").at(-1), planPage(7, { playlist_tracks: ["Sets", "2026", "Warm"] }, 0, 50));
  same(textsOf(root).includes("missing: deleted on the node"), true);
  click(root, "Close");
  same(textsOf(root).includes("missing: deleted on the node"), false);
  click(root, "Show changes of beat grid");
  await tick();
  same(asked(host).filter((r) => r.op === "PlanPage").at(-1), planPage(7, { changes: "beat_grid" }, 0, 50));
  cleanup();
});

Deno.test("page: Start sends the selection made in the review, and closes it", async () => {
  let status = rekordboxPlanned();
  const { host, root, cleanup } = await reviewing((r) => {
    if (r.op === "StartRekordbox") status = rekordboxRunning();
    return stickNode({ status })(r);
  });
  click(root, "Only the ones I choose");
  click(root, "Import Peak");
  click(root, "Import Sets / 2026 / Warm first");
  click(root, "Cues");
  click(root, "None");
  press(root, "Start import");
  await tick();
  await tick();
  same(asked(host).filter((r) => r.op === "StartRekordbox"), [startRekordbox("sda1", 7, { playlists: { only: [["Sets", "2026", "Warm"], ["Peak"]] }, orphaned: "none", kinds: { playlists: true, cues: false, energy: true, metadata: true, audio: true } })]);
  same(labels(root), ["Cancel import", "Eject"]);
  cleanup();
});

Deno.test("page: a track row shows its file and an Import checkbox; unticked, it stays out across lists and Start sends exclude", async () => {
  let status = rekordboxPlanned();
  const { host, root, cleanup } = await reviewing((r) => {
    if (r.op === "StartRekordbox") status = rekordboxRunning();
    return stickNode({ status })(r);
  });
  click(root, "Tracks of Sets / 2026 / Warm");
  await tick();
  same(textsOf(root).includes("/Contents/untitled.mp3"), true);
  const untitled = () => byLabel(root, "Import Untitled");
  same([untitled().attrs.role, untitled().attrs["aria-checked"]], ["checkbox", "true"]);
  click(root, "Import Untitled");
  same(untitled().attrs["aria-checked"], "false");
  same(textsOf(root).some((t) => t.includes("; 1 excluded.")), true);
  // another list showing the same track (the fake node answers it with the same rows): still unticked
  click(root, "Close");
  click(root, "Show Same file");
  await tick();
  same(untitled().attrs["aria-checked"], "false");
  same(byLabel(root, "Import Artist - Title").attrs["aria-checked"], "true");
  press(root, "Start import");
  await tick();
  await tick();
  same(asked(host).filter((r) => r.op === "StartRekordbox").map((r) => r.selection.exclude), [[12]]);
  same(textsOf(root).includes(UPDATE_TO_EXCLUDE), false);
  same(labels(root), ["Cancel import", "Eject"]);
  cleanup();
});

Deno.test("page: Check these too is off, ticked it is sent as verify_probable; an older node is not offered it", async () => {
  const { host, root, cleanup } = await reviewing();
  same(byLabel(root, "Check these too").attrs["aria-checked"], "false");
  click(root, "Check these too");
  same(byLabel(root, "Check these too").attrs["aria-checked"], "true");
  press(root, "Start import");
  await tick();
  same(asked(host).filter((r) => r.op === "StartRekordbox").map((r) => r.selection.verify_probable), [true]);
  cleanup();

  const { takes_verify: _, ...older } = rekordboxPlanned().rekordbox;
  const before = await reviewing(stickNode({ status: rekordboxPlanned({ rekordbox: older }) }));
  same(byLabel(before.root, "Check these too"), undefined);
  press(before.root, "Start import");
  await tick();
  same(asked(before.host).filter((r) => r.op === "StartRekordbox").map((r) => "verify_probable" in r.selection), [false]);
  before.cleanup();
});

Deno.test("page: a node that does not say it leaves tracks out offers no Import ticks and says to update it", async () => {
  const { takes_exclude: _, ...older } = rekordboxPlanned().rekordbox;
  const { host, root, cleanup } = await reviewing(stickNode({ status: rekordboxPlanned({ rekordbox: older }) }));
  click(root, "Tracks of Sets / 2026 / Warm");
  await tick();
  same(textsOf(root).includes("/Contents/untitled.mp3"), true);
  same(byLabel(root, "Import Untitled"), undefined);
  same(textsOf(root).includes(UPDATE_TO_EXCLUDE), true);
  press(root, "Start import");
  await tick();
  same(asked(host).filter((r) => r.op === "StartRekordbox").map((r) => "exclude" in r.selection), [false]);
  cleanup();
});

Deno.test("page: Start is not pressable with nothing chosen, and says why", async () => {
  const { host, root, cleanup } = await reviewing();
  click(root, "Only the ones I choose");
  click(root, "None");
  same(byLabel(root, "Start import").attrs["aria-disabled"], "true");
  same(textsOf(root).includes("Choose a playlist, or the tracks in no playlist."), true);
  press(root, "Start import");
  await tick();
  same(asked(host).some((r) => r.op === "StartRekordbox"), false);
  cleanup();
});

Deno.test("page: a stale plan at Start closes the review, says so and offers Plan again, which plans", async () => {
  const stale = refusal("conflict", { detail: { error: "stale", message: "plan 7 is not the plan that waits" } });
  const { host, root, cleanup } = await reviewing(stickNode({ status: rekordboxPlanned(), others: { "Import:StartRekordbox": stale } }));
  press(root, "Start import");
  await tick();
  await tick();
  same(textsOf(root).includes("This plan is out of date (plan 7 is not the plan that waits). Plan again."), true);
  same(labels(root)[0], "Plan again");
  press(root, "Plan again");
  await tick();
  same(asked(host).filter((r) => r.op === "PlanRekordbox"), [planRekordbox("sda1")]);
  cleanup();
});

Deno.test("page: a page refused as no plan closes the review and offers Plan again; an unknown playlist is said in place", async () => {
  const gone = await reviewing(stickNode({ status: rekordboxPlanned(), others: { "Import:PlanPage": refusal("conflict", { detail: { error: "no_plan" } }) } }));
  await tick();
  same(labels(gone.root)[0], "Plan again");
  gone.cleanup();
  const missing = await reviewing(stickNode({ status: rekordboxPlanned(), others: { "Import:PlanPage": refusal("not_found", { detail: refusalDetail(refusalUnknownPlaylist) }) } }));
  same(textsOf(missing.root).includes("The plan has no playlist Sets / Nope. Take it out of the selection."), true);
  same(textsOf(missing.root).includes("Import from CDJ_RB_HW1"), true);
  missing.cleanup();
});

Deno.test("page: Not now in the review throws the plan away and goes back", async () => {
  let status = rekordboxPlanned();
  const { host, root, cleanup } = await reviewing((r) => {
    if (r.op === "Cancel") status = rekordboxPlanned({ phase: "cancelled" });
    return stickNode({ status })(r);
  });
  press(root, "Not now");
  await tick();
  await tick();
  same(asked(host).some((r) => r.op === "Cancel"), true);
  same(labels(root)[0], "Import from rekordbox stick");
  cleanup();
});

Deno.test("page: the review closes when the plan is no longer the one that waits (another console started it)", async () => {
  let status = rekordboxPlanned();
  const { root, clk, cleanup } = await reviewing((r) => stickNode({ status })(r));
  same(textsOf(root).includes("Import from CDJ_RB_HW1"), true);
  status = rekordboxRunning();
  clk.fire(10000);
  await tick();
  same(textsOf(root).includes("Import from CDJ_RB_HW1"), false);
  same(labels(root), ["Cancel import", "Eject"]);
  cleanup();
});

Deno.test("page: importing shows the node's lines and progress; after all audio is sent, you can remove the stick", async () => {
  const lines = ["12/46 tracks: 2 converting, 10 applied, 1 broken; audio 20 B of 50 B"];
  const running = await mount(stickNode({ status: rekordboxRunning(), lines }));
  same(textsOf(running.root).includes(lines[0]), true);
  same(textsOf(running.root).includes("Broken: Gone - Away: unreadable"), true);
  same(textsOf(running.root).includes(REMOVE_NOW), false);
  same([...walk(running.root.kids)].some((n) => n.attrs?.role === "progressbar"), true);
  running.cleanup();
  const sent = await mount(stickNode({ status: statusRekordboxSentJson.status, lines: statusRekordboxSentJson.lines }));
  const said = [...walk(sent.root.kids)].find((n) => n.attrs?.class === "said").kids.filter(Boolean).map((k) => k.attrs.text);
  same(said.slice(0, 2), [REMOVE_NOW, statusRekordboxSentJson.lines[0]]);
  press(sent.root, "Eject");
  await tick();
  same(sent.host.confirmed.length, 0);
  sent.cleanup();
});

Deno.test("page: a list's answer is not dropped when another list is asked for before it came (one counter per list)", async () => {
  /** @type {(v?: unknown) => void} */
  let release = () => {};
  const held = new Promise((r) => (release = r));
  const base = stickNode({ status: rekordboxPlanned() });
  const { host, root, cleanup } = await reviewing(async (r) => {
    if (r.op === "PlanPage" && r.section === "playlists") await held;
    if (r.op === "PlanPage" && typeof r.section === "object" && "changes" in r.section) return pageAnswer({ ...pageChanges, section: r.section, offset: r.offset });
    return base(r);
  });
  click(root, "Show changes of beat grid");
  await tick();
  release();
  await tick();
  await tick();
  same(asked(host).filter((r) => r.op === "PlanPage").map((r) => r.section), ["playlists", { changes: "beat_grid" }]);
  same(allText(root).includes("Sets / 2026 / Warm"), true);
  same(allText(root).includes("Artist - Title"), true);
  cleanup();
});

Deno.test("page: a stick without playlists asks for none and says so", async () => {
  const none = rekordboxPlanned({ rekordbox: { ...rekordboxPlanned().rekordbox, playlists: 0 } });
  const { host, root, cleanup } = await reviewing(stickNode({ status: none }));
  same(asked(host).some((r) => r.op === "PlanPage"), false);
  same(textsOf(root).includes("No playlists on the stick."), true);
  same(textsOf(root).includes("Loading…"), false);
  cleanup();
});

Deno.test("page: while the playlists load, no pager is shown", async () => {
  const { root, cleanup } = await reviewing(async (r) => (r.op === "PlanPage" ? new Promise(() => {}) : stickNode({ status: rekordboxPlanned() })(r)));
  same(textsOf(root).includes("Loading…"), true);
  same(labels(root).includes("Next"), false);
  same(textsOf(root).some((t) => / of 120$/.test(t)), false);
  cleanup();
});

Deno.test("page: busy at Start keeps the review, says so, and Start and Not now wait until the node may be free", async () => {
  const busy = refusal("busy", { detail: { error: "busy", running: "a music import" }, retryAfter: 3, message: "busy: a music import is running" });
  const { root, clk, cleanup } = await reviewing(stickNode({ status: rekordboxPlanned(), others: { "Import:StartRekordbox": busy } }));
  press(root, "Start import");
  await tick();
  await tick();
  same(textsOf(root).includes("Import from CDJ_RB_HW1"), true);
  same([byLabel(root, "Start import").attrs["aria-disabled"], byLabel(root, "Not now").attrs["aria-disabled"]], ["true", "true"]);
  clk.at = 3000;
  clk.fire(3000);
  await tick();
  same([byLabel(root, "Start import").attrs["aria-disabled"], byLabel(root, "Not now").attrs["aria-disabled"]], [null, null]);
  cleanup();
});

Deno.test("page: the choices are radio groups and checkboxes, each kind described; data-k stays one part per name", async () => {
  const { root, cleanup } = await reviewing();
  const nodes = [...walk(root.kids)];
  const groups = nodes.filter((n) => n.attrs?.role === "radiogroup").map((n) => n.attrs["aria-label"]);
  same(groups, ["Which playlists", "Tracks in no playlist"]);
  same(buttonsOf(root).filter((b) => b.attrs.role === "radio").map((b) => [b.attrs.text, b.attrs["aria-checked"]]), [["All playlists", "true"], ["Only the ones I choose", "false"], ["All", "true"], ["None", "false"]]);
  const ids = new Set(nodes.map((n) => n.attrs?.id).filter(Boolean));
  const described = buttonsOf(root).filter((b) => b.attrs["aria-describedby"]);
  same(described.length, 6); // the five kinds and Check these too
  same(described.every((b) => ids.has(b.attrs["aria-describedby"])), true);
  // a section's JSON (with its colons) is encoded, so focusTarget's split at the last ":" holds
  const bucket = byLabel(root, "Show Same file").attrs["data-k"];
  same(bucket, "review:bucket:" + encodeURIComponent(JSON.stringify({ bucket: "same_file" })));
  same(bucket.slice(bucket.lastIndexOf(":") + 1).includes("%3A"), true);
  cleanup();
});

Deno.test("page: Plan again is over once the drive has another plan (another console planned it)", async () => {
  const stale = refusal("conflict", { detail: { error: "stale", message: "plan 7 is not the plan that waits" } });
  let status = rekordboxPlanned();
  const { root, clk, cleanup } = await reviewing((r) => stickNode({ status, others: { "Import:StartRekordbox": stale } })(r));
  press(root, "Start import");
  await tick();
  await tick();
  same(labels(root)[0], "Plan again");
  status = rekordboxPlanned({ plan_id: 8, job: 4 });
  clk.fire(10000);
  await tick();
  same(labels(root), ["Review and import", "Not now", "Eject"]);
  cleanup();
});
