// Text formatting shown across the console: durations, counts, times, BPM, sync progress.
import { formatBytes, formatDuration, plural, fmt, fmtMs, remainingText, clockText, fmtTotal, ago, greeting, untilNextHour, phaseText, reportText, subOf, songCounts, paddedCount, bpmText } from "../static/js/format.js";

function eq(actual, expected) {
  if (actual !== expected) throw new Error("expected " + JSON.stringify(expected) + ", got " + JSON.stringify(actual));
}

Deno.test("plural: adds an s unless the count is one", () => {
  eq(plural(1, "song"), "1 song");
  eq(plural(0, "song"), "0 songs");
  eq(plural(2, "song"), "2 songs");
});

Deno.test("fmt: minutes and zero-padded seconds, rounded to the second", () => {
  eq(fmt(0), "0:00");
  eq(fmt(65), "1:05");
  eq(fmt(59.6), "1:00");
  eq(fmt(3600), "60:00");
});

Deno.test("fmtMs: floors by default, and rounds as told", () => {
  eq(fmtMs(119600), "1:59");
  eq(fmtMs(119600, "round"), "2:00");
  eq(fmtMs(119100, "ceil"), "2:00");
  eq(fmtMs(-500), "0:00");
});

Deno.test("remainingText: the time left counts up to the next second; no length is -0:00", () => {
  eq(remainingText(0, 180000), "-3:00");
  eq(remainingText(59500, 180000), "-2:01"); // 120.5 s left
  eq(remainingText(180000, 180000), "-0:00");
  eq(remainingText(5000, 0), "-0:00");
  eq(remainingText(190000, 180000), "-0:00"); // past the end never shows a plus
});

Deno.test("clockText: the position floors to the second, the length rounds, and an unknown length is left out", () => {
  eq(clockText(5000, 0), "0:05");
  eq(clockText(59900, 61500), "0:59 / 1:02"); // 59.9 s is still 0:59; 61.5 s is 1:02
  eq(clockText(0, 61500), "0:00 / 1:02");
});

Deno.test("fmt: a negative time is zero", () => {
  eq(fmt(-3), "0:00");
});

Deno.test("formatDuration: m:ss under an hour, h:mm:ss from an hour up, never negative", () => {
  eq(formatDuration(0), "0:00");
  eq(formatDuration(65), "1:05");
  eq(formatDuration(3599), "59:59");
  eq(formatDuration(3600), "1:00:00");
  eq(formatDuration(3726), "1:02:06");
  eq(formatDuration(-5), "0:00");
});

Deno.test("formatBytes: decimal units, one decimal from kB up", () => {
  eq(formatBytes(0), "0 B");
  eq(formatBytes(512), "512 B");
  eq(formatBytes(1500), "1.5 kB");
  eq(formatBytes(1_400_000_000), "1.4 GB");
  eq(formatBytes(-1), "0 B");
});

Deno.test("fmtTotal: minutes under an hour, rounded", () => {
  eq(fmtTotal([]), "0 min");
  eq(fmtTotal([{ duration_secs: 60 }, { duration_secs: 30 }]), "2 min");
  eq(fmtTotal([{ duration_secs: 29 }]), "0 min");
});

Deno.test("fmtTotal: hours and minutes from an hour up", () => {
  eq(fmtTotal([{ duration_secs: 3600 }]), "1 h 0 min");
  eq(fmtTotal([{ duration_secs: 3000 }, { duration_secs: 1500 }]), "1 h 15 min");
});

Deno.test("fmtTotal: a track without a duration counts as none", () => {
  eq(fmtTotal([{ duration_secs: 120 }, {}, { duration_secs: null }]), "2 min");
});

Deno.test("ago: under a minute, and a time in the future, is just now", () => {
  const now = 1_000_000_000;
  eq(ago(now, now), "just now");
  eq(ago(now - 59_999, now), "just now");
  eq(ago(now + 600_000, now), "just now");
});

Deno.test("ago: minutes, then hours, then days", () => {
  const now = 1_000_000_000;
  const min = 60_000;
  eq(ago(now - 5 * min, now), "5 min ago");
  eq(ago(now - 59 * min, now), "59 min ago");
  eq(ago(now - 60 * min, now), "1 h ago");
  eq(ago(now - 1439 * min, now), "23 h ago");
  eq(ago(now - 1440 * min, now), "1 day ago");
  eq(ago(now - 3 * 1440 * min, now), "3 days ago");
});

Deno.test("greeting: night until 5, morning until 12, afternoon until 18, then evening", () => {
  eq(greeting(0), "Good night");
  eq(greeting(4), "Good night");
  eq(greeting(5), "Good morning");
  eq(greeting(11), "Good morning");
  eq(greeting(12), "Good afternoon");
  eq(greeting(17), "Good afternoon");
  eq(greeting(18), "Good evening");
  eq(greeting(23), "Good evening");
});

Deno.test("phaseText: each phase's word, Syncing for one it does not know", () => {
  eq(phaseText({ phase: "fetching" }), "Fetching");
  eq(phaseText({ phase: "matching" }), "Matching");
  eq(phaseText({ phase: "rematching" }), "Matching");
  eq(phaseText({ phase: "merging" }), "Merging");
  eq(phaseText({ phase: "new-phase" }), "Syncing");
});

Deno.test("phaseText: downloads say how far they got, once any are queued", () => {
  eq(phaseText({ phase: "syncing", downloads: { completed: 2, queued: 5 } }), "Downloading 2/5");
  eq(phaseText({ phase: "syncing", downloads: { completed: 0, queued: 0 } }), "Downloading");
  eq(phaseText({ phase: "syncing", downloads: null }), "Downloading");
});

Deno.test("reportText: added, removed and moved, and pending only when there are any", () => {
  eq(reportText({ added: 3, removed: 1, moved: 2, pending: 2 }), "Synced from Bandcamp: +3 −1 ↕2, 2 pending");
  eq(reportText({ added: 0, removed: 0, moved: 0, pending: 0 }), "Synced from Bandcamp: +0 −0 ↕0");
});

Deno.test("subOf: artist and duration, whichever the track has", () => {
  eq(subOf({ artist: "Ann", duration_secs: 65 }), "Ann · 1:05");
  eq(subOf({ artist: "Ann" }), "Ann");
  eq(subOf({ duration_secs: 65 }), "1:05");
  eq(subOf({ artist: "Ann", duration_secs: 0 }), "Ann");
});

Deno.test("subOf: no track is no line", () => {
  eq(subOf(null), "");
});

Deno.test("songCounts: the songs, and the unavailable lines only when there are any", () => {
  eq(songCounts(1, 0), "1 song");
  eq(songCounts(0, 0), "0 songs");
  eq(songCounts(3, 2), "3 songs · 2 unavailable");
});

Deno.test("paddedCount: two digits at least", () => {
  eq(paddedCount(0), "00");
  eq(paddedCount(7), "07");
  eq(paddedCount(42), "42");
  eq(paddedCount(120), "120");
});

Deno.test("bpmText: the BPM rounded to a whole number, empty without one", () => {
  eq(bpmText({ bpm: 127.6 }), "128");
  eq(bpmText({ bpm: 0 }), "0");
  eq(bpmText({ bpm: null }), "");
  eq(bpmText({}), "");
});

Deno.test("bpmText: a unit follows the number only when there is one", () => {
  eq(bpmText({ bpm: 124.2 }, " BPM"), "124 BPM");
  eq(bpmText({ bpm: null }, " BPM"), "");
});

Deno.test("bpmText: digits asks for decimals", () => {
  eq(bpmText({ bpm: 128 }, " BPM", 2), "128.00 BPM");
  eq(bpmText({ bpm: 127.6 }, "", 1), "127.6");
  eq(bpmText({ bpm: null }, "", 2), "");
});

// Stockholm's clocks in 2026: CET (UTC+1) until 29 March 01:00 UTC, CEST (UTC+2) until 25 October 01:00 UTC.
const SPRING = Date.UTC(2026, 2, 29, 1);
const AUTUMN = Date.UTC(2026, 9, 25, 1);
const stockholm = (at) => (at.getTime() >= SPRING && at.getTime() < AUTUMN ? 120 : 60);
const MIN = 60000;

Deno.test("untilNextHour: the wait to the next turn of the hour on the local clock, a whole hour at the turn itself", () => {
  eq(untilNextHour(new Date(Date.UTC(2026, 11, 27, 10, 30)), stockholm), 30 * MIN); // 11:30 CET
  eq(untilNextHour(new Date(Date.UTC(2026, 11, 27, 10, 59, 59, 999)), stockholm), 1);
  eq(untilNextHour(new Date(Date.UTC(2026, 11, 27, 11)), stockholm), 60 * MIN); // 12:00 CET
  // A zone half an hour off UTC turns its hours at :30 UTC.
  eq(untilNextHour(new Date(Date.UTC(2026, 11, 27, 10, 0)), () => 330), 30 * MIN);
});

Deno.test("untilNextHour: across a change of the clocks the wait ends at the change, and the next is reckoned from there", () => {
  // Forward: at 01:30 CET the next turn is the change, 30 minutes on, when the clock reads 03:00 CEST.
  eq(untilNextHour(new Date(SPRING - 30 * MIN), stockholm), 30 * MIN);
  eq(untilNextHour(new Date(SPRING), stockholm), 60 * MIN);
  // Back: at 02:30 CEST the next turn is the change, when the clock reads 02:00 CET; then 03:00 CET an hour on.
  eq(untilNextHour(new Date(AUTUMN - 30 * MIN), stockholm), 30 * MIN);
  eq(untilNextHour(new Date(AUTUMN), stockholm), 60 * MIN);
  eq(untilNextHour(new Date(AUTUMN + 15 * MIN), stockholm), 45 * MIN);
});

Deno.test("untilNextHour: by default the zone is the Date's own", () => {
  const now = new Date(2026, 11, 27, 11, 30, 0, 0);
  const next = new Date(now.getTime() + untilNextHour(now));
  eq([next.getHours(), next.getMinutes(), next.getSeconds()].join(":"), "12:0:0");
});
