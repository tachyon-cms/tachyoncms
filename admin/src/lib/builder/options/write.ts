import { canonicalJson } from "#lib/form/canonical.ts";
import type { Field } from "#lib/session.svelte.ts";
import type { BuilderContext } from "../context.ts";
import { dataPaths, type Draft } from "../draft.svelte.ts";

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

/** The stored field whose values `f` holds when saved: its own where it's kept, or a removed
 * one's whose name it took (D13). None for a field that starts empty. */
export function storedOf(draft: Draft, b: Pick<BuilderContext, "isKept" | "usesStored">, f: Field): Field | undefined {
  if (!draft.baseline) return undefined;
  const path = b.isKept(f) ? draft.identityOf(f)?.originPath : b.usesStored(f) ? draft.oldPaths().get(f) : undefined;
  if (!path) return undefined;
  for (const [g, p] of dataPaths(draft.baseline.fields)) if (p === path) return g as Field;
  return undefined;
}

/** Whether `fields` hold a stored field (D3): removing what holds them would lose its values. */
export const holdsKept = (b: Pick<BuilderContext, "isKept">, fields: Field[]): boolean => [...dataPaths(fields)].some(([f]) => b.isKept(f as Field));
