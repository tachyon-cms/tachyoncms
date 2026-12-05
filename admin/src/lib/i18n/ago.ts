import { t } from "./t.ts";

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

/** How long ago `iso` was, in the largest unit that fits: "just now", "5m ago", "yesterday". */
export function ago(iso: string, now = Date.now()): string {
  let n = (Date.parse(iso) - now) / 1000;
  // Seconds read as noise ("12s ago"), and Intl's "now" alone reads oddly after a label.
  if (Math.abs(n) < 60) return t("time.justNow");
  for (const [unit, size] of steps) {
    if (Math.abs(n) < size) return relative.format(Math.round(n), unit);
    n /= size;
  }
  return "";
}
