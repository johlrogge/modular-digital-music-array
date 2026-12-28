// What goes around a track's waveform, as utsikt views generic in their action (#262 S2b): the profile select, the
// colour legend, and the note that says what is the matter with the waveform, in one row (waveformRow). The preview
// deck's timeline (timeline.ts) and the editor's foot (editorApp.ts footView, S2c) draw them, and share from here
// which profile shows, a pick of another, and the one duration of the waveform and its lines.
import type { Tagged, View } from "./ui/view.js";
import { viewsOf } from "./ui/view.js";
import { reason } from "./errors.js";
import { chosenProfile, computeNote, rememberProfile, spanMs } from "./waveformDraw.js";
import { disabledWhen } from "./listViews.js";
import type { ApiTimeline, WaveformProfile, WaveformProfiles } from "../../types/api.d.ts";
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

/**
 * The row under a strip: for a track with a waveform the profile select (a choice gives `pick(id)`) and, with `legend`,
 * the colour legend; else what waveformNote says. [] when there is nothing to say.
 */
export function waveformRow<A extends Tagged>(
  spec: Spec,
  profile: WaveformProfile | null,
  pick: (id: string) => A | null,
  { state, compute = null, asking = false, legend = false }: { state?: ComputeState; compute?: A | null; asking?: boolean; legend?: boolean } = {},
): View<A>[] {
  const v = viewsOf<A>();
  const row = spec.meta && spec.profiles && profile ? [profileSelect<A>(spec.profiles, profile, pick), ...(legend ? [colourLegendView<A>(profile)] : [])] : waveformNote<A>(spec, state, compute, asking);
  return row.length ? [v("div", { key: "wf", class: "tl-wf-row" }, row)] : [];
}

/** The profile a spectrum is shown with: the one this browser chose (waveformDraw.js chosenProfile); null without a waveform. */
export const profileOf = (spec: Spec): WaveformProfile | null => (spec.meta && spec.profiles ? chosenProfile(spec.profiles) : null);

/** The profile `id` of the spectrum, to show in place of `shown`; null when it has none such, or it is the one shown. */
export function pickedProfile(spec: Spec, id: string, shown: WaveformProfile | null): WaveformProfile | null {
  const profile = spec.profiles?.profiles.find((p) => p.id === id);
  return profile && profile !== shown ? profile : null;
}

/** Show `profile` in each of `views` (a strip, a zoomed view), and remember it in this browser (ADR-054 W6). */
export function showProfile(profile: WaveformProfile, ...views: readonly ({ setProfile: (p: WaveformProfile) => void } | null)[]): void {
  rememberProfile(profile.id);
  for (const view of views) view?.setProfile(profile);
}

/** The one duration (ms) of the waveform, the phrase lines, the cues and a click (waveformDraw.js spanMs): the spectrum's, else `dur` (the player's), else the timeline's. */
export const spanOf = (spec: Spec, data: Pick<ApiTimeline, "duration_ms">, dur = 0): number => spanMs((spec.meta ?? null) as Parameters<typeof spanMs>[0], dur || data.duration_ms || 0);
