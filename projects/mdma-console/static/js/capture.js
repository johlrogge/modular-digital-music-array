// The Record panel at the top of the recordings page (#177, ADR-044): choose an input, record, watch
// the meters, stop. The node's capture source does the recording and goes on without the page; this
// file only draws and calls it. Everything it decides or says is in captureLogic.js.
import { fill, h, api, toast, confirmDlg } from "./core.js";
import { failure } from "./errors.js";
import { followJob } from "./poll.js";
import {
  NOT_INSTALLED,
  LOST_NOTE,
  STOP_CONFIRM,
  isNotInstalled,
  chooseInput,
  rateChoices,
  depthChoices,
  inputText,
  keepChoice,
  startBody,
  recordingView,
  followKind,
  stoppedLines,
  startText,
  stopText,
} from "./captureLogic.js";

const BASE = "/api/capture";
const POLL_MS = 1000;
const MAX_FAILS = 5;

const options = (choices) => choices.map((c) => h("option", { value: c.value, text: c.text }));

/** A labelled select. */
const field = (label, select) => h("label", { class: "field" }, [label, select]);

/**
 * The panel: an element that is empty (and so hidden) until the node's capture source answers.
 * `life` ends its polling with the page; `onStopped()` is told when a session has ended, so the
 * page can look for the recording in its list.
 */
export function capturePanel(life, { onStopped }) {
  const el = h("section", { class: "capture", "aria-label": "Record" });
  let follower = null;
  life.onEnd(() => follower && follower.stop());

  const show = (...kids) => fill(el, h("div", { class: "section-head" }, [h("h2", { text: "Record" })]), ...kids);
  const note = (lines) => h("div", { class: "idle-note", role: "status", style: "white-space:pre-line", text: lines.join("\n") });

  async function load() {
    let view;
    try {
      view = await api(BASE);
    } catch (e) {
      if (life.gone) return;
      // A node without the plugin is told how to get it; any other failure leaves the page to its list.
      return isNotInstalled(e) ? show(note([NOT_INSTALLED[0], NOT_INSTALLED[1]])) : fill(el);
    }
    if (life.gone) return;
    if (view.state === "recording") return recording(view);
    idle([]);
  }

  /** The controls of an idle node; `said` is what to say above them. */
  async function idle(said) {
    let inputs;
    try {
      inputs = await api(BASE + "/inputs");
    } catch (e) {
      if (!life.gone) show(h("div", { class: "idle-note", text: failure("load the recording inputs", e) }), retry());
      return;
    }
    if (life.gone) return;
    if (!inputs.length) return show(note([...said, "No input to record from. Connect the recorder by USB."]), retry());
    const device = h("select", { "aria-label": "Input" }, inputs.map((i) => h("option", { value: i.name, text: inputText(i) })));
    const rate = h("select", { "aria-label": "Sample rate" });
    const bits = h("select", { "aria-label": "Bit depth" });
    const chosen = () => inputs.find((i) => i.name === device.value);
    const offer = () => {
      const [rates, depths] = [rateChoices(chosen()), depthChoices(chosen())];
      const [rateWas, bitsWas] = [rate.value, bits.value];
      fill(rate, ...options(rates));
      fill(bits, ...options(depths));
      rate.value = keepChoice(rates, rateWas);
      bits.value = keepChoice(depths, bitsWas);
    };
    device.value = chooseInput(inputs);
    device.disabled = inputs.length === 1;
    device.onchange = offer;
    offer();
    const go = h("button", { class: "btn primary big", type: "button", text: "● Record" });
    go.onclick = async () => {
      go.disabled = true;
      try {
        const started = await api(BASE + "/start", { method: "POST", body: startBody({ device: device.value, rate: rate.value, bits: bits.value }) });
        if (life.gone) return; // the page was left while the start was out: no poller for a page that is gone
        recording(started);
      } catch (e) {
        toast(startText(e));
        if (e && e.body && e.body.reason === "already_recording") return load();
        go.disabled = false;
      }
    };
    show(said.length ? note(said) : null, h("div", { class: "capture-fields" }, [field("Input", device), field("Rate", rate), field("Depth", bits)]), h("div", { class: "btn-row" }, [go]));
  }

  const retry = () => h("div", { class: "btn-row" }, [h("button", { class: "btn", type: "button", text: "Check again", onclick: () => load() })]);

  /** A session in progress: the live view, polled once a second until it is over. */
  function recording(first) {
    if (life.gone) return;
    const live = h("div", { class: "capture-live", role: "status" });
    const meters = h("div", { class: "capture-meters" });
    const facts = h("div", { class: "idle-note" });
    const verdict = h("div", { class: "idle-note" });
    const stopBtn = h("button", { class: "btn danger big", type: "button", text: "■ Stop" });
    const draw = (view) => {
      const v = recordingView(view);
      fill(live, h("span", { class: "live", text: "● Recording" }), " ", v.elapsed);
      fill(meters, ...v.meters.map((m) => h("div", { class: "capture-meter" }, [h("span", { text: m.label }), h("div", { class: "meter" + (m.hot ? " hot" : "") }, [h("i", { style: "width:" + m.percent + "%" })]), h("span", { text: m.text })])));
      fill(facts, [v.part, v.free, v.clips, v.dropped].filter(Boolean).join(" · "));
      facts.classList.toggle("warn", v.clipped || v.dropped !== null);
      fill(verdict, v.verdict);
      verdict.classList.toggle("warn", v.notExact);
    };
    const follow = () => {
      follower = followJob({
        fetch: () => api(BASE),
        classify: followKind,
        intervalMs: POLL_MS,
        maxFails: MAX_FAILS,
        onProgress: draw,
        // Over without our stop: the disk filled, the input was lost, or another client stopped it.
        onDone: (view) => ((follower = null), over(view)),
        onLost: () => show(note([LOST_NOTE]), retry()),
      });
    };
    stopBtn.onclick = () =>
      confirmDlg(...STOP_CONFIRM, async () => {
        stopBtn.disabled = true;
        if (follower) follower.stop();
        follower = null;
        try {
          over(await api(BASE + "/stop", { method: "POST" }));
        } catch (e) {
          toast(stopText(e));
          load(); // what the node says it is doing now
        }
      });
    draw(first);
    show(live, meters, facts, verdict, h("div", { class: "btn-row" }, [stopBtn]));
    follow();
  }

  /** A session is over: say how it went, offer another, and tell the page. */
  function over(view) {
    if (life.gone) return;
    idle(stoppedLines(view));
    onStopped();
  }

  load();
  return el;
}
