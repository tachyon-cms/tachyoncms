// The failed-jobs count (spec D3) behind the sidebar's bubble and the Dashboard's notice. Only
// whoever holds the users ability asks, once after sign-in and then at most every 5 minutes.
import { session } from "#lib/session.svelte.ts";
import { listJobs } from "./api.ts";
import { justAfter, markSeen, seenMark, type Mark } from "./seen.ts";

const WEEK = 7 * 24 * 60 * 60 * 1000;
const EVERY = 5 * 60 * 1000;

/** Failures in the last 7 days after the seen mark, and the newest of them. */
export const failedCount = $state<{ count: number; newest?: Mark }>({ count: 0 });
let asked = { at: -Infinity, by: "" };
// Bumped by each mark: a count that left before it measured against the old one.
let marks = 0;

/** Reads the count again unless this user read it under 5 minutes ago. Called on navigation. */
export function refreshFailed(now = Date.now()): void {
  const by = session.me?.id ?? "";
  if (!session.access?.users) return void (failedCount.count = 0);
  if (by === asked.by && now - asked.at < EVERY) return;
  asked = { at: now, by };
  const mark = seenMark(by);
  const sent = marks;
  // From a week ago, or from just after the seen failure when that's later. A point in time, not
  // `after`: the marked job retried leaves the failures before it seen, and failing again counts.
  // eslint-disable-next-line svelte/prefer-svelte-reactivity -- a timestamp, never changed
  const since = mark && Date.parse(mark.finishedAt) >= now - WEEK ? justAfter(mark.finishedAt) : new Date(now - WEEK).toISOString();
  // One row, not limit=0: dismissing then marks the newest failure this count included.
  listJobs({ state: "failed", since, limit: 1 }).then(
    (p) => {
      if (sent !== marks) return; // marked seen while this was out: its count is stale
      const j = p.docs[0];
      Object.assign(failedCount, { count: p.totalDocs, newest: j?.finishedAt ? { id: j.id, finishedAt: j.finishedAt } : undefined });
    },
    () => {}, // the bubble is a hint: a failed read leaves it as it was, and Tools › Jobs says why
  );
}

/** The Admin has seen failures up to `mark`: the bubble and the notice go until a newer one. */
export function seeFailed(mark = failedCount.newest): void {
  marks++;
  if (mark && session.me) markSeen(session.me.id, mark);
  failedCount.count = 0;
}
