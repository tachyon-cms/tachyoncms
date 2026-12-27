// The newest failed job an Admin has seen (spec D3): the count bubble and the Dashboard notice
// count only failures after it. Storage that throws (private mode, storage off) keeps no mark,
// so both count the whole week, as on a first visit.
const KEY = "tachyon.jobs.seen";

/** The id of the newest failed job seen here, if any. */
export function seenMark(): string | null {
  try {
    return localStorage.getItem(KEY);
  } catch {
    return null;
  }
}

/** Failures up to job `id` have been seen. */
export function markSeen(id: string): void {
  try {
    localStorage.setItem(KEY, id);
  } catch {
    // Nowhere to keep it: the bubble comes back with the next read.
  }
}
