// Date-times are stored in UTC and edited as a date and a time in a time zone. A date-only value
// is a `YYYY-MM-DD` string throughout and never goes through `Date`, so no zone can move its day.

const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;
const clocks = new Map<string, Intl.DateTimeFormat>();

/** The wall clock in `timeZone` at instant `ms`, as numbers. */
function wall(ms: number, timeZone: string): { y: number; mo: number; d: number; h: number; mi: number } {
  let f = clocks.get(timeZone);
  if (!f) {
    f = new Intl.DateTimeFormat("en-US", {
      timeZone,
      hourCycle: "h23",
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
    });
    clocks.set(timeZone, f);
  }
  const p = Object.fromEntries(f.formatToParts(ms).map((x) => [x.type, Number(x.value)]));
  return { y: p.year, mo: p.month, d: p.day, h: p.hour, mi: p.minute };
}

/** How far `timeZone`'s clock is ahead of UTC at instant `ms`, to the minute. */
function offset(ms: number, timeZone: string): number {
  const w = wall(ms, timeZone);
  return utc(w.y, w.mo, w.d, w.h, w.mi) - Math.floor(ms / MINUTE) * MINUTE;
}

const pad = (n: number) => String(n).padStart(2, "0");

/** `Date.UTC`, but a year before 100 is that year, not 19xx. */
function utc(y: number, mo: number, d: number, h: number, mi: number): number {
  const at = new Date(0);
  at.setUTCFullYear(y, mo - 1, d);
  return at.setUTCHours(h, mi);
}

/** The UTC instant (RFC 3339) of `date` (`YYYY-MM-DD`) at `time` (`HH:MM`) in `timeZone`. A
 * time a clock change skips moves forward by the change; one it repeats is the first. */
export function toUtc(date: string, time: string, timeZone: string): string {
  const [y, mo, d] = date.split("-").map(Number);
  const [h, mi] = time.split(":").map(Number);
  const local = utc(y, mo, d, h, mi);
  // The offsets a day either side cover any clock change near this time.
  const before = offset(local - DAY, timeZone);
  const after = offset(local + DAY, timeZone);
  const fits = [before, after].map((o) => local - o).filter((ms) => wall(ms, timeZone).h === h && wall(ms, timeZone).mi === mi);
  // Nothing fits in a skipped hour: the offset from before the change carries it past.
  const ms = fits.length ? Math.min(...fits) : local - before;
  return new Date(ms).toISOString();
}

/** What `iso` reads as in `timeZone`; empty for a value that isn't a date-time. */
export function fromUtc(iso: string, timeZone: string): { date: string; time: string } {
  const ms = Date.parse(iso);
  if (Number.isNaN(ms)) return { date: "", time: "" };
  const w = wall(ms, timeZone);
  return { date: `${String(w.y).padStart(4, "0")}-${pad(w.mo)}-${pad(w.d)}`, time: `${pad(w.h)}:${pad(w.mi)}` };
}

/** The browser's own time zone. */
export const browserZone = (): string => Intl.DateTimeFormat().resolvedOptions().timeZone;
