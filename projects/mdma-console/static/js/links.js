// @ts-check
// The back links of the console's pages, said once: where a sub page goes back to. Pure data, so the
// pages (collections.js re-exports them) and the logic that picks one (extensionsLogic.js) share them.

/** A back link: where it goes and what it says. @typedef {{ href: string, text: string }} Link */

/** @type {Link} */
export const HOME_LINK = { href: "#/home", text: "Home" };

/** @type {Link} */
export const SETTINGS_LINK = { href: "#/settings", text: "Settings" };
