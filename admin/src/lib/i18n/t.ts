import en from "./en.json";

const messages: Record<string, string> = en;
const plurals = new Intl.PluralRules("en");

/** The admin's text for `key`, with `{name}` placeholders filled from `values`.
 * A number `values.count` picks `key_one` or `key_other`. */
export function t(key: string, values?: Record<string, string | number>): string {
  const count = values?.count;
  const form = typeof count === "number" ? `${key}_${plurals.select(count)}` : key;
  // A missing key shows itself, so the gap is plain on screen; the key test stops it shipping.
  const text = messages[form] ?? messages[`${key}_other`] ?? key;
  return text.replace(/\{(\w+)\}/g, (match, name: string) =>
    values && name in values ? String(values[name]) : match,
  );
}
