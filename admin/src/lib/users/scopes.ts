// API key scopes to and from the key form's ticks, and in words (spec D16, C4/C5).
// Mirrors the server's parse_scopes and scope_allows: fixtures/scopes.json runs against both,
// so a change to one side fails until the other follows.
import { t } from "#lib/i18n/t.ts";
import { labelOf } from "#lib/schema/labels.ts";
import type { SchemaEntry } from "#lib/session.svelte.ts";

export type Column = "read" | "readDrafts" | "write" | "publish" | "share";
/** The form's ticks, by row: `"*"` for all content, else a collection's or global's slug. */
export type Ticks = Record<string, Partial<Record<Column, boolean>>>;

const COLUMNS: Column[] = ["read", "readDrafts", "write", "publish", "share"];
const VERB: Record<Column, string> = { read: "read", readDrafts: "read:drafts", write: "write", publish: "publish", share: "share" };
/** The columns whose tick includes this one. Share links and Publish are included by nothing. */
const IMPLIED_BY: Record<Column, Column[]> = { read: ["readDrafts", "write", "share"], readDrafts: ["write", "share"], write: [], publish: [], share: [] };

/** Whether a tick elsewhere already includes `col` on `row`: a wider column there, or this column or a wider one on `"*"`. */
export function implied(t: Ticks, row: string, col: Column): boolean {
  const wider = (r: string) => IMPLIED_BY[col].some((c) => t[r]?.[c]);
  return wider(row) || (row !== "*" && (!!t["*"]?.[col] || wider("*")));
}

/** The scopes to send, in the order ticked: every tick no other tick includes, so only the widest goes. */
export const scopesFrom = (t: Ticks): string[] =>
  Object.entries(t).flatMap(([row, cols]) =>
    (Object.keys(cols) as Column[]).filter((c) => cols[c] && !implied(t, row, c)).map((c) => `${row}:${VERB[c]}`),
  );

/** A key's scopes as ticks. `admin` isn't a tick; the form has its own choice for it. */
export function ticksFrom(scopes: string[]): Ticks {
  const out: Ticks = {};
  for (const s of scopes) {
    const m = /^([^:]+):(read|read:drafts|write|publish|share)$/.exec(s);
    const col = m && COLUMNS.find((c) => VERB[c] === m[2]);
    if (m && col) (out[m[1]!] ??= {})[col] = true;
  }
  return out;
}

/** A key's scopes in words: "Posts: read, publish · Pages: read". A slug no schema has shows as itself. */
export function scopeWords(scopes: string[], schemas: SchemaEntry[]): string {
  if (scopes.includes("admin")) return t("account.keys.everything");
  const verbs: Record<Column, string> = {
    read: t("account.keys.verb.read"),
    readDrafts: t("account.keys.verb.readDrafts"),
    write: t("account.keys.verb.write"),
    publish: t("account.keys.verb.publish"),
    share: t("account.keys.verb.share"),
  };
  return Object.entries(ticksFrom(scopes))
    .map(([row, cols]) => {
      const entry = schemas.find((s) => s.schema.slug === row);
      const what = row === "*" ? t("account.keys.allContent") : entry ? labelOf(entry.schema)[entry.schema.kind === "global" ? "singular" : "plural"] : row;
      return t("account.keys.words", { what, verbs: COLUMNS.filter((c) => cols[c]).map((c) => verbs[c]).join(", ") });
    })
    .join(" · ");
}

export type Expiry = "never" | 30 | 90 | 365 | { date: string };

/** When a key ends, as RFC 3339 UTC: days from `now`, or 23:59 local on a date. Throws "past" unless after `now`,
 * and for a date that isn't on the calendar. The string has milliseconds (`.000Z`) and the server echoes it without
 * (`Z`), so compare the two as `Date`s, never as strings. */
export function expiresAt(e: Expiry, now = new Date()): string | undefined {
  if (e === "never") return undefined;
  let at: Date;
  if (typeof e === "number") {
    // Milliseconds, not setDate, so a DST change between now and then doesn't move the hour (N4).
    at = new Date(now.getTime() + e * 86_400_000);
  } else {
    const [y, m, d] = e.date.split("-").map(Number);
    at = new Date(y!, m! - 1, d, 23, 59);
    // Date rolls 31 Feb over into March; a date that doesn't come back as itself isn't one.
    if (at.getFullYear() !== y || at.getMonth() !== m! - 1 || at.getDate() !== d) at = new Date(NaN);
  }
  // An unreadable date is NaN, which isn't after now either.
  if (!(at.getTime() > now.getTime())) throw new Error("past");
  return at.toISOString();
}
