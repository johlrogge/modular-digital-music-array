// @ts-check
// The Record panel at the top of the Recordings page (#177, ADR-044, ADR-049 slot `panel`): choose an
// input, record, watch the meters, stop. The node's capture source does the recording and goes on
// without the page; this file only draws and calls it. What it decides is captureLogic.js, the requests
// are captureApi.js, and the words about a session are the source's own (`lines`). The console gives it
// an empty slot (class `ext-panel`) and `ctx`: `recordingEnded(session)` tells the page which session
// ended, so it shows the recording as "Saving…" until it is in its list, `life` ends when the panel is taken off the page.
import { LOST_NOTE, STOP_CONFIRM, chooseInput, depthChoices, followKind, inputText, keepChoice, rateChoices, recordingView, stoppedLines } from "./captureLogic.js";
import { loadInputs, loadStatus, startSession, startText, stopSession, stopText } from "./captureApi.js";

/** @typedef {import("../../mdma-console/types/host.d.ts").Host} Host */
/** @typedef {import("../../mdma-console/types/host.d.ts").RecordingsPanelContext} Ctx */
/** @typedef {import("./captureLogic.js").StatusAnswer} StatusAnswer */

const POLL_MS = 1000;
const MAX_FAILS = 5;

/**
 * The panel, drawn into `el`.
 * @param {Host} host
 * @param {HTMLElement} el
 * @param {Ctx} ctx
 */
export function capturePanel(host, el, ctx) {
  const { h, fill } = host;
  const life = ctx.life;
  /** The follower of the session that runs, if one is (only ever one). @type {{ stop: () => void } | null} */
  let follower = null;
  /** Counts what the panel starts to look at: an answer that comes back after a newer look began is dropped. */
  let generation = 0;
  life.onEnd(() => follower && follower.stop());
  el.setAttribute("role", "region");
  el.setAttribute("aria-label", "Record");

  /** @param {{ value: string, text: string }[]} choices */
  const options = (choices) => choices.map((c) => h("option", { value: c.value, text: c.text }));
  /** A labelled select. @param {string} label @param {HTMLElement} select */
  const field = (label, select) => h("label", { class: "field" }, [label, select]);
  /** @param {any[]} kids */
  const show = (...kids) => fill(el, h("div", { class: "section-head" }, [h("h2", { text: "Record" })]), ...kids);
  /** @param {string[]} lines */
  const note = (lines) => h("div", { class: "idle-note pre-line", role: "status", text: lines.join("\n") });
  const retry = () => h("div", { class: "btn-row" }, [h("button", { class: "btn", type: "button", text: "Check again", onclick: () => void load() })]);

  /** Ask the node what it is doing now, and draw that. */
  async function load() {
    const mine = ++generation;
    /** @type {StatusAnswer} */
    let answer;
    try {
      answer = await loadStatus(host);
    } catch (e) {
      // Whether the panel exists at all is the console's call (it needs the capture source to run); a
      // panel that is there and cannot read the recorder says so.
      if (mine === generation && !life.gone) show(note([host.failure("read the recorder", e)]), retry());
      return;
    }
    if (mine !== generation || life.gone) return;
    if (answer.status.state === "recording") return recording(answer);
    void idle([]);
  }

  /**
   * The controls of an idle node; `said` is what to say above them.
   * @param {string[]} said
   */
  async function idle(said) {
    const mine = ++generation;
    /** @type {import("./captureLogic.js").CaptureInput[]} */
    let inputs;
    try {
      inputs = await loadInputs(host);
    } catch (e) {
      if (mine === generation && !life.gone) show(note([host.failure("load the recording inputs", e)]), retry());
      return;
    }
    if (mine !== generation || life.gone) return;
    if (!inputs.length) return show(note([...said, "No input to record from. Connect the recorder by USB."]), retry());
    const device = /** @type {HTMLSelectElement} */ (h("select", { "aria-label": "Input" }, inputs.map((i) => h("option", { value: i.name, text: inputText(i) }))));
    const rate = /** @type {HTMLSelectElement} */ (h("select", { "aria-label": "Sample rate" }));
    const bits = /** @type {HTMLSelectElement} */ (h("select", { "aria-label": "Bit depth" }));
    const chosen = () => inputs.find((i) => i.name === device.value);
    const offer = () => {
      const [rates, depths] = [rateChoices(chosen()), depthChoices(chosen())];
      const [rateWas, bitsWas] = [rate.value, bits.value];
      fill(rate, ...options(rates));
      fill(bits, ...options(depths));
      rate.value = keepChoice(rates, rateWas);
      bits.value = keepChoice(depths, bitsWas);
    };
    device.value = chooseInput(inputs) || "";
    device.disabled = inputs.length === 1;
    device.onchange = offer;
    offer();
    const go = /** @type {HTMLButtonElement} */ (h("button", { class: "btn primary panel-big", type: "button", text: "● Record" }));
    go.onclick = async () => {
      go.disabled = true;
      try {
        const started = await startSession(host, { device: device.value, rate: rate.value, bits: bits.value });
        if (life.gone) return; // the page was left while the start was out: no poller for a page that is gone
        if (started.status.state !== "recording") return void load();
        recording(started);
      } catch (e) {
        host.toast(startText(host, e));
        if (e && /** @type {any} */ (e).detail && /** @type {any} */ (e).detail.kind === "already_recording") return void load();
        go.disabled = false;
      }
    };
    show(said.length ? note(said) : null, h("div", { class: "panel-fields" }, [field("Input", device), field("Rate", rate), field("Depth", bits)]), h("div", { class: "btn-row" }, [go]));
  }

  /**
   * A session in progress: the live view, polled once a second until it is over.
   * @param {StatusAnswer} first
   */
  function recording(first) {
    if (life.gone) return;
    generation++; // a look that is still out must not draw over this
    if (follower) follower.stop();
    follower = null;
    const live = h("div", { class: "panel-clock", role: "status" });
    const meters = h("div", {});
    const words = h("div", { class: "idle-note pre-line" });
    const stopBtn = /** @type {HTMLButtonElement} */ (h("button", { class: "btn danger panel-big", type: "button", text: "■ Stop" }));
    /** @param {StatusAnswer} answer */
    const draw = (answer) => {
      const status = answer.status;
      if (status.state !== "recording") return;
      const v = recordingView(status, host);
      fill(live, h("span", { class: "live", text: "● Recording" }), " ", v.elapsed);
      fill(meters, ...v.meters.map((m) => h("div", { class: "level-meter" }, [h("span", { text: m.label }), h("div", { class: "meter" + (m.hot ? " hot" : "") }, [h("i", { style: "width:" + m.percent + "%" })])])));
      fill(words, answer.lines.join("\n"));
      words.className = "idle-note pre-line" + (v.warn ? " warn" : "");
    };
    follower = host.followJob({
      fetch: () => loadStatus(host),
      classify: followKind,
      intervalMs: POLL_MS,
      maxFails: MAX_FAILS,
      onProgress: draw,
      // Over without our stop: the disk filled, the input was lost, or another client stopped it.
      onDone: (/** @type {StatusAnswer} */ answer) => {
        follower = null;
        over(answer.lines, answer.status.state === "idle" ? answer.status.last?.session : undefined);
      },
      onLost: () => {
        follower = null;
        show(note([LOST_NOTE]), retry());
      },
    });
    stopBtn.onclick = async () => {
      if (!(await host.confirm(STOP_CONFIRM))) return;
      // The session may have ended while the question was open (the panel then shows another state).
      if (life.gone || follower === null) return;
      stopBtn.disabled = true;
      follower.stop();
      follower = null;
      try {
        const stopped = await stopSession(host);
        over(stopped.lines, stopped.summary.session);
      } catch (e) {
        host.toast(stopText(host, e));
        void load(); // what the node says it is doing now
      }
    };
    draw(first);
    show(live, meters, words, h("div", { class: "btn-row" }, [stopBtn]));
  }

  /**
   * A session is over: say how it went (in the source's words), offer another, and tell the page.
   * @param {string[]} lines
   * @param {string} [session] the id of the session that ended, when the answer says
   */
  function over(lines, session) {
    if (life.gone) return;
    void idle(stoppedLines(lines));
    ctx.recordingEnded(session);
  }

  void load();
}
