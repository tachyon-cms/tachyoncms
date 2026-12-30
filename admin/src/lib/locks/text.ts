import { addText } from "#lib/i18n/t.ts";

let text: Promise<void> | undefined;
/** Loads locks.json once; shared code calls only this, so the list's chunk doesn't carry it.
 * A failed load isn't kept, so the next call tries again. */
export const locksText = (): Promise<void> =>
  (text ??= import("#lib/i18n/locks.json")
    .then((m) => addText(m.default))
    .catch((e: unknown) => {
      text = undefined;
      throw e;
    }));
