// @ts-check
// The review of a rekordbox plan (ADR-057): what is on the stick, read in pages, and the choices the
// person makes before Start (playlists, a fast lane, the tracks in no playlist, single tracks left
// out, the optional kinds).
// A thin view over `rekordboxLogic.js`; the pages come from the node through `loadPage`. The drives
// page hosts it and draws it in place of the list while it is open. Nothing runs at import time.
import { loadPage } from "./drivesApi.js";
import {
  CHECK_PROBABLE,
  CHECK_PROBABLE_WHAT,
  KINDS,
  UPDATE_TO_EXCLUDE,
  buildSelection,
  cannotStart,
  changeView,
  draftLine,
  holds,
  initialDraft,
  isChosen,
  isExcluded,
  pager,
  playlistName,
  playlistView,
  rekordboxRefusal,
  sectionKey,
  setKind,
  setMode,
  setOrphaned,
  setVerifyProbable,
  toggleChosen,
  toggleExcluded,
  toggleFirst,
  trackView,
} from "./rekordboxLogic.js";

/** @typedef {import("../../mdma-console/types/host.d.ts").Host} Host */
/** @typedef {import("./rekordboxLogic.js").Section} Section */
/** @typedef {import("./rekordboxLogic.js").Summary} Summary */
/** @typedef {"playlists" | "orphaned" | "changes" | "buckets"} Area where an open list is drawn */
/** @typedef {{ offset: number, total: number, items: any[] | null, error: string | null }} Paged */
/** @typedef {Paged & { area: Area, title: string, section: Section }} Detail */

/** A `data-k` part for any text: the page splits a `data-k` at its last ":". @param {unknown} v */
const part = (v) => encodeURIComponent(typeof v === "string" ? v : sectionKey(/** @type {any} */ (v)));

/**
 * @param {Host} host
 * @param {object} o
 * @param {string} o.label the stick's label
 * @param {number} o.planId
 * @param {Summary} o.summary
 * @param {string[]} o.summaryLines
 * @param {() => void} o.changed draw again
 * @param {() => boolean} o.blocked the node asked to wait (busy): Start and Not now wait too
 * @param {(selection: ReturnType<typeof buildSelection>) => Promise<void>} o.start
 * @param {() => Promise<void>} o.notNow throw the plan away
 * @param {() => void} o.close back to the drives
 * @param {(text: string) => void} o.replan the plan is gone: close, say so and offer to plan again
 */
export function createReview(host, o) {
  const { h } = host;
  let draft = initialDraft(o.planId, o.summary);
  /** @type {Paged} */
  let lists = { offset: 0, total: o.summary.playlists, items: o.summary.playlists > 0 ? null : [], error: null };
  /** @type {Detail | null} */
  let detail = null;
  let working = false;
  // Which request of each list is the latest, so that a late answer does not overwrite a newer one;
  // one per list, so that the playlists and an open list never drop each other's answers.
  let askedLists = 0;
  let askedDetail = 0;
  let gone = false;

  /** What a refused page means: a plan that is gone closes the review; anything else is said in place. @param {unknown} e */
  function refusedText(e) {
    const typed = rekordboxRefusal(e);
    if (typed.kind === "replan") {
      gone = true;
      o.replan(typed.text);
      return null;
    }
    return typed.kind === "message" ? typed.text : host.failure("read the plan", e);
  }

  /** @param {number} offset */
  async function loadLists(offset) {
    const mine = ++askedLists;
    lists = { ...lists, offset, items: null, error: null };
    o.changed();
    try {
      const rows = await loadPage(host, o.planId, "playlists", offset);
      if (mine !== askedLists || gone) return;
      lists = { offset, total: rows.total, items: rows.items, error: null };
    } catch (e) {
      if (mine !== askedLists || gone) return;
      const text = refusedText(e);
      if (text === null) return;
      lists = { ...lists, error: text };
    }
    o.changed();
  }

  /** @param {Area} area @param {string} title @param {Section} section @param {number} offset */
  async function open(area, title, section, offset) {
    const mine = ++askedDetail;
    detail = { area, title, section, offset, total: 0, items: null, error: null };
    o.changed();
    try {
      const rows = await loadPage(host, o.planId, section, offset);
      if (mine !== askedDetail || gone || !detail) return;
      detail = { ...detail, total: rows.total, items: rows.items };
    } catch (e) {
      if (mine !== askedDetail || gone || !detail) return;
      const text = refusedText(e);
      if (text === null) return;
      detail = { ...detail, error: text };
    }
    o.changed();
  }

  /** @param {(d: typeof draft) => typeof draft} fn */
  const edit = (fn) => () => {
    draft = fn(draft);
    o.changed();
  };

  /**
   * @param {string} k a `data-k`, "review:<what>"
   * @param {string} text
   * @param {() => void} onclick
   * @param {{ primary?: boolean, chip?: boolean, pressed?: boolean, role?: "checkbox" | "radio", disabled?: boolean, label?: string, describedby?: string }} [how]
   */
  function button(k, text, onclick, how = {}) {
    const blocked = working || how.disabled;
    return h("button", {
      class: how.chip ? "chip" : "btn" + (how.primary ? " primary" : ""),
      type: "button",
      text,
      "data-k": "review:" + k,
      role: how.role ?? null,
      "aria-checked": how.role ? String(!!how.pressed) : null,
      "aria-pressed": !how.role && how.pressed !== undefined ? String(how.pressed) : null,
      "aria-label": how.label ?? null,
      "aria-describedby": how.describedby ?? null,
      "aria-disabled": blocked ? "true" : null,
      onclick: () => {
        if (!blocked) onclick();
      },
    });
  }

  /** @param {string} label @param {any[]} kids */
  const radios = (label, kids) => h("div", { class: "chips", role: "radiogroup", "aria-label": label }, kids);
  /** @param {string} title @param {any[]} kids */
  const section = (title, kids) => h("div", { class: "section" }, [h("div", { class: "section-head" }, [h("h2", { text: title })]), ...kids]);
  /** @param {string} text @param {string} [id] */
  const sub = (text, id) => h("p", { class: "sub", text, id: id ?? null });

  /** The pager of a list, once its rows are there. @param {string} k @param {Paged} p @param {(offset: number) => void} go */
  function pages(k, p, go) {
    if (p.items === null) return null;
    const at = pager(p.total, p.offset, p.items.length);
    if (at.prev === null && at.next === null) return null;
    return h("div", { class: "btn-row" }, [
      at.prev !== null ? button(k + ":prev", "Previous", () => go(/** @type {number} */ (at.prev))) : null,
      h("span", { class: "sub", text: at.text }),
      at.next !== null ? button(k + ":next", "Next", () => go(/** @type {number} */ (at.next))) : null,
    ]);
  }

  /** A row of a list: a title, a line under it, and what goes on the right. @param {string} title @param {string} line @param {any[]} [right] */
  const row = (title, line, right = []) => h("div", {}, [h("div", { class: "ttl" }, [title, line ? h("small", { text: line }) : null]), ...right]);

  /**
   * A track of the stick: who, how it stands, its file on the stick (a download or a sample file is
   * recognised by it), and whether it is imported. Unticked, it is left out wherever it is listed.
   * Only a node that says it leaves tracks out (`takes_exclude`) gets the tick: an older one would
   * import them anyway.
   * @param {ReturnType<typeof trackView>} t
   */
  function trackRow(t) {
    const id = o.summary.takesExclude ? t.id : null;
    return h("div", {}, [
      h("div", { class: "ttl" }, [t.who, h("small", { text: t.state }), t.location ? h("small", { text: t.location }) : null]),
      id === null ? null : button("exclude:" + id, "Import", edit((d) => toggleExcluded(d, id)), { chip: true, role: "checkbox", pressed: !isExcluded(draft, id), label: "Import " + t.who }),
    ]);
  }

  /** The open list, when it belongs to `area`. @param {Area} area */
  function detailOf(area) {
    if (!detail || detail.area !== area) return null;
    const d = detail;
    const go = (/** @type {number} */ offset) => void open(d.area, d.title, d.section, offset);
    const tracks = d.section !== "unlisted_audio" && !(typeof d.section === "object" && "changes" in d.section);
    /** @param {any} item */
    const line = (item) => {
      if (d.section === "unlisted_audio") return row(String(item?.path ?? "?"), host.formatBytes(Number(item?.bytes) || 0));
      if (typeof d.section === "object" && "changes" in d.section) {
        const c = changeView(item);
        return row(c.who, c.detail);
      }
      const t = trackView(item);
      return trackRow(t);
    };
    return h("div", { class: "section", role: "region", "aria-label": d.title }, [
      h("div", { class: "section-head" }, [h("h2", { text: d.title }), button("detail:close", "Close", () => ((detail = null), o.changed()))]),
      tracks && !o.summary.takesExclude ? sub(UPDATE_TO_EXCLUDE) : null,
      d.error ? h("div", { class: "empty", role: "status", text: d.error }) : null,
      !d.error && !d.items ? h("div", { class: "empty", text: "Loading…" }) : null,
      d.items && d.items.length === 0 ? h("div", { class: "empty", text: d.offset > 0 ? "No more rows." : "None." }) : null,
      d.items && d.items.length ? h("div", { class: "list" }, d.items.map(line)) : null,
      pages("detail", d, go),
    ]);
  }

  function playlists() {
    const s = o.summary;
    const only = draft.mode === "only";
    /** @param {any} raw */
    const item = (raw) => {
      const p = playlistView(raw);
      const k = part(p.id);
      return row(p.name, p.sub, [
        p.replaces ? h("span", { class: "pill", text: "replaces" }) : null,
        h("div", { class: "btn-row" }, [
          only ? button("pick:" + k, "Import", edit((d) => toggleChosen(d, p.id)), { chip: true, role: "checkbox", pressed: isChosen(draft, p.id), label: "Import " + p.name }) : null,
          button("first:" + k, "First", edit((d) => toggleFirst(d, p.id)), { chip: true, pressed: holds(draft.first, p.id), label: "Import " + p.name + " first" }),
          button("tracks:" + k, "Tracks", () => void open("playlists", "Tracks of " + p.name, { playlist_tracks: p.id }, 0), { label: "Tracks of " + p.name }),
        ]),
      ]);
    };
    return section(`Playlists (${s.playlists})`, [
      radios("Which playlists", [
        button("mode:all", "All playlists", edit((d) => setMode(d, "all")), { chip: true, role: "radio", pressed: !only }),
        button("mode:only", "Only the ones I choose", edit((d) => setMode(d, "only")), { chip: true, role: "radio", pressed: only }),
      ]),
      sub(draft.first.length ? "First: " + draft.first.map(playlistName).join(", ") : "Mark playlists First to import them before the rest."),
      lists.error ? h("div", { class: "empty", role: "status", text: lists.error }) : null,
      !lists.error && !lists.items ? h("div", { class: "empty", text: "Loading…" }) : null,
      lists.items && lists.items.length ? h("div", { class: "list" }, lists.items.map(item)) : null,
      lists.items && lists.items.length === 0 ? h("div", { class: "empty", text: "No playlists on the stick." }) : null,
      pages("playlists", lists, (offset) => void loadLists(offset)),
      detailOf("playlists"),
    ]);
  }

  function kinds() {
    const s = o.summary;
    /** @param {string} kind */
    const described = (kind) => `rb-kind-${kind}`;
    return section("What to import", [
      sub("BPM, key and beat grid always come from rekordbox: it is the master for them."),
      h(
        "div",
        { class: "chips" },
        KINDS.map(([kind, label]) => {
          const nothing = kind === "audio" && s.bringIn === 0;
          return button("kind:" + kind, label, edit((d) => setKind(d, kind, !d.kinds[kind])), { chip: true, role: "checkbox", pressed: draft.kinds[kind] && !nothing, disabled: nothing, describedby: described(kind) });
        }),
      ),
      ...KINDS.map(([kind, label, what]) => sub(`${label}: ${kind === "audio" && s.bringIn === 0 ? "nothing to bring in, the library has every track" : what}.`, described(kind))),
      // only a node that says it skips probable tracks gets the choice: an older one reads every file
      s.takesVerify
        ? h("div", { class: "chips" }, [
            button("verify", CHECK_PROBABLE, edit((d) => setVerifyProbable(d, !d.verifyProbable)), { chip: true, role: "checkbox", pressed: draft.verifyProbable, describedby: "rb-verify" }),
          ])
        : null,
      s.takesVerify ? sub(CHECK_PROBABLE_WHAT, "rb-verify") : null,
    ]);
  }

  function orphaned() {
    const n = o.summary.orphaned;
    if (!n) return null;
    return section(`Tracks in no playlist (${n})`, [
      h("div", { class: "btn-row" }, [
        radios("Tracks in no playlist", [
          button("orphaned:all", "All", edit((d) => setOrphaned(d, "all")), { chip: true, role: "radio", pressed: draft.orphaned === "all" }),
          button("orphaned:none", "None", edit((d) => setOrphaned(d, "none")), { chip: true, role: "radio", pressed: draft.orphaned === "none" }),
        ]),
        button("orphaned:show", "Show", () => void open("orphaned", "Tracks in no playlist", "orphaned", 0), { label: "Show the tracks in no playlist" }),
      ]),
      detailOf("orphaned"),
    ]);
  }

  function changes() {
    const list = o.summary.changes;
    return section("Changes", [
      list.length
        ? h(
            "div",
            { class: "list" },
            list.map((c) =>
              row(`${c.count} ${c.label}`, c.optional && !draft.kinds[c.optional] ? "off: not imported with this choice" : c.optional ? "" : "always", [
                button("changes:" + part(c.kind), "Show", () => void open("changes", "Changes: " + c.label, { changes: c.kind }, 0), { label: "Show changes of " + c.label }),
              ]),
            ),
          )
        : sub("Nothing differs from the library."),
      detailOf("changes"),
    ]);
  }

  function buckets() {
    const s = o.summary;
    const rows = s.bucketSections.map((b) =>
      row(`${b.count} ${b.label.toLowerCase()}`, "", [button("bucket:" + part(b.section), "Show", () => void open("buckets", b.label, b.section, 0), { label: "Show " + b.label })]),
    );
    if (s.unknownBuckets) rows.push(row(`${s.unknownBuckets} of a kind this console does not know`, "update the console to see them"));
    if (s.unlistedAudio) rows.push(row(`${s.unlistedAudio} audio not in rekordbox's list`, "not imported", [button("unlisted", "Show", () => void open("buckets", "Audio not in rekordbox's list", "unlisted_audio", 0), { label: "Show audio not in rekordbox's list" })]));
    return section("Tracks by how they match the library", [rows.length ? h("div", { class: "list" }, rows) : sub("No tracks."), detailOf("buckets")]);
  }

  /** Run `fn` with the review's buttons waiting. @param {() => Promise<void>} fn */
  async function busy(fn) {
    working = true;
    o.changed();
    await fn();
    working = false;
    o.changed();
  }

  return {
    /** Read the first page of playlists (none to read on a stick without playlists). */
    begin: () => (o.summary.playlists > 0 ? void loadLists(0) : o.changed()),
    /** The plan this review is of. */
    planId: o.planId,
    /** What the page compares to see whether to draw again. */
    signature: () => JSON.stringify([draft, lists, detail, working]),
    view() {
      const why = cannotStart(draft, o.summary);
      const waits = o.blocked();
      const [head, ...rest] = o.summaryLines;
      return h("div", { class: "settings-wrap" }, [
        h("div", { class: "section-head" }, [h("h2", { text: "Import from " + o.label }), button("back", "Back", o.close)]),
        h("div", { class: "said" }, [head ? h("p", { class: "said-head", text: head }) : null, ...rest.map((l) => h("p", { class: "said-line", text: l }))]),
        kinds(),
        playlists(),
        orphaned(),
        changes(),
        buckets(),
        h("div", { class: "section" }, [
          h("p", { class: "said-head", text: draftLine(draft, o.summary) }),
          why ? h("p", { class: "said-line", role: "status", text: why }) : null,
          h("div", { class: "btn-row" }, [
            button("start", "Start import", () => void busy(() => o.start(buildSelection(draft))), { primary: true, disabled: !!why || waits }),
            button("notnow", "Not now", () => void busy(o.notNow), { disabled: waits }),
          ]),
        ]),
      ]);
    },
  };
}
