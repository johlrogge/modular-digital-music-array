// What goes around a track's waveform, as utsikt views generic in their action (#262 S2b): the profile select, the
// colour legend, and the note that says what is the matter with the waveform. The preview deck's timeline
// (timeline.ts) draws them now; the editor's foot will in S2c (until then it keeps overview.js's DOM builders).
import type { Tagged, View } from "./ui/view.js";
import { viewsOf } from "./ui/view.js";
import { reason } from "./errors.js";
import { computeNote } from "./waveformDraw.js";
import { disabledWhen } from "./listViews.js";
import type { WaveformProfile, WaveformProfiles } from "../../types/api.d.ts";
import type { Spec } from "./overviewStrip.js";

/** Where Compute waveform stands for a track without a spectrum (waveformDraw.js computeNote); undefined before it was asked. */
export type ComputeState = "queued" | "unavailable" | "complete" | "hidden";

/**
 * The profile select of a track with a waveform: the node's profiles, `current` chosen. A choice gives `pick(id)`; one the
 * update refuses is set back by the next draw.
 */
export function profileSelect<A extends Tagged>(profiles: WaveformProfiles, current: WaveformProfile, pick: (id: string) => A | null): View<A> {
  const v = viewsOf<A>();
  return v(
    "select",
    { class: "tl-profile", "aria-label": "Waveform profile", on: { change: (e) => pick(e.currentTarget.value) } },
    profiles.profiles.map((p) => v("option", { key: p.id, value: p.id, selected: p.id === current.id ? "selected" : "unselected" }, p.name)),
  );
}

/** The colour legend of `profile`: a swatch, the band's name and its range for each band. Generated from the profile; no colours are listed here. */
export function colourLegendView<A extends Tagged>(profile: WaveformProfile): View<A> {
  const v = viewsOf<A>();
  return v(
    "span",
    { class: "ed-colours", role: "group", "aria-label": "Waveform colours" },
    profile.bands.map((b) => v("span", { class: "ed-col" }, v("i", { class: "ed-col-swatch", style: { "--swatch": b.colour } }), b.name + " " + b.range)),
  );
}

/**
 * What a strip without a waveform says: an error, or for a track without a spectrum what the compute `state` allows,
 * with a "Compute waveform" button that gives `compute` (none when `compute` is null), held while `asking`. [] for a
 * track with a waveform, and when there is nothing to say.
 */
export function waveformNote<A extends Tagged>(spec: Spec, state: ComputeState | undefined, compute: A | null, asking = false): View<A>[] {
  const v = viewsOf<A>();
  if (spec.error) return [v("span", { class: "kicker", role: "alert" }, "Waveform unavailable (" + reason(spec.error as Parameters<typeof reason>[0]) + ")")];
  if (spec.meta) return [];
  const { note, action } = computeNote(state);
  return [
    ...(note ? [v("span", { class: "kicker", role: "status" }, note)] : []),
    ...(action && compute ? [v("button", { type: "button", class: "btn ghost", disabled: disabledWhen(asking), on: { click: compute } }, "Compute waveform")] : []),
  ];
}
