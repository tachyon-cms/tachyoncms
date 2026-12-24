import en from "./en.json";

const messages: Record<string, string> = { ...en };

/** Adds a screen's own text, loaded with that screen so sign-in doesn't carry it. */
export function addText(more: Record<string, string>): void {
  Object.assign(messages, more);
}
/** The admin's one language until #291 translates it: every Intl formatter takes it. */
export const LOCALE = "en";
const plurals = new Intl.PluralRules(LOCALE);
// In dev and tests a missing key is a bug to stop on; a shipped build shows its short id
// (scripts/short-keys.mjs) instead.
const strict = import.meta.env.DEV || import.meta.env.MODE === "test";

/** The admin's text for `key`, with `{name}` placeholders filled from `values`.
 * A number `values.count` picks `key_one` or `key_other` when the key has plurals. */
export function t(key: string, values?: Record<string, string | number>): string {
  const count = values?.count;
  const form = typeof count === "number" ? `${key}_${plurals.select(count)}` : key;
  const text = messages[form] ?? messages[`${key}_other`] ?? messages[key];
  if (text === undefined && strict) throw new Error(`no admin text for "${key}"`);
  return (text ?? key).replace(/\{(\w+)\}/g, (match, name: string) =>
    values && name in values ? String(values[name]) : match,
  );
}
