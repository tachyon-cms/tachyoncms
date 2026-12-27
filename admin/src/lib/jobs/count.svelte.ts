// The failed-jobs count (spec D3) behind the sidebar's bubble and the Dashboard's notice. Only
// whoever holds the users ability asks, once after sign-in and then at most every 5 minutes.
import { session } from "#lib/session.svelte.ts";
import { listJobs } from "./api.ts";
import { markSeen, seenMark } from "./seen.ts";

const WEEK = 7 * 24 * 60 * 60 * 1000;
const EVERY = 5 * 60 * 1000;

/** Failures in the last 7 days newer than the seen mark, and the newest one's id. */
export const failedCount = $state<{ count: number; newest?: string }>({ count: 0 });
let asked = { at: -Infinity, by: "" };

/** Reads the count again unless this user read it under 5 minutes ago. Called on navigation. */
export function refreshFailed(now = Date.now()): void {
  const by = session.me?.id ?? "";
  if (!session.access?.users) return void (failedCount.count = 0);
  if (by === asked.by && now - asked.at < EVERY) return;
  asked = { at: now, by };
  // One row, not limit=0: dismissing then marks the newest failure this count included.
  // eslint-disable-next-line svelte/prefer-svelte-reactivity -- a timestamp, never changed
  listJobs({ state: "failed", since: new Date(now - WEEK).toISOString(), after: seenMark() ?? undefined, limit: 1 }).then(
    (p) => Object.assign(failedCount, { count: p.totalDocs, newest: p.docs[0]?.id }),
    () => {}, // the bubble is a hint: a failed read leaves it as it was, and Tools › Jobs says why
  );
}

/** The Admin has seen failures up to job `id`: the bubble and the notice go until a newer one. */
export function seeFailed(id = failedCount.newest): void {
  if (id) markSeen(id);
  failedCount.count = 0;
}
