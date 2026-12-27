// What a page draws above a pane's rows, in the pane's own root (ADR-073, #262 S5.2): the library's bulk
// bar while narrowed, and an artist's album cards with the "Tracks N" heading. Both read the rows the
// state shows (rowPane.ts shownTracks), so they follow each answer of the bar and each new catalogue in
// the same draw as the rows, and a grid above a windowed list that shrinks moves the window with it.
// One owner for both (PaneOwner): the cards' play and broken covers, the queue buttons' presses with the
// ones whose request is out, and the bulk bar's menus. A press acts on the rows shown when it is pressed,
// and a card's play reads its tracks from the store when it runs, never from the draw.
import type { Step } from "./ui/app.js";
import { type Element, memo, type View, viewsOf } from "./ui/view.js";
import { type Action, type Effect, mountOwned, type PaneMount, type PaneOwner, shownTracks, type State, update as paneUpdate } from "./rowPane.js";
import type { ListEffect } from "./trackListView.js";
import { plural, setOf } from "./core.js";
import { energyMenu, playlistMenu } from "./lists.js";
import { groupAlbums } from "./logic.js";
import { albumCard, bulkBar, type BulkMenu, type CardActs, type CardRef, playCard, queueRun, type QueueWhich, sectionHead } from "./listViews.js";
import type { ApiTrack } from "../../types/api.d.ts";

/** The owner's own: the covers that failed to load, and the queue buttons whose request is out. Replaced on a change only. */
export interface Own {
  readonly broken: readonly string[];
  readonly busy: readonly QueueWhich[];
}

export type AboveState = State & { readonly own: Own };

export type AboveAction =
  | { readonly type: "card-play"; readonly of: CardRef }
  | { readonly type: "cover-failed"; readonly src: string }
  | { readonly type: "bulk-queue"; readonly which: QueueWhich }
  | { readonly type: "bulk-done"; readonly which: QueueWhich }
  | { readonly type: "bulk-menu"; readonly menu: BulkMenu };

export type AboveEffect =
  | Effect
  | { readonly type: "card-play"; readonly of: CardRef }
  | {
    readonly type: "bulk-queue";
    readonly which: QueueWhich;
    readonly tracks: readonly ApiTrack[];
  }
  | {
    readonly type: "bulk-menu";
    readonly menu: BulkMenu;
    readonly tracks: readonly ApiTrack[];
  };

/** What goes above the rows, from the tracks shown (never none), whether they are narrowed, and the owner's own: a `div`, or null. */
export type Above = (
  rows: readonly ApiTrack[],
  narrowed: boolean,
  own: Own,
) => View<Action | AboveAction> | null;

const NONE_OWN: Own = Object.freeze({ broken: [], busy: [] });

const withOwn = (s: AboveState, own: Own): Step<AboveState, AboveEffect> => ({
  state: { ...s, own },
  effects: [],
});

export function update(
  s: AboveState,
  action: Action | AboveAction,
): Step<AboveState, AboveEffect> {
  switch (action.type) {
    case "card-play":
      return { state: s, effects: [{ type: "card-play", of: action.of }] };
    case "cover-failed":
      return s.own.broken.includes(action.src) ? { state: s, effects: [] } : withOwn(s, { ...s.own, broken: [...s.own.broken, action.src] });
    case "bulk-queue": {
      // A press while its request is out does nothing: a queue request is not idempotent.
      if (s.own.busy.includes(action.which)) return { state: s, effects: [] };
      const step = withOwn(s, {
        ...s.own,
        busy: [...s.own.busy, action.which],
      });
      return {
        ...step,
        effects: [{
          type: "bulk-queue",
          which: action.which,
          tracks: shownTracks(s),
        }],
      };
    }
    case "bulk-done":
      return withOwn(s, {
        ...s.own,
        busy: s.own.busy.filter((w) => w !== action.which),
      });
    case "bulk-menu":
      return {
        state: s,
        effects: [{
          type: "bulk-menu",
          menu: action.menu,
          tracks: shownTracks(s),
        }],
      };
    default:
      return paneUpdate(s, action);
  }
}

function run(
  effect: AboveEffect,
  act: (action: Action | AboveAction) => void,
  box: HTMLElement,
): ListEffect<Action | AboveAction> | null {
  switch (effect.type) {
    case "card-play":
      playCard(effect.of);
      return null;
    case "bulk-queue": {
      const which = effect.which;
      void queueRun(
        which,
        setOf(effect.tracks),
        plural(effect.tracks.length, "track"),
      ).finally(() => act({ type: "bulk-done", which }));
      return null;
    }
    case "bulk-menu": {
      const anchor = box.querySelector(
        '.bulk [data-menu="' + effect.menu + '"]',
      );
      if (!anchor) {
        throw new Error(
          "the bulk bar has no " + effect.menu + " button to open its menu at",
        );
      }
      (effect.menu === "energy" ? energyMenu : playlistMenu)(
        anchor,
        effect.tracks,
        plural(effect.tracks.length, "track"),
      );
      return null;
    }
    default:
      return effect;
  }
}

/**
 * The element `above` drew, as utsikt's memo takes it: drawn again only when the rows, the narrowing or the
 * owner's own changed, not on a scroll. It must be a `div`: utsikt throws for a memo that draws another tag.
 */
const drawnAbove = (d: { readonly view: View<Action | AboveAction> }) => d.view as Element<Action | AboveAction, "div">;

/** The owner for `above`: the view is worked out again only when what it reads changed (the root draws on every scroll). */
function owner(above: Above): PaneOwner<AboveState, AboveAction, AboveEffect> {
  let last: {
    items: unknown;
    matches: unknown;
    tracks: unknown;
    narrowed: boolean;
    own: Own;
    data: { view: View<Action | AboveAction> } | null;
  } | null = null;
  return {
    init: (s) => ({ ...s, own: NONE_OWN }),
    update,
    run,
    above(s) {
      const narrowed = s.narrow.kind === "matched";
      if (
        !last || last.items !== s.items || last.matches !== s.matches ||
        last.tracks !== s.tracks || last.narrowed !== narrowed ||
        last.own !== s.own
      ) {
        const rows = shownTracks(s);
        const view = rows.length ? above(rows, narrowed, s.own) : null;
        last = {
          items: s.items,
          matches: s.matches,
          tracks: s.tracks,
          narrowed,
          own: s.own,
          data: view ? { view } : null,
        };
      }
      return last.data ? memo("div", "above", drawnAbove, last.data) : null;
    },
  };
}

/** A pane's mount (rowPane.ts Owned) that draws `above` over its rows. */
export const aboveMount = (above: Above): PaneMount<AboveAction> => (box, source, none, kind, world) =>
  mountOwned<AboveState, AboveAction, AboveEffect>(
    box,
    source,
    none,
    kind,
    world,
    owner(above),
  );

const v = viewsOf<Action | AboveAction>();

/** The library's Tracks tab: the bulk bar while narrowed, acting on the rows shown. */
export const bulkAbove: Above = (rows, narrowed, own) =>
  narrowed
    ? bulkBar<Action | AboveAction>(rows.length, own.busy, {
      queue: (which) => ({ type: "bulk-queue", which }),
      menu: (menu) => ({ type: "bulk-menu", menu }),
    })
    : null;

const cardActs = (own: Own): CardActs<Action | AboveAction> => ({
  play: (of) => ({ type: "card-play", of }),
  coverFailed: (src) => ({ type: "cover-failed", src }),
  broken: own.broken,
});

/** An artist's page: the albums of the rows shown as cards, when there are any, then the "Tracks N" heading. */
export const artistAbove: Above = (rows, _narrowed, own) => {
  // The albums are counted here, not in library_projection: a separate issue (the design's D7).
  const albums = groupAlbums(rows);
  const acts = cardActs(own);
  return v(
    "div",
    { class: "section artist-above" },
    albums.length
      ? [
        sectionHead<Action | AboveAction>("Albums", albums.length),
        v(
          "div",
          { class: "grid" },
          albums.map((a: Parameters<typeof albumCard>[0]) => albumCard(a, acts)),
        ),
      ]
      : null,
    sectionHead<Action | AboveAction>("Tracks", rows.length),
  );
};
