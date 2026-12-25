# ADR-038: Library layers

## Status

Proposed, 2026-11-27 (Joakim decided the direction).

- **Amends:** ADR-001 (one writer, many logs), ADR-021 (one replica per log), ADR-030 (§1, §6, §7 per layer), ADR-035 §4.1 (sorting is per log; a layer is never inferred from an entity).
- **Builds on:** ADR-004 (one fold), ADR-018/ADR-020 (source identity), ADR-022 (build-time client facts), ADR-035 (services write facts through the library).
- **Follow-ups (not decided here, open questions for Joakim):** promotion on purchase; explore playlists; the explore fetch cache and playback; the recordings pipeline (formerly "mixes", ADR-039).
- **Amended by ADR-039 (proposed):** §1.1, §2, §3.1, §3.2, §3.4, §6.2, §6.5.2, §6.5.3, §6.5.7, §6.5.8 and open question 4. The "mixes" layer is renamed "recordings".
- **Amended by ADR-071 (proposed; decided points are Joakim's, 984, 986, 1044, the rest is a proposal):** §6.2 (provisioning offers the optional packages, unchecked except mdma-bandcamp) and §6.4 (the provisioning item is done: node profiles).

## Context

- Joakim wants material the user does not own in the library: explore (yt-dlp backed, ships to beta testers) and recordings (recorded sets and other own recordings; ADR-039, formerly "mixes").
- Today every fact lives in one log, `/metadata/facts.jsonl`, written only by ACID (ADR-001). Clients replicate it whole (ADR-021) and fold it locally (ADR-030).
- An entity counts as live as soon as it has any provenance (ADR-035 Context). Any non-owned fact folded by the owned fold becomes a ghost track.
- Explore material is ephemeral: it is compacted or dropped. The owned log is append-only and backed up. Recordings are permanent but are not owned tracks.
- Explore must be optional, and in future so must Bandcamp. Today the console, the provisioning and the packaging assume Bandcamp (§6.5.1).

## Decision

### 1. One fact log per layer

1. **Layout.**
   - `library`: `/metadata/facts.jsonl` with `facts.epoch` (unchanged, the owned layer).
   - `explore`: `/metadata/layers/explore/facts.jsonl` with its own `facts.epoch`.
   - `recordings`: `/metadata/layers/recordings/facts.jsonl` with its own `facts.epoch`. (Amended by ADR-039 §4.1: was `mixes`.)
2. **One ACID process, named logs.** `AcidRequest::{WriteFacts, RetractFacts, ReadStream, ReadEntity}` gain `log: LogName`. It defaults to `library` through serde and is skipped when serialised as `library`, so every existing client and line is unchanged. `StreamChunk` and `StreamDiverged` name their log.
   - `LogName` is a validated newtype (`[a-z0-9-]{1,64}`) in `acid_protocol`. ACID stays schemaless: it maps a name to a path and knows nothing about layers.
   - **A log exists if its directory exists.** `library` always exists. For any other name, ACID opens the log on first use and only when `layers/<name>/` is already there: it never creates that directory.
     - The epoch file is created on first open (a read may be the first open). The log file is created on the first write.
     - A write to a log with no directory is `UnknownLog`. A read of one is `LogAbsent { log }`, which is distinct from an empty log.
   - **Replies echo the log.** `StreamChunk`, `StreamDiverged` and `EntityFacts` carry `log` (default `library`, skipped when `library`). A client checks that the echo equals the log it asked for, the same way for every log, and a mismatch is an error (`WrongLog`). An ACID or gateway that predates named logs drops the name, so without the check its owned-log answer would pass for the requested log's.
   - Events (`FactsAsserted`, `FactsRetracted`) carry `log` too, and `cursor` is a cursor of that log. A subscriber that folds the owned log only ignores the events of other logs.
   - Each log has its own writer lock, its own epoch and its own cursor space. Cursors never cross logs.
3. **ACID stays the only writer of every log** (ADR-001, amended in §8).

### 2. Layer is data

- `LayerName` is a closed enum `Library | Explore | Recordings` in `library_ipc_protocol` (amended by ADR-039 §4.1: was `Mixes`). Each value maps to exactly one `LogName`. An unknown name on the wire is an error, never a default.
- `Layer { name: LayerName, retention: Retention }`, with `Retention::{Permanent, Ephemeral { policy: RetentionPolicy }}`.
  - `library` and `recordings` are `Permanent`. Their logs are never compacted or rewritten.
  - `explore` is `Ephemeral`. Its log may be compacted, which means a rewrite with a new epoch done with ACID stopped (ADR-017 §6.9 discipline). The shape of `RetentionPolicy` is decided by the explore follow-up ADR.
- A layer is not a polylith interface and not a trait. The layer set is data in code: what differs per layer is the entity key and the fold's value type (§3), not swappable behaviour.

### 3. Each layer is folded separately

1. `library_projection`'s fold becomes generic over the entity key: `Projection<K>`, with `K = ContentHash` for owned, `K = ExploreRef` for explore, and `RecordingsProjection` (keyed by `RecordingId`, see below) for recordings.
   - `ExploreRef` is a parsed newtype (a provider and a provider id, both domain types, never `ExploreRef(String)`). Its entity string is `explore:<provider>:<id>`. The exact shape belongs to the explore follow-up ADR.
   - The recordings log has two kinds of entity: takes (`ContentHash` of a stored file) and recordings (`RecordingId`, `recording:<uuid>`). User-facing facts attach to the `RecordingId`. The recordings fold is a dedicated `RecordingsProjection`, keyed by `RecordingId` with a take table, and produces `CatalogRow::Recording(RecordingInfo)`. Entities are sorted per ADR-035 §4.1 within the log. It is folded from the recordings log only, so a recording or a take never appears as an owned track. (Amended by ADR-039 §6; it said mixes are keyed by the `ContentHash` of the mix file.)
2. **Composition is one pure function** in `library_projection`: `compose(&LayerViews) -> Vec<CatalogRow>`, with `CatalogRow::{Owned(TrackInfo), Explore(ExploreInfo), Recording(RecordingInfo)}`, sorted by `sort_catalog` (ADR-030 §1.2) per row kind. `library_service`, `library_service_stub` and `client_facts_replica` all call it. Nobody else composes.
   - `TrackInfo` gains no `layer` field. Owned-only reads (search, list, marked, the TUI browser) keep returning `TrackInfo`. Layered reads return `CatalogRow`.
3. **Layer state is typed:** `LayerView::{Absent, Present(Projection<K>), Unavailable(Cause)}`. `Absent` (no log) is normal and silent. `Unavailable` (the log exists but cannot be read) is shown with its cause (§6.3). Neither one affects another layer.
4. **Invariant (property test).** For any owned log L and any explore and recordings logs, each of which may be absent, empty, arbitrary or unreadable: the owned rows of `compose` equal `project(L)`, byte for byte as JSON. This is a `proptest` in `library_projection`. ADR-030 §7's equivalence test is run per layer.

### 4. Links go one way

- Ephemeral layers may state facts whose value names an owned `ContentHash` (for example "same as" or "promoted to"). The owned layer never names an `ExploreRef` or a recording.
- The types enforce it. The owned fold's `MusicValue` has no variant that carries an `ExploreRef`, and `compose` resolves links only from ephemeral to owned. A link to an owned hash that does not exist is dropped in the view and never creates an owned row.

### 5. Services write into their layer through the library

- As in ADR-035, a service writes facts by asking the library, which names the layer's log to ACID. The library's write requests gain `layer: LayerName` (default `Library`).
- A service never answers library reads live. Reads come from the folded logs, so they work offline and on replicas (ADR-021, ADR-030). The service socket is only for the service's own commands (fetch, sync).
- Discovery stays as it is: a service is present when `/run/mdma/sources/<name>.sock` exists (gateway auto-discovery).

### 6. Optional layers and services

1. **Two independent facts, both observed and never configured twice.**
   - *Layer present* means its log directory exists (§1.2).
   - *Service present* means its socket exists (§5). What a present service can do is answered by Describe (§6.5).

   A layer can be present without its service (installed, then removed): its rows are shown and marked "<service> not installed", and actions that need the service are disabled. A service can be present for a layer it writes (bandcamp writes the owned layer).
2. **Packaging.** Every optional service is its own xbps package. Core packages never depend on an optional one.
   - `mdma-ytdlp`:
     - The source is named after its upstream (like mdma-bandcamp); the layer it writes stays `explore`, which later sources (e.g. SoundCloud) may also write. Socket: `ytdlp.sock`.
     - `depends="yt-dlp ffmpeg mdma-acid>=<v> mdma-gateway>=<v> mdma-library>=<v>"`, where `<v>` is the release that ships this ADR. The version pins are mandatory: an older ACID ignores the unknown `log` field and would write explore facts into the owned log, and an older gateway drops the `log` echo (a new client then refuses the reply, §1.2). The same pins apply to `mdma-usb`.
     - Its INSTALL creates `/metadata/layers/explore/` (chowned `mdma`) and enables its runit service.
     - Its REMOVE (not on upgrade) removes `/var/service/mdma-ytdlp`. It keeps the layer directory: dropping explore data is a deliberate, confirmed purge action in the console, never a side effect of removal.
   - The `recordings` directory is created by the INSTALL of `mdma-usb` (ADR-039 §1.1).
   - **Plugin lifecycle (implemented with `mdma-usb`).**
     - An optional package carries `tags="mdma-plugin"` in its template and is named `mdma-*`. Provisioning does not install it.
     - The console lists, under "Optional plugins" on the Updates page, the packages the synced index tags `mdma-plugin` (a whole word of the joined tags string) that are not installed and that come from the MDMA repository.
     - Installing goes through the privileged helper only: `mdma-pkg install-plugin <name>`. The helper checks the name rule itself, takes the update lock, syncs the index, and requires the repository (`xbps-query -R --property repository`) to be the MDMA one and the tag to be present, before it installs, so a plugin cannot come from another configured repository and the check and the install see one index.
     - The job runs detached like Update all and records what it is in `/var/log/mdma-update/all.job` (`update`, or `install <package>`). Progress and failure go through the same `all.status` and `all.log`, and `GET /api/update-status` carries the job, so the page words them as an install. Once installed, a plugin is updated by Update all like any other package.
3. **Graceful degradation, no silent fallback** (ADR-001, ADR-022 §6).
   - Library: an absent layer is left out of `compose`. An unavailable layer is left out and reported in `GET /api/layers` and in the CLI and TUI source note ("explore layer unavailable: <cause>"). Owned reads never fail because of another layer.
   - Console: `GET /api/layers` returns each layer's presence, retention and service presence. Navigation, filters and row badges follow that answer. Routes of an absent service answer a typed "<service> is not installed" error, never a timeout. It joins in the source descriptions from §6.5.3.
   - Gateway: a request to a source with no socket gets a typed "source not installed" answer at once: `GatewayResponse::SourceNotInstalled { name }`.
4. **What making mdma-bandcamp optional takes** (not done by this ADR; it is a follow-up task).
   - Provisioning: split `TARGET_PACKAGES` into core and optional, select the optional ones in the beacon UI, and run `seed_bandcamp_config` only when mdma-bandcamp is selected (today it fails provisioning without the package).
   - Packaging: add a REMOVE script that removes `/var/service/mdma-bandcamp` when not upgrading, and leave `/etc/mdma/bandcamp.conf` and the cookies in place.
   - Console: gate `/api/bandcamp/*` and hide the Bandcamp UI on the presence of the service (§6.3). Done: the cookie upload and `sv restart`. Configure sends `SetConfig`, and the console no longer writes the files or restarts the service.
   - Bandcamp facts stay in the owned layer (purchases are owned). Removing the service removes no facts.
   - The devenv `sv status` helper and the deploy recipes treat the service as optional.

### 6.5 Sources announce themselves

1. **Today's coupling to Bandcamp** (as of f501e890).
   - Provisioning installs mdma-bandcamp unconditionally (`projects/mdma-beacon/src/provisioning/stage5_configure.rs:594-603`, `TARGET_PACKAGES`). It fails when the package is missing (`seed_bandcamp_config`, `:123`, `:1309-1325`). `void-packages/srcpkgs/mdma-bandcamp/` has no REMOVE script. There is no meta-package: no other template depends on mdma-bandcamp. Build and ops lists name it: `scripts/ci/build-all.sh:89`, `justfile:414`, `devenv.nix:488`.
   - The console:
     - linked `bandcamp-api` at compile time (`projects/mdma-console/Cargo.toml:29`). Resolved (#146): the console no longer links it;
     - takes Bandcamp-specific arguments and state (`src/main.rs:64-82`, `:98-129`);
     - parsed the cookies and conf itself (`:167-320`, `:711-831`). Resolved (#146): the legacy Bandcamp status is built from `GetConfig` plus `QueueStatus`;
     - restarts the service with `sv restart mdma-bandcamp` (`:827`);
     - hardcodes routes: `/bandcamp/*` at `src/main.rs:1300-1308` and `/api/bandcamp/*` at `src/api/mod.rs:52-56`;
     - hardcodes playlist link and sync (`src/api/playlists.rs:197-445`).

     The front end hardcodes Bandcamp too: `static/js/bandcamp.js`, `playlist.js`, `settings.js`, `logic.js:106` (`bandcampSummary`). `about.js:19` calls `/bandcamp/status` unconditionally.
   - The gateway is already generic. It discovers sockets (`projects/mdma-gateway/src/main.rs:451`, `list_sources`) and pings them for `ListSources` (`:658`). It parses `SourceRequest` as a typed value (`components/gateway_protocol/src/lib.rs:39-42`), so a new request needs a gateway upgrade first.
   - The protocol has Bandcamp-shaped parts. `SourceRequest` is the union of what Bandcamp does (`components/source_protocol/src/lib.rs:44-134`), and `BandcampPlaylistId` lived in the shared crate (`:507`). Resolved (#146): it lives in mdma-bandcamp, and links carry an opaque `source_id`.
   - The library has no runtime dependency on Bandcamp, only vocabulary in the owned facts: `MusicValue::BandcampUrl` (`components/music_facts/src/value.rs:265`) and the opaque `bandcamp.*` service keys (ADR-035).
   - `void-packages/srcpkgs/mdma-bandcamp/files/rootfs/etc/mdma/bandcamp.conf.example` used to ship a real username, and INSTALL and the beacon's `seed_bandcamp_config` copy it onto every install. It now ships an empty username.
   - The mdma-bandcamp runit `run` script used to source the conf as root and exit when it was missing. Now the service reads the conf itself (`--conf`) and starts unconfigured.
2. **Describe.** `SourceRequest::Describe` is answered with `SourceResponse::Description(SourceDescription)`:
   - `name: SourceName` (validated newtype in `playback_primitives`), `version`, `proto: u32`;
   - `capabilities: BTreeSet<Capability>`;
   - `writes: BTreeSet<LayerName>`, a JSON array that may be empty (amended by ADR-039 §4.2: a source with several roles writes several layers);
   - `config: Option<ConfigPage>`.

   `Capability` is a closed enum with a `#[serde(other)] Unknown`, so a newer source cannot break an older console. Each capability maps to the set of `SourceRequest` variants it allows. `Capability::requests()` in `source_protocol` is the only definition of that mapping. A request outside the source's capabilities is answered with the existing `Unsupported`.
   - `Purchases`: `GetQueueStatus` (answers `QueueStatus { active, queued, completed, failed, state }`), `Sync`, `ListDownloads`, `CancelDownload`, `PauseAll`, `ResumeAll`, `ResyncItem`, `CheckItem`, `CheckUpdates`, `GetCheckStatus`.
   - `PlaylistImport`: `ListPlaylists`, `GetPlaylist`, `ImportPlaylist`, `GetImportStatus`.
   - `PlaylistSync`: `LinkPlaylist`, `UnlinkPlaylist`, `SyncPlaylist`, `ListPlaylistLinks`, `GetPlaylistSyncStatus`.
   - `Config`: `GetConfig`, `SetConfig { values }`. The source validates, stores and reloads its own config. The console then needs neither `bandcamp-api` nor `sv restart`.
   - `Devices`: `SourceRequest::Devices(DevicesRequest)` (list, register, rebind, forget, make distinct, eject, status). `DevicesRequest` lives in `usb_protocol` (ADR-039 §4.3).
   - `Recordings`: `SourceRequest::Recordings(RecordingsRequest)`, the whole recordings family of ADR-039. `RecordingsRequest` lives in `recordings_protocol`.
   - `Resolve`, `Search`, `Fetch`: the variant names are reserved here. Their requests are defined by the explore fetch/playback follow-up ADR.
   - Core requests (`Ping`, `Describe`) are always allowed and belong to no capability. `GetStatus`, `SourceStatus` and `AuthStatus` are removed (#146).
     - A source's identity comes from Describe.
     - Whether it is configured comes from `ConfigPage::missing`.
     - There is no core status. A future health request is added as a new core request.
     - `ConfigPage::missing` is the only definition of "configured": the required fields whose state is not `Text` or `Set`. Unset, Unknown and absent all count as missing.

   `ConfigPage { title, fields: [ConfigField { key, label, kind: ConfigFieldKind, required }] }` describes a form, nothing more.
   - `ConfigKey` is a validated newtype (`[a-z0-9_]+`).
   - `ConfigFieldKind` is `Text | Secret | File` with a `#[serde(other)] Unknown` fallback. The console renders `Unknown` as an unsupported field.
   - `ConfigValue::{Text, Secret, File}`. `File` is bytes encoded as a JSON array of numbers. Changing that encoding later is a protocol break.
   - `Secret` and `File` values are redacted in `Debug` and never logged. Sources must not log request payloads; they log the request kind and config keys only, so redaction doesn't depend on which value variant a client sent.
   - `GetConfig` answers `ConfigFieldState::{Text(value), Set, Unset}`, so it never returns a secret or a file. It has a `#[serde(other)] Unknown` fallback, so a later state such as `Invalid { message }` (present but expired, never echoing content) can be added without breaking older consoles.
   - Describe is static and has no "configured" flag. The console derives it with `ConfigPage::missing`: a source is configured when no `required` field is missing (see above).
   - `SetConfig` semantics:
     - It is a merge: keys not in the request keep their stored value. Proto 1 cannot clear a value.
     - The whole request is validated before anything is written.
     - Each key is stored atomically, but not across keys. A storage failure is `Internal` and may leave earlier keys stored.
     - It is idempotent, and clients retry the whole request.
     - Required fields are not enforced on the merged result.
   - Size cap: `source_protocol::MAX_CONFIG_VALUE_BYTES` (64 KiB) is the protocol cap. Sources enforce it. The console refuses a part over the cap with 413 while reading it, before anything reaches the gateway. A front-end pre-check comes in S3b.
     - The console answers 422 when a value doesn't fit its `ConfigPage` field kind, the page has no such field, or a field is repeated.
     - It limits disk use, not request memory, which is bounded by NNG's receive limit (1 MiB default).
     - `File` is JSON-encoded at up to about 4 bytes per byte, so the cap must stay well under that limit.
     - A per-field `max_bytes` is added only when a source needs a different limit.
   - Permissions: `/etc/mdma` is `root:mdma 2775` and group-writable. The planned model is a config directory owned by the service (`mdma:mdma 0700`), with `/etc/mdma` returned to `root:root 0755`. Tracked in #142.
3. **The gateway aggregates.** `GatewayRequest::DescribeSources` asks every socket in parallel. It replaces the ping as the liveness check, so there is one round trip and one code path. The answer is `SourceEntries { entries: [SourceEntry] }`, a struct variant because `GatewayResponse` is internally tagged. `SourceEntry::{Described(SourceDescription), Undescribed { name, cause }}`, with `UndescribedCause::{Unsupported, TimedOut, Unreachable, Failed, GatewayTooOld, Unknown}`.
   - `GatewayTooOld` is said by a client (gateway_client) when an old gateway answers `DescribeSources` with an invalid request or an unparseable reply. A gateway never says it.
   - `Unknown` is `#[serde(other)]`, so a cause the client doesn't know never reads as "gateway too old".
   - Each source is probed in parallel with a 2s timeout. Ping and describe share one probe path.
   - A source that answers `Unsupported` or does not answer in time is `Undescribed`.
   - A socket that disappears mid-scan is left out (absent), not reported as `Undescribed`.
   - A hung source adds up to the timeout to every `DescribeSources`, so the console must not call it on every page load.

   `ListSources` stays as it is for old clients. The console's `GET /api/sources` passes the `DescribeSources` entries straight through; it is not `ListSources`.
   - The entries are cached for 5 s. `?fresh=1` bypasses the cache.
   - A guarded lookup that misses, or finds the source undescribed, refreshes at most about once per second, single-flight.

   `GET /api/layers` (§6.3) joins a layer to every described source whose `writes` contains it (amended by ADR-039 §4.2).
4. **Presence and capability are separate facts.**
   - No socket: the source is absent and its UI is hidden.
   - A socket but `Undescribed`: the source is present but unavailable, and the console shows its cause.
   - `Described`: the UI is built from its capabilities and `config`.

   Nothing is configured twice. Installing a package adds its socket, and removing the package removes the socket.
5. **The console renders from descriptions, not names.**
   - Routes become `/api/sources/{name}/...`, guarded by `Capability::requests()`. The `/bandcamp/*` and `/api/bandcamp/*` routes go away.
   - Navigation, the Settings source page, the About line and the playlist link/sync controls are shown per capability. For example, link/sync controls appear only when some source has `PlaylistSync`. Nothing is shown because a source is called "bandcamp".
   - The config form is generated from `ConfigPage`.
   - Route contract for `/api/sources/:name/...`:
     - 400: invalid name.
     - 404: no socket, including the gateway's `SourceNotInstalled`.
     - 503: source undescribed (body `{error, cause}`) or gateway unreachable.
     - 403: capability not allowed (body includes `capability`). Chosen over 405, because 405 means wrong verb and needs an Allow header.
     - 413 and 422: config PUT (§6.5.2).
     - `/api/sources/:name/queue` replaces `/status`. A source without `Purchases` gets 403 there.
     - Config GET carries `missing: [key]`.
     - Source refusals map through the console's source failure classifier.
     - 502: wrong answer type.
     - Transition: the legacy `/bandcamp/*` and `/api/bandcamp/*` routes (including `/bandcamp/status`) stay as thin wrappers over the generic handlers for `--source-name` until S3b. The generic route for status is `/api/sources/:name/queue`.
     - Purchases requests with no UI consumer (check-updates, cancel, resync, check-item, `GetCheckStatus`, `GetPlaylist`) deliberately have no HTTP route.
6. **Degradation when a source is missing.**
   - Its features are hidden.
   - An ephemeral layer it writes becomes read-only: rows are shown, badged "<source> not installed", and their actions are disabled.
   - The facts it wrote to the owned log (`ItemId`, `BandcampUrl`, ADR-035 `bandcamp.*` keys) stay untouched and harmless. The library never interprets service keys. A linked playlist simply shows no sync control while no source has `PlaylistSync`.
7. **USB roles run in one source service** (resolved by ADR-039 §1). Describe covers anything with a socket in `/run/mdma/sources/`. Layers are described by the library, from its `LayerView`s (§3.3), and the console joins the two.
   - `mdma-usb` (source `usb`) writes `{recordings}` with `Devices` and `Recordings`. Later roles add capabilities and layers (`library` for stick import).
   - Clients find a role's source by capability, not by name.

   There is no separate gateway route for USB or recordings.
8. **Deployment.** mdma-gateway is upgraded before or with any source that answers Describe, and before the console that sends `DescribeSources`. An old gateway answers `Invalid request`, and the console treats that as "every source `Undescribed`". It never falls back to hardcoded Bandcamp.
   - `GatewayResponse` has no unknown-variant fallback, so clients older than this change can't parse `SourceNotInstalled`. It's cosmetic: they only hit it for a non-existent source name.
   - The gateway parses every `SourceResponse` typed, so `Capability::Unknown` is lossy and any change to a source's payload (such as #146's `GetQueueStatus`) needs a gateway upgrade deployed together with the sources and the console, until replies are relayed raw. Relaying raw is a scheduled prerequisite for the recordings protocol (ADR-039 §14, slice G0).
   - `LayerName` is deliberately closed: a source whose `writes` contains a layer this build doesn't know is `Undescribed`.
   - **Wire casing:** new protocol types use snake_case, matching the gateway envelope.

### 7. Deployment

- The `log` field is additive with serde defaults: old clients and old lines target `library` and are unaffected.
- mdma-acid, mdma-gateway and mdma-library deploy together. Any writer of a non-library log is installable only against them (the §6.2 version pins).

### 8. Amendments to existing ADRs

- **ADR-001:** "ACID is the sole writer of `facts.jsonl`" becomes "ACID is the sole writer of every fact log under `/metadata` (`facts.jsonl` and `layers/*/facts.jsonl`)". One process serves them. All other rules apply per log.
- **ADR-021:** a replica is kept per node and per log. The owned replica stays at `nodes/<id>/`. Other layers mirror the node at `nodes/<id>/layers/<name>/`, each with its own `meta.json`, epoch and pin. A change of epoch resets only that log's replica. `LogAbsent` means the replica keeps no directory for that layer. An explore compaction refetches only explore.
- **ADR-030:** `Facts::Replica` builds its view with §3.2's `compose` from the per-layer replicas (§1). Layered reads return `CatalogRow`, and owned-only reads are unchanged (§1). The source note names absent-but-expected and unavailable layers (§3). The §6 measurements are recorded per layer, and owned fold cost must not grow with the explore log (the §3.4 invariant makes that hold by construction). The §7 equivalence test runs per layer.
- **ADR-035 §4.1:** sorting lines by entity before parsing applies within each log. A layer is never inferred from an entity prefix: it is the log a line came from. A playlist fact (`playlist:<uuid>`) is valid in the owned log only, until the explore-playlists follow-up decides otherwise.

## Why

- Separate logs keep the owned log append-only, backed up and small to replicate and fold. Ephemeral data can be compacted without touching it.
- Separate folds plus one pure `compose` mean owned answers cannot depend on other layers, and the property test proves it.
- Presence that is observed (a directory, a socket) and never configured makes "optional" a package install and nothing more, with one code path for present and absent.
- A typed `CatalogRow` keeps non-owned rows out of `TrackInfo`, so no owned-only consumer can mistake an explore item for an owned track.

## Alternatives considered

- **(A) One log, with a layer tag or namespace on each fact.** Rejected:
  - ephemeral data pollutes the append-only owned log and its backups forever;
  - every replica downloads and folds explore churn;
  - read cost grows with non-owned data (ADR-030 §6);
  - a missed tag check produces ghost tracks (ADR-035 Context).
- **(C) An overlay fold across all streams.** Rejected: the logs share no clock, so cross-log order is undefined, and the owned answers would depend on which layers exist.
- **One ACID process per layer.** Considered, not chosen. It gives stronger isolation (a crash in explore cannot touch owned) at the cost of one more service, socket, gateway route and runit unit per layer, and per-log locks in one process already isolate writes. Revisit it if an ephemeral layer's compaction or load is shown to disturb owned writes.
- **Services answer library reads live (a federated read).** Rejected: it breaks offline use and replicas (ADR-021, ADR-030) and makes reads depend on a service being up.
- **A `layer` field on `TrackInfo`.** Rejected: every owned-only consumer would have to filter, and forgetting to is a silent bug.
- **Layer as a polylith interface.** Rejected: layers differ in data (key, retention), not in swappable implementations.

## Consequences

- `acid_protocol`, `fact_store_*`, `acid_service`, the gateway and `library_ipc_protocol` gain the log and layer name. ACID gains per-log locks and epochs.
- `library_projection` becomes generic over the key and gains `compose`, `CatalogRow` and `LayerView`. The stub and the replica use them.
- New reads return `CatalogRow`. Existing reads and wire shapes are unchanged.
- mdma-ytdlp is a separate package with a hard version pin on ACID and the library.
- Making mdma-bandcamp optional is now a well-defined follow-up (§6.4).

## Open questions (for the follow-up ADRs)

1. Promotion on purchase: how an explore item is linked to the owned track it becomes, and what happens to its explore facts.
2. Explore playlists: whether a playlist may mix owned and explore entries, and in which layer its facts live.
3. Fetch cache and playback: where fetched audio lives, how it is evicted (`RetentionPolicy`), and how playback addresses an `ExploreRef` (ADR-026 assumes canonical content hashes only).
4. The recordings pipeline (formerly "mixes"): ingest, which package creates `layers/recordings/`, and how tracklists link to owned tracks. Answered by ADR-039 (proposed).
