import type { Doc } from "@tachyoncms/live-preview";

/** What every test page shows, so the tests read each one the same way. */
export const view = (data: Doc) => ({
  title: String(data.title),
  author: typeof data.author === "object" && data.author ? String((data.author as Doc).name) : String(data.author),
});

/** What a test can change on a binding's page, through `window.control`. */
export type Props = { serverURL: string; depth: number; initialData: Doc; apiRoute?: string; report?: boolean };
/** With `report` set, what `onError` heard, for the tests to read. */
export const reported: string[] = [];
Object.assign(window, { reported });
export type Control = { set: (patch: Partial<Props>) => void; unmount: () => void };
export const control = (c: Control) => Object.assign(window, { control: c });
