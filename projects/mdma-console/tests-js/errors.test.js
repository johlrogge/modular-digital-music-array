// How a failed request is told: one class per kind of failure, one wording per class.
import { classify, conflictCurrent, failure, isConflict, isDown, isGone, isNetwork, nodeSaid, nodeWords, parseBody, answerOf, UNREADABLE, reason } from "../static/js/errors.js";

function same(actual, expected) {
  const [a, e] = [JSON.stringify(actual), JSON.stringify(expected)];
  if (a !== e) throw new Error("expected " + e + ", got " + a);
}

// What core.js ApiError looks like: a status (0: the network failed) and the parsed body, if any.
const err = (status, error) => ({ status, body: error === undefined ? null : { error }, message: error || "HTTP " + status });

Deno.test("parseBody: nothing is null, JSON is parsed", () => {
  same(parseBody("", true), null);
  same(parseBody("", false), null);
  same(parseBody('{"error":"no"}', false), { error: "no" });
  same(parseBody("[1,2]", true), [1, 2]);
});

Deno.test("parseBody: text that is no JSON is the error of a failed answer, and unreadable for a good one", () => {
  same(parseBody("Bad gateway", false), { error: "Bad gateway" });
  same(parseBody("<html>", true), undefined);
});

Deno.test("answerOf: a 2xx that reads is the body, an empty one is null", () => {
  same(answerOf(200, true, '{"a":1}'), { ok: true, body: { a: 1 } });
  same(answerOf(204, true, ""), { ok: true, body: null });
});

Deno.test("answerOf: a failed answer keeps its status and body, and its plain text is the error", () => {
  same(answerOf(409, false, '{"error":"busy"}'), { ok: false, status: 409, body: { error: "busy" } });
  same(answerOf(502, false, "Bad gateway"), { ok: false, status: 502, body: { error: "Bad gateway" } });
});

Deno.test("answerOf: a 2xx that is no JSON is a failure that says it could not be read", () => {
  const a = answerOf(200, true, "<html>");
  same(a, { ok: false, status: 200, body: { error: UNREADABLE } });
  same(UNREADABLE, "The node's answer could not be read.");
  same(reason({ status: a.status, body: a.body }), UNREADABLE);
});

Deno.test("classify: status 0 is the network", () => {
  same(classify(err(0, "offline")), "network");
});

Deno.test("classify: 404 and 410 are gone", () => {
  same([classify(err(404)), classify(err(410))], ["gone", "gone"]);
});

Deno.test("classify: 409 is a conflict", () => {
  same(classify(err(409)), "conflict");
});

Deno.test("classify: 400 and 403 are refused", () => {
  same([classify(err(400)), classify(err(403))], ["refused", "refused"]);
});

Deno.test("classify: 503 and 504 are unavailable: the node can't answer for now", () => {
  same([classify(err(503)), classify(err(504))], ["unavailable", "unavailable"]);
});

Deno.test("classify: any other 5xx is a server failure, one that lasts", () => {
  same([500, 502, 507, 599].map((s) => classify(err(s))), ["server", "server", "server", "server"]);
});

Deno.test("classify: any other status, no status and no error are other", () => {
  same([401, 422, 429, 301].map((s) => classify(err(s))), ["other", "other", "other", "other"]);
  same([classify(new Error("boom")), classify(null), classify(undefined), classify("x"), classify({ status: "404" })], ["other", "other", "other", "other", "other"]);
});

Deno.test("the predicates ask the class", () => {
  same([isNetwork(err(0)), isNetwork(err(500))], [true, false]);
  same([isGone(err(404)), isGone(err(409))], [true, false]);
  same([isConflict(err(409)), isConflict(err(404)), isConflict(null)], [true, false, false]);
});

Deno.test("isDown: no answer, or a node that can't answer for now; never a lasting fault or a 4xx", () => {
  same([0, 503, 504].map((s) => isDown(err(s))), [true, true, true]);
  same([500, 502, 507].map((s) => isDown(err(s))), [false, false, false]);
  same([400, 404, 409, 422].map((s) => isDown(err(s))), [false, false, false, false]);
  same(isDown(new Error("boom")), false);
});

Deno.test("nodeSaid: the node's own sentence, or null", () => {
  same(nodeSaid(err(400, "name taken")), "name taken");
  same([nodeSaid(err(400)), nodeSaid(err(400, "")), nodeSaid({ status: 400, body: { error: 5 } }), nodeSaid(null), nodeSaid(new Error("x"))], [null, null, null, null, null]);
});

Deno.test("reason: each class has its one wording", () => {
  same(reason(err(0, "offline")), "The node did not answer. Try again in a moment.");
  same(reason(err(404, "no such track")), "That is no longer there.");
  same(reason(err(409)), "That changed elsewhere. Try again.");
  same(reason(err(503, "down")), "The node can't do that right now. Try again in a moment.");
  same(reason(err(504, "Timed out")), "The node can't do that right now. Try again in a moment.");
});

Deno.test("reason: a 409 with the node's words is its refusal in those words, without them a change elsewhere", () => {
  same([reason(err(409, "no such device")), reason(err(409, "Previewing: go back first"))], ["no such device", "Previewing: go back first"]);
  same([reason(err(409)), reason(err(409, ""))], ["That changed elsewhere. Try again.", "That changed elsewhere. Try again."]);
});

Deno.test("reason: a refusal, a server failure and anything else say what the node said", () => {
  same(reason(err(400, "name taken")), "name taken");
  same(reason(err(403, "not allowed")), "not allowed");
  same(reason(err(502, "disk full")), "disk full");
  same(reason(err(500, "disk full")), "disk full");
  same(reason(err(422, "bad address")), "bad address");
  same(reason(new Error("boom")), "boom");
});

Deno.test("reason: without the node's words a refusal, a server failure and anything else have a wording of their own", () => {
  same(reason(err(400)), "The node refused that.");
  same([reason(err(500)), reason(err(502))], ["The node hit a problem.", "The node hit a problem."]);
  same(reason(err(422)), "HTTP 422");
  same([reason(null), reason(undefined), reason({})], ["Something went wrong.", "Something went wrong.", "Something went wrong."]);
});

Deno.test("reason and nodeWords advise trying again only where waiting can help: no answer, 503 and 504", () => {
  const AGAIN = " Try again in a moment.";
  same(
    [err(0, "offline"), err(503, "busy"), err(504)].map(reason),
    ["The node did not answer." + AGAIN, "The node can't do that right now." + AGAIN, "The node can't do that right now." + AGAIN],
  );
  same(
    [nodeWords(err(503, "library service unreachable: recv failed: Timed out")), nodeWords(err(504, "ends with a stop.")), nodeWords(err(0, "offline"))],
    ["library service unreachable: recv failed: Timed out." + AGAIN, "ends with a stop." + AGAIN, "The node did not answer." + AGAIN],
  );
});

Deno.test("reason and nodeWords give no advice after a fault that lasts: waiting doesn't empty a full disk", () => {
  same(
    [err(500), err(502, "disk full"), err(502, "Invalid request: unknown variant"), err(507, "no space left"), err(599)].map(reason),
    ["The node hit a problem.", "disk full", "Invalid request: unknown variant", "no space left", "The node hit a problem."],
  );
  same([nodeWords(err(502, "disk full")), nodeWords(err(500)), nodeWords(err(507, "no space left"))], ["disk full", "The node hit a problem.", "no space left"]);
});

Deno.test("reason and nodeWords give no advice after a refusal or anything else", () => {
  same(
    [err(400, "name taken"), err(403), err(404, "gone"), err(410), err(422, "bad address"), new Error("boom")].map(reason),
    ["name taken", "The node refused that.", "That is no longer there.", "That is no longer there.", "bad address", "boom"],
  );
  same([nodeWords(err(503, "Gateway not available")), nodeWords(err(409, "no such device")), nodeWords(err(400, "name taken"))], ["Gateway not available. Try again in a moment.", "no such device", "name taken"]);
});

Deno.test("failure: Couldn't, what it was, and why", () => {
  same(failure("sync", err(0, "offline")), "Couldn't sync: The node did not answer. Try again in a moment.");
  same(failure("save", err(400, "bad name")), "Couldn't save: bad name");
});

Deno.test("failure: a sentence of the call's own for a status wins, any other status says why", () => {
  const own = { 409: "Taken.", 503: "Bandcamp is down." };
  same(failure("link", err(409), own), "Taken.");
  same(failure("link", err(503), own), "Bandcamp is down.");
  same(failure("link", err(404), own), "Couldn't link: That is no longer there.");
  same(failure("link", new Error("boom"), own), "Couldn't link: boom");
});

Deno.test("failure: a 422 refusal says what the node said, not the conflict wording", () => {
  same(failure("install mdma-usb", err(422, "mdma-usb is not in the MDMA repository")), "Couldn't install mdma-usb: mdma-usb is not in the MDMA repository");
});

Deno.test("failure: no error at all still says something", () => {
  same(failure("save", null, { 409: "Taken." }), "Couldn't save: Something went wrong.");
  same(failure("save", undefined), "Couldn't save: Something went wrong.");
});

Deno.test("nodeWords: what the node said, else the wording of the class", () => {
  same(nodeWords(err(400, "name taken")), "name taken");
  same(nodeWords(err(409, "busy")), "busy");
  same(nodeWords(err(0, "offline")), "The node did not answer. Try again in a moment."); // "offline" is the client's, not the node's
  same(nodeWords(err(409)), "That changed elsewhere. Try again.");
  same(nodeWords(null), "Something went wrong.");
});

Deno.test("conflictCurrent: the playlist a 409 carries, null for anything else", () => {
  const current = { version: "v2", entries: [] };
  same(conflictCurrent({ status: 409, body: { current } }), current);
  same(conflictCurrent({ status: 409, body: { error: "busy" } }), null);
  same(conflictCurrent({ status: 409, body: null }), null);
  same(conflictCurrent({ status: 404, body: { current } }), null);
  same(conflictCurrent(null), null);
});
