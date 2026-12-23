// @ts-check
// Copy text to the clipboard, for the pages that show a command to paste. The console is often served
// over plain http, where the clipboard API is missing, so a hidden textarea and execCommand are the fallback.
// The Copy button and its toast are copying.ts's loop and listViews.ts's copyButton.

/**
 * Put `text` on the clipboard. Resolves to whether it worked.
 * @param {string} text
 */
export async function copyText(text) {
  try {
    if (navigator.clipboard) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch (e) {
    /* refused: try the fallback */
  }
  const area = /** @type {HTMLTextAreaElement} */ (document.createElement("textarea"));
  area.setAttribute("aria-hidden", "true");
  area.setAttribute("style", "position:fixed;top:0;left:0;opacity:0");
  area.value = text;
  document.body.appendChild(area);
  area.select();
  try {
    return document.execCommand("copy");
  } catch (e) {
    return false;
  } finally {
    area.remove();
  }
}

/**
 * What the toast says after a copy: `done` when it worked.
 * @param {boolean} ok
 * @param {string} [done]
 */
export const copySaid = (ok, done = "Copied") => (ok ? done : "Couldn't copy, select the command and copy it by hand");
