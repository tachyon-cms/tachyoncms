const relative = new Intl.RelativeTimeFormat("en", { numeric: "auto", style: "narrow" });
const steps: [Intl.RelativeTimeFormatUnit, number][] = [
  ["second", 60],
  ["minute", 60],
  ["hour", 24],
  ["day", 7],
  ["week", 4.35],
  ["month", 12],
  ["year", Infinity],
];

/** How long ago `iso` was, in the largest unit that fits: "5m ago", "yesterday". */
export function ago(iso: string, now = Date.now()): string {
  let n = (Date.parse(iso) - now) / 1000;
  for (const [unit, size] of steps) {
    if (Math.abs(n) < size) return relative.format(Math.round(n), unit);
    n /= size;
  }
  return "";
}
