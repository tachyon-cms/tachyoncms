// The newest failed job an Admin has seen (spec D3), kept per user: the count bubble and the
// Dashboard notice count only failures after the moment it failed. Storage that throws (private
// mode, storage off) keeps no mark, so both count the whole week, as on a first visit.

/** A failure seen: its id, and when it failed (the server's RFC 3339 time, to the microsecond). */
export type Mark = { id: string; finishedAt: string };

// An earlier build kept a bare id under the shared key `tachyon.jobs.seen`: never read.
const key = (user: string) => `tachyon.jobs.seen.${user}`;

/** The newest failure `user` has seen here, if any. */
export function seenMark(user: string): Mark | null {
  try {
    const mark = JSON.parse(localStorage.getItem(key(user)) ?? "null") as Partial<Mark> | null;
    return typeof mark?.id === "string" && typeof mark.finishedAt === "string" ? (mark as Mark) : null;
  } catch {
    return null;
  }
}

/** `user` has seen failures up to `mark`. */
export function markSeen(user: string, mark: Mark): void {
  try {
    localStorage.setItem(key(user), JSON.stringify({ id: mark.id, finishedAt: mark.finishedAt }));
  } catch {
    // Nowhere to keep it: the bubble comes back with the next read.
  }
}

/** RFC 3339 time `t` plus one microsecond, the server's precision, so `since` (inclusive) starts
 * just after it. Exact where a Date's milliseconds aren't. */
export function justAfter(t: string): string {
  const [, whole, frac = "", zone] = /^(.+T\d\d:\d\d:\d\d)(?:\.(\d+))?(Z|[+-]\d\d:\d\d)$/i.exec(t) ?? [];
  if (!whole) throw new Error(`not an RFC 3339 time: ${t}`);
  const us = Number(frac.padEnd(6, "0").slice(0, 6)) + 1;
  const iso = new Date(Date.parse(`${whole}${zone}`) + Math.floor(us / 1000)).toISOString();
  return `${iso.slice(0, -1)}${String(us % 1000).padStart(3, "0")}Z`;
}
