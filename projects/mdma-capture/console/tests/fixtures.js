// The capture source's answers as JSON, for the tests of the Record panel. Not shipped.
//
// Every shape starts from a JSON file in `fixtures/` that mdma-capture's own Rust test reads into the
// protocol types and writes again (`console_part.rs`), so a field renamed in the protocol fails there
// and here, and these tests never test against a shape the node does not speak.
import inputsAnswerJson from "./fixtures/inputs_answer.json" with { type: "json" };
import recordingAnswerJson from "./fixtures/status_recording_answer.json" with { type: "json" };
import idleAnswerJson from "./fixtures/status_idle_answer.json" with { type: "json" };
import idleLastAnswerJson from "./fixtures/status_idle_last_answer.json" with { type: "json" };
import stoppedAnswerJson from "./fixtures/stopped_answer.json" with { type: "json" };
import requestsJson from "./fixtures/requests.json" with { type: "json" };
import errorsJson from "./fixtures/errors.json" with { type: "json" };

export { inputsAnswerJson, recordingAnswerJson, idleAnswerJson, idleLastAnswerJson, stoppedAnswerJson, requestsJson, errorsJson };

/** One input the node lists (`InputInfo`). */
export const input = (over = {}) => ({ ...inputsAnswerJson.data.inputs[0], ...over });

/** A session that runs (`CaptureStatus::Recording`, flat). */
export const recording = (over = {}) => ({ ...recordingAnswerJson.data.status, ...over });

/** A session that ended (`SessionSummary`). */
export const summary = (over = {}) => ({ ...stoppedAnswerJson.data.summary, ...over });

/** `CaptureResponse::Inputs` as the console forwards it. */
export const inputsAnswer = (inputs = [input()]) => ({ ...inputsAnswerJson, data: { ...inputsAnswerJson.data, inputs } });

/** `CaptureResponse::Status` as the console forwards it. */
export const statusAnswer = (status, lines = recordingAnswerJson.data.lines) => ({ ...recordingAnswerJson, data: { ...recordingAnswerJson.data, status, lines } });

/** `CaptureResponse::Stopped`. */
export const stoppedAnswer = (s = summary(), lines = stoppedAnswerJson.data.lines) => ({ ...stoppedAnswerJson, data: { ...stoppedAnswerJson.data, summary: s, lines } });

/** The status of a node that records nothing. */
export const idle = (last = null) => ({ state: "idle", last });
