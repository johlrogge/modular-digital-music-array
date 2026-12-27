// Entry point. Importing a module does nothing; its init() wires the page, subscribes to the store
// and registers its routes. This file only calls them.
// It must not grow per-feature code: each phase edits its own module, not this one.
//
// The init() calls run in the order the modules used to run their wiring when imported (the ES
// module evaluation order: dependencies first). Keep it: listeners for the same event fire in the
// order they were added (core's capture handlers first, then the player's keys before the rows',
// the narrowing cache before the views'), and the first route that matches wins.
import { init as initCore, loadCatalogue, loadPlaylists, loadMarksConfig, refreshPlayer, startSync } from "./core.js";
import { startRouter } from "./router.js";
import { init as initPlayer } from "./player.js";
import { init as initListen } from "./listen.js";
import { init as initNarrow } from "./narrow.js";
import { init as initLists } from "./lists.js";
import { init as initQueue } from "./queue.js";
import { init as initCollections } from "./collections.js";
import { init as initBin } from "./bin.js";
import { init as initManage } from "./manage.js";
import { init as initPlaylist } from "./playlist.js";
import { init as initRecordings } from "./recordings.js";
import { init as initViews } from "./views.js";
import { init as initRail } from "./rail.js";
import { init as initTimeline } from "./timeline.js";
import { init as initWorkbench } from "./workbench.js";
import { init as initSettings } from "./settings.js";
import { init as initExtensions, startExtensions } from "./extensionsUi.js";
import { init as initNav } from "./navUi.js";

initCore();
initPlayer();
initListen();
initNarrow();
initLists();
initQueue();
initCollections();
initBin();
initManage();
initPlaylist();
initRecordings();
initViews();
initRail();
initTimeline();
initWorkbench();
initSettings();
initExtensions();
initNav();

startRouter();
refreshPlayer();
loadCatalogue();
loadPlaylists();
loadMarksConfig();
startSync();
startExtensions(); // after the shell is up, and not waited for: a broken plugin cannot hold the console back
