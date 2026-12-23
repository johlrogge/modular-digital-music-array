// A Copy button's loop, for the pages on utsikt that show a command to paste (ADR-068): a press copies,
// and a toast says how it went. The actions and effects are data; `runCopy` runs the effects with the
// clipboard (clipboard.js's copyText) and a toast that the page gives.
import type { Dispatch } from "./ui/app.js";

export type CopyAction =
  | { type: "copyPressed"; text: string }
  | { type: "copied"; ok: boolean };

export type CopyEffect =
  | { type: "copy"; text: string }
  | { type: "say"; text: string }; // a toast

/** What the toast says after a copy: `done` when it worked. */
const copySaid = (ok: boolean, done = "Copied") => (ok ? done : "Couldn't copy, select the command and copy it by hand");

/** What a copy action asks for: a press copies its text; the copy toasts `done`, or why it failed. */
export function copyEffects(action: CopyAction, done?: string): CopyEffect[] {
  switch (action.type) {
    case "copyPressed":
      return [{ type: "copy", text: action.text }];
    case "copied":
      return [{ type: "say", text: copySaid(action.ok, done) }];
  }
}

/** What running a copy needs: a clipboard that resolves to whether it worked, and a toast. */
export interface Copier {
  readonly copy: (text: string) => Promise<boolean>;
  readonly say: (text: string) => void;
}

/** Runs a copy effect; a clipboard that throws counts as a failed copy. */
export function runCopy(effect: CopyEffect, dispatch: Dispatch<CopyAction>, { copy, say }: Copier): void {
  switch (effect.type) {
    case "copy":
      copy(effect.text).then(
        (ok) => dispatch({ type: "copied", ok }),
        () => dispatch({ type: "copied", ok: false }),
      );
      break;
    case "say":
      say(effect.text);
      break;
  }
}
