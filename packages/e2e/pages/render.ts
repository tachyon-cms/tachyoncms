import type { Doc } from "@tachyoncms/live-preview";

/** What every test page shows, so the tests read each one the same way. */
export const view = (data: Doc) => ({
  title: String(data.title),
  author: typeof data.author === "object" && data.author ? String((data.author as Doc).name) : String(data.author),
});
