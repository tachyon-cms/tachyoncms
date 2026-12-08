import { canonicalJson } from "#lib/form/canonical.ts";
import type { Field } from "#lib/session.svelte.ts";
import type { Draft } from "../draft.svelte.ts";

/** Writes `f.admin[key]`, or removes it at `fallback`; an `admin` left empty goes too. */
export function setAdmin(draft: Draft, f: Field, key: string, value: unknown, fallback?: unknown) {
  const admin = f.admin as Record<string, unknown> | undefined;
  if (admin) draft.set(admin, key, value, fallback);
  else if (value !== undefined && canonicalJson(value) !== canonicalJson(fallback)) draft.set(f, "admin", { [key]: value });
}

/** A count as typed: a whole number from 0, `undefined` when empty, `null` when it isn't one. */
export function count(text: string): number | undefined | null {
  if (!text.trim()) return undefined;
  const n = Number(text);
  return /^\s*\d+\s*$/.test(text) && Number.isSafeInteger(n) ? n : null;
}
