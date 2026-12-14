import { fold } from "./types.ts";

export type Choice = { label: string; value: string };

/** Choices as a select or radio stores them (D8): bare values when every label is its value,
 * else `{label, value}` for each. */
export function storedOptions(rows: Choice[]): (string | Choice)[] {
  return rows.every((r) => r.label === r.value) ? rows.map((r) => r.value) : rows.map((r) => ({ label: r.label, value: r.value }));
}

/** A stored value from `label`: its ASCII letters and digits, lowercased and joined by `_`;
 * `choice_1` when nothing's left; numbered past `taken` (`_2`, `_3`), so the server's "values
 * unique" rule never refuses what the builder derived. */
export function valueFrom(label: string, taken: string[]): string {
  const base = (fold(label).toLowerCase().match(/[a-z0-9]+/g) ?? []).join("_");
  if (!base) {
    for (let n = 1; ; n++) if (!taken.includes(`choice_${n}`)) return `choice_${n}`;
  }
  if (!taken.includes(base)) return base;
  for (let n = 2; ; n++) if (!taken.includes(`${base}_${n}`)) return `${base}_${n}`;
}

/** Whether `value` is what `label` derives to, numbered or not: a value nobody typed. */
export function derivedFrom(label: string, value: string): boolean {
  const base = valueFrom(label, []);
  const stem = base === "choice_1" ? "choice" : base;
  return value === base || new RegExp(`^${stem}_\\d+$`).test(value);
}

/** The rows a stored `options` list reads as: a bare value is its own label. */
export const choicesOf = (options: unknown): Choice[] =>
  (Array.isArray(options) ? options : []).map((o) =>
    typeof o === "object" && o !== null ? { label: String((o as Choice).label ?? (o as Choice).value), value: String((o as Choice).value) } : { label: String(o), value: String(o) },
  );
